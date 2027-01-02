//! Verification evidence belongs to a run, independently of its optimizer score.
use crate::{artifacts::ResultData, install::InstallReport, verify::VerifyReport};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Environment {
    profile: String,
    pack: Option<Value>,
    engine: Option<Value>,
    pub engine_version: String,
    pub optimizer: String,
    pub driver: String,
    gpus: Vec<Value>,
}

fn file_identity(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    Some(json!([path.to_str()?, meta.len(), meta.modified().ok()?]))
}

fn pack_identity(path: &Path) -> Option<Value> {
    use std::io::{Read, Take};
    let mut files = Vec::new();
    let mut count = 1;
    let mut index = 1;
    while index <= count {
        let part = if index == 1 {
            path.to_owned()
        } else {
            let stem = path.file_stem()?.to_str()?.strip_suffix("-01")?;
            path.with_file_name(format!("{stem}-{index:02}.basalt"))
        };
        let mut header = Vec::new();
        let mut reader: Take<_> = fs::File::open(&part).ok()?.take(65536);
        reader.read_to_end(&mut header).ok()?;
        if index == 1 && header.starts_with(b"BASALTMF") {
            count = 1 + usize::from(*header.get(25)?);
        }
        files.push(json!([
            file_identity(&part)?,
            format!("{:x}", Sha256::digest(header))
        ]));
        index += 1;
    }
    Some(Value::Array(files))
}

#[cfg(test)]
#[test]
fn secondary_part_changes_verification() {
    let dir = std::env::temp_dir().join(format!("forge-shard-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let first = dir.join("pack-01.basalt");
    let second = dir.join("pack-02.basalt");
    let mut header = [0u8; 64];
    header[..8].copy_from_slice(b"BASALTMF");
    header[25] = 1;
    fs::write(&first, header).unwrap();
    fs::write(&second, b"before").unwrap();
    let before = pack_identity(&first).unwrap();
    fs::write(&second, b"after!").unwrap();
    assert_ne!(pack_identity(&first), Some(before));
    fs::remove_file(second).unwrap();
    assert_eq!(pack_identity(&first), None);
    fs::remove_file(first).unwrap();
    fs::remove_dir(dir).unwrap();
}

impl Environment {
    pub fn capture(res: &ResultData, report: Option<&InstallReport>) -> Result<Self> {
        let request = res.request.as_ref().context("Missing run request")?;
        let request_root = request.root_path();
        let profile = fs::read(res.config_path.as_ref().context("Missing profile")?)?;
        let config: Value = serde_json::from_slice(&profile)?;
        ensure!(
            config.is_object() && config == res.config,
            "Profile changed. Reopen the run and check again."
        );
        // A check runs against the install selected now, which can differ from
        // the install that produced the run.
        let report = report.filter(|r| r.valid);
        let root = report
            .map(|r| r.root.as_path())
            .unwrap_or(request_root.as_path());
        let model = config["models"][0]["model"]
            .as_str()
            .map(|p| {
                let path = Path::new(p);
                if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    request_root.join(path)
                }
            })
            .unwrap_or_else(|| request.model_path());
        let hw = report.map(|r| &r.hardware).unwrap_or(&Value::Null);
        // Preserve visible order and PCI location, ignoring load, clocks and free VRAM.
        let gpus = hw["gpus"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|g| json!([g["index"], g["name"], g["vram_mib"], g["board"], g["uuid"]]))
            .collect();
        Ok(Self {
            profile: format!("{:x}", Sha256::digest(profile)),
            engine: file_identity(&crate::install::bin_path(root, "basalt")),
            pack: pack_identity(&model),
            engine_version: report.map(|r| r.engine_version.clone()).unwrap_or_default(),
            optimizer: env!("CARGO_PKG_VERSION").into(),
            driver: hw["driver"]["name"].as_str().unwrap_or_default().to_owned(),
            gpus,
        })
    }

    /// Explain an engine switch in user terms for the result page.
    pub fn checked_with(&self, current: Option<&Self>) -> Option<String> {
        let now = current?;
        if self.engine_version.is_empty()
            || now.engine_version.is_empty()
            || self.engine_version == now.engine_version
        {
            return None;
        }
        Some(format!(
            "Checked with {}. You now use {}.",
            self.engine_version, now.engine_version
        ))
    }

    pub fn changes(&self, current: Option<&Self>) -> Vec<String> {
        let Some(now) = current else {
            return vec!["profile or run data unavailable".into()];
        };
        let version = |name: &str, old: &str, new: &str| {
            if old == new || old.is_empty() || new.is_empty() {
                name.to_owned()
            } else {
                format!("{name} ({old} → {new})")
            }
        };
        let mut reasons = Vec::new();
        if self.profile != now.profile {
            reasons.push("profile contents".into());
        }
        if self.pack.is_none() || self.pack != now.pack {
            reasons.push("model pack".into());
        }
        if self.engine.is_none()
            || self.engine != now.engine
            || self.engine_version != now.engine_version
        {
            reasons.push(version(
                "Basalt engine",
                &self.engine_version,
                &now.engine_version,
            ));
        }
        if self.optimizer != now.optimizer {
            reasons.push(version("Forge optimizer", &self.optimizer, &now.optimizer));
        }
        if self.driver != now.driver {
            reasons.push(version("driver", &self.driver, &now.driver));
        }
        if self.gpus != now.gpus {
            reasons.push("GPU configuration".into());
        }
        if self.engine_version.is_empty()
            || now.engine_version.is_empty()
            || self.gpus.is_empty()
            || now.gpus.is_empty()
            || self.driver.is_empty()
            || now.driver.is_empty()
        {
            reasons.push("incomplete installation or hardware scan".into());
        }
        reasons
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub date: String,
    pub environment: Environment,
    pub report: Option<VerifyReport>,
    pub error: Option<String>,
}

impl Check {
    pub fn passed(&self, extended: bool) -> bool {
        self.error.is_none()
            && self.report.as_ref().is_some_and(|r| {
                if extended {
                    r.passed_extended()
                } else {
                    !r.prompts.is_empty() && !r.needs_review()
                }
            })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Evidence {
    pub basic: Option<Check>,
    pub extended: Option<Check>,
    pub current: Option<Environment>,
    pub unreadable: bool,
    pub unsaved: bool,
}

fn filename(extended: bool) -> &'static str {
    if extended {
        "verification-extended.json"
    } else {
        "verification-basic.json"
    }
}

impl Evidence {
    pub fn has_records(&self) -> bool {
        self.extended.is_some() || self.basic.is_some() || self.unreadable
    }

    pub fn load(dir: &Path) -> Self {
        let mut unreadable = false;
        let mut read = |extended| {
            match fs::read(dir.join(filename(extended))) {
                Ok(bytes) => match serde_json::from_slice(&bytes) {
                    Ok(check) => return Some(check),
                    Err(_) => unreadable = true,
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => unreadable = true,
            }
            None
        };
        Self {
            basic: read(false),
            extended: read(true),
            unreadable,
            unsaved: false,
            current: None,
        }
    }
}

impl ResultData {
    pub fn refresh_checks(&mut self, report: Option<&InstallReport>) {
        self.checks.current = Environment::capture(self, report).ok();
    }

    pub fn save_check(&mut self, check: Check, extended: bool) -> Result<()> {
        let dir = self
            .log_path
            .as_deref()
            .and_then(Path::parent)
            .context("Missing run folder")?;
        let saved = crate::settings::write_json_atomic(&dir.join(filename(extended)), &check);
        if saved.is_ok() {
            let current = self.checks.current.take();
            self.checks = Evidence::load(dir);
            self.checks.current = current;
        } else {
            self.checks.unsaved = true;
            if extended {
                self.checks.extended = Some(check);
            } else {
                self.checks.basic = Some(check);
            }
        }
        saved
    }
}
