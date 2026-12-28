use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PackIdentity {
    pub model: String,
    pub arch: String,
    pub quant: String,
    pub declared_quant: String,
    pub drafter_label: String,
    pub base: String,
    pub name: String,
    pub tune: String,
    pub has_vision: Option<bool>,
}

pub type PackMap = HashMap<String, PackIdentity>;

#[derive(Default)]
pub struct HistoryMetadata {
    pub saved: PackMap,
    pub scanned: PackMap,
    pub catalog: Vec<String>,
}

// Older benchmarks store pack information in probe.json. Older previews
// expose the engine's model and quant directly in the desktop snapshot.
pub fn history_metadata(records: &[crate::settings::RunRecord]) -> PackMap {
    let mut packs = PackMap::new();
    for record in records {
        if record.model.is_empty() || record.dir.is_empty() || packs.contains_key(&record.model) {
            continue;
        }
        let file = if record.mode == "run" {
            "probe.json"
        } else {
            "forge-result.json"
        };
        let path = Path::new(&record.dir).join(file);
        if !fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024) {
            continue;
        }
        let Some(mut doc) = fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            continue;
        };
        let identity = if record.mode == "run" {
            doc.get_mut("pack").map(serde_json::Value::take)
        } else if let Some(pack) = doc.get_mut("pack_identity") {
            Some(pack.take())
        } else {
            (record.mode == "plan").then_some(doc)
        };
        if let Some(pack) = identity.and_then(|v| serde_json::from_value::<PackIdentity>(v).ok())
            && pack != PackIdentity::default()
        {
            packs.insert(record.model.clone(), pack);
        }
    }
    packs
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelPack {
    #[serde(default)]
    pub has_vision: Option<bool>,
    #[serde(default)]
    pub description: String,
    pub path: String,
    pub name: String,
    pub dir: String,
    pub size: u64,
    pub modified: u64,
}

pub fn display_name(name: &str) -> &str {
    static SUFFIX: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"(?i)(?:[-_.][0-9a-f]{12,64})?\.basalt$").unwrap());
    SUFFIX.find(name).map_or(name, |m| &name[..m.start()])
}

fn pack_description(name: &str, catalog: &[serde_json::Value], vision: Option<bool>) -> String {
    let lower = display_name(name).to_ascii_lowercase();
    let Some(entry) = catalog
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_ascii_lowercase();
            if id.is_empty() {
                return None;
            }
            let rest = lower.strip_prefix(&id)?;
            (rest.is_empty() || rest.starts_with(['-', '_', '.'])).then_some((id.len(), m))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, m)| m)
    else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(blurb) = entry["description"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(blurb.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    match entry["type"].as_str() {
        Some("moe") => parts.push("Mixture of experts".to_string()),
        Some("dense") => parts.push("Dense model".to_string()),
        _ => {}
    }
    if let Some(ctx) = entry["maxContext"].as_u64().filter(|n| *n > 0) {
        parts.push(format!(
            "{} token limit",
            crate::settings::grouped_number(ctx)
        ));
    }
    if let Some(supported) = vision {
        parts.push(if supported { "text, image" } else { "text" }.to_string());
    } else if let Some(inputs) = entry["input"].as_array() {
        let kinds = inputs.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>();
        if !kinds.is_empty() {
            parts.push(kinds.join(", "));
        }
    }
    parts.join(" · ")
}

pub fn describe(root: &Path, packs: &mut [ModelPack]) -> Vec<String> {
    let metadata = fs::read(root.join("docs/models/models.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_default();
    let catalog = metadata["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for pack in packs {
        pack.description = pack_description(&pack.name, catalog, pack.has_vision);
    }
    catalog
        .iter()
        .filter_map(|m| m["id"].as_str())
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn discover(root: &Path, extra_dirs: &[String]) -> Vec<ModelPack> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.push(root.join("models"));
    if let Some(parent) = root.parent() {
        dirs.push(parent.join("models"));
    }
    for extra_dir in extra_dirs {
        if !extra_dir.trim().is_empty() {
            dirs.push(PathBuf::from(extra_dir));
        }
    }
    static PART: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"(?i)-(\d+)\.basalt$").unwrap());
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut roots = HashSet::new();
    for dir in dirs {
        // Entries below the root exclude symlinks. Resolve the root once,
        // including aliases from the previously selected pack's folder.
        let dir = crate::paths::canonicalize(&dir).unwrap_or(dir);
        if !roots.insert(dir.clone()) {
            continue;
        }
        let mut stack = vec![(dir, 0usize)];
        while let Some((folder, depth)) = stack.pop() {
            if depth > 3 {
                continue;
            }
            let Ok(read) = fs::read_dir(&folder) else {
                continue;
            };
            for entry in read.flatten() {
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    stack.push((path, depth + 1));
                    continue;
                }
                if !file_type.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("basalt"))
                {
                    continue;
                }
                if let Some(caps) = PART.captures(&name)
                    && caps
                        .get(1)
                        .and_then(|m| m.as_str().parse::<u32>().ok())
                        .is_none_or(|part| part > 1)
                {
                    continue;
                }
                if !seen.insert(path.clone()) {
                    continue;
                }
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let modified = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                found.push(ModelPack {
                    has_vision: None,
                    description: String::new(),
                    path: path.to_string_lossy().into_owned(),
                    name,
                    dir: folder.to_string_lossy().into_owned(),
                    size,
                    modified,
                });
            }
        }
    }
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn history_reads_old_probes_and_previews_and_new_instant_profiles() {
        let temp = Temp::new("history");
        let mut records = Vec::new();
        for (mode, file, data) in [
            (
                "run",
                "probe.json",
                r#"{"pack":{"arch":"shared","model":"First","quant":"NEW4"}}"#,
            ),
            (
                "plan",
                "forge-result.json",
                r#"{"model":"Second","quant":"Q6"}"#,
            ),
            (
                "instant",
                "forge-result.json",
                r#"{"pack_identity":{"model":"Third","tune":"Chat"}}"#,
            ),
            ("broken", "forge-result.json", "{"),
        ] {
            let dir = temp.path().join(mode);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), data).unwrap();
            records.push(crate::settings::RunRecord {
                mode: mode.into(),
                model: mode.into(),
                dir: dir.to_string_lossy().into_owned(),
                ..Default::default()
            });
        }
        let saved = history_metadata(&records);
        assert_eq!(saved.len(), 3);
        assert_eq!(saved["run"].quant, "NEW4");
        assert_eq!(saved["plan"].model, "Second");
        assert_eq!(saved["instant"].tune, "Chat");
    }

    #[test]
    fn pack_labels_use_only_matching_catalog_entries() {
        let catalog = [
            serde_json::json!({"id":"Qwen4-35B-A3B","type":"moe","maxContext":1048576,"input":["text","image"]}),
        ];
        let name = "qwen4-35B-A3B-MXFP8-0123456789abcdef.basalt";
        assert_eq!(display_name(name), "qwen4-35B-A3B-MXFP8");
        assert_eq!(
            pack_description(name, &catalog, None),
            "Mixture of experts · 1,048,576 token limit · text, image"
        );
        assert_eq!(
            pack_description(name, &catalog, Some(false)),
            "Mixture of experts · 1,048,576 token limit · text"
        );
        assert!(pack_description("Qwen4-35B-A3B2.basalt", &catalog, None).is_empty());
        assert_eq!(
            pack_description(
                "example.basalt",
                &[serde_json::json!({"id":"example", "description":"Fast\n chat model"})],
                None
            ),
            "Fast chat model"
        );
        assert_eq!(display_name("model-1234.basalt"), "model-1234");
    }

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-models-{name}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&base).unwrap();
            Self(crate::paths::canonicalize(&base).unwrap_or(base))
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"pack").unwrap();
    }

    #[test]
    fn discovery_honors_dirs_depth_parts_and_extra_folder() {
        let temp = Temp::new("discover");
        let parent = temp.path().join("workspace");
        let root = parent.join("install");
        let models = root.join("models");
        let extra = temp.path().join("extra models");
        let extra2 = temp.path().join("other models");

        write(&models.join("root.basalt"));
        write(&models.join("Pack-00.basalt"));
        write(&models.join("Pack-01.basalt"));
        write(&models.join("Pack-02.basalt"));
        write(&models.join("Pack-10.basalt"));
        write(&models.join("Pack-99.basalt"));
        write(&models.join("readme.txt"));
        write(&models.join("sub/d1.basalt"));
        write(&models.join("sub/a/d2.basalt"));
        write(&models.join("sub/a/b/d3.basalt"));
        write(&models.join("sub/a/b/c/d4.basalt"));
        write(&parent.join("models/sibling.basalt"));
        write(&extra.join("extra.basalt"));
        write(&extra.join("extra-03.basalt"));
        write(&extra2.join("other.basalt"));

        let found = discover(
            &root,
            &[
                extra.to_string_lossy().into_owned(),
                extra2.to_string_lossy().into_owned(),
            ],
        );
        let names = found
            .iter()
            .map(|model| model.name.as_str())
            .collect::<HashSet<_>>();
        let expected = HashSet::from([
            "root.basalt",
            "Pack-00.basalt",
            "Pack-01.basalt",
            "d1.basalt",
            "d2.basalt",
            "d3.basalt",
            "sibling.basalt",
            "extra.basalt",
            "other.basalt",
        ]);
        assert_eq!(names, expected);
        assert_eq!(found.len(), expected.len());
        for model in &found {
            assert!(Path::new(&model.path).is_absolute());
            assert!(Path::new(&model.path).is_file());
            assert_eq!(model.size, 4);
            assert!(!model.dir.is_empty());
        }
        let root_model = found.iter().find(|m| m.name == "root.basalt").unwrap();
        assert_eq!(
            Path::new(&root_model.dir),
            crate::paths::canonicalize(&models).unwrap()
        );

        let without_extra = discover(&root, &[]);
        assert_eq!(without_extra.len(), 7);
        assert!(!without_extra.iter().any(|m| m.name == "extra.basalt"));

        let deduped = discover(&root, &[models.to_string_lossy().into_owned()]);
        assert_eq!(deduped.len(), 7);
    }

    #[test]
    fn large_libraries_include_older_packs_once() {
        let temp = Temp::new("library");
        let models = temp.path().join("models");
        for i in 0..320 {
            write(&models.join(format!("pack{i}.basalt")));
        }
        let found = discover(temp.path(), &[models.to_string_lossy().into_owned()]);
        assert_eq!(found.len(), 320);
    }

    #[test]
    fn discovery_keeps_more_than_part_one_only_when_not_numbered() {
        let temp = Temp::new("parts");
        let root = temp.path().join("install");
        let models = root.join("models");
        write(&models.join("model-name.basalt"));
        write(&models.join("model-01.basalt"));
        write(&models.join("model-02.basalt"));
        write(&models.join("model-1.basalt"));
        write(&models.join("model-2.basalt"));
        write(&models.join("model-002.basalt"));
        write(&models.join("upper-01.BASALT"));
        let found = discover(&root, &[]);
        let names = found
            .iter()
            .map(|m| m.name.as_str())
            .collect::<HashSet<_>>();
        assert!(names.contains("model-name.basalt"));
        assert!(names.contains("model-01.basalt"));
        assert!(names.contains("model-1.basalt"));
        assert!(names.contains("upper-01.BASALT"));
        assert!(!names.contains("model-02.basalt"));
        assert!(!names.contains("model-2.basalt"));
        assert!(!names.contains("model-002.basalt"));
    }
}
