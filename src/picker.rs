use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerMode {
    Profile,
    Install,
    ModelsFolder,
    OutputFolder,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Listing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<Entry>,
    pub error: Option<String>,
}

fn install_selectable(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "basalt" | "basalt.exe" | "basalt-optimize" | "basalt-optimize.exe"
    )
}

pub fn list_dir(path: &Path, mode: PickerMode) -> Listing {
    let canonical = match crate::paths::canonicalize(path) {
        Ok(path) => path,
        Err(e) => {
            return Listing {
                path: path.to_string_lossy().into_owned(),
                parent: None,
                entries: Vec::new(),
                error: Some(format!("Could not open {}: {e}", path.display())),
            };
        }
    };
    if !canonical.is_dir() {
        return Listing {
            path: canonical.to_string_lossy().into_owned(),
            parent: canonical.parent().map(|p| p.to_string_lossy().into_owned()),
            entries: Vec::new(),
            error: Some(format!("{} is not a folder.", canonical.display())),
        };
    }
    let mut entries = Vec::new();
    match fs::read_dir(&canonical) {
        Ok(read) => {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let entry_path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let is_dir = file_type.is_dir();
                let selectable = if is_dir {
                    true
                } else {
                    match mode {
                        PickerMode::Install => install_selectable(&name),
                        PickerMode::Profile => {
                            file_type.is_file() && name.to_ascii_lowercase().ends_with(".json")
                        }
                        PickerMode::ModelsFolder | PickerMode::OutputFolder => false,
                    }
                };
                if !is_dir && !selectable {
                    continue;
                }
                let size = if is_dir {
                    0
                } else {
                    entry.metadata().map(|m| m.len()).unwrap_or(0)
                };
                entries.push(Entry {
                    name,
                    path: entry_path.to_string_lossy().into_owned(),
                    is_dir,
                    size,
                });
            }
        }
        Err(e) => {
            return Listing {
                path: canonical.to_string_lossy().into_owned(),
                parent: canonical.parent().map(|p| p.to_string_lossy().into_owned()),
                entries: Vec::new(),
                error: Some(format!("Could not read {}: {e}", canonical.display())),
            };
        }
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    if entries.len() > 1200 {
        entries.truncate(1200);
    }
    Listing {
        path: canonical.to_string_lossy().into_owned(),
        parent: canonical.parent().map(|p| p.to_string_lossy().into_owned()),
        entries,
        error: None,
    }
}

pub fn home_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-picker-{name}-{}-{stamp}",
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

    #[test]
    fn picker_filters_entries_per_mode_and_sorts_folders_first() {
        let temp = Temp::new("list");
        let root = temp.path();
        fs::create_dir_all(root.join("alpha")).unwrap();
        fs::create_dir_all(root.join("Beta")).unwrap();
        fs::create_dir_all(root.join(".hidden-dir")).unwrap();
        fs::write(root.join("basalt"), b"bin").unwrap();
        fs::write(root.join("basalt.exe"), b"bin").unwrap();
        fs::write(root.join("basalt-optimize"), b"bin").unwrap();
        fs::write(root.join("basalt-optimize.exe"), b"bin").unwrap();
        fs::write(root.join("other.txt"), b"bin").unwrap();
        fs::write(root.join("My profile.JSON"), b"{}").unwrap();
        let profiles = list_dir(root, PickerMode::Profile);
        assert_eq!(
            profiles
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "Beta", "My profile.JSON"]
        );
        fs::write(root.join("Pack.basalt"), b"pack").unwrap();
        fs::write(root.join(".hidden.basalt"), b"pack").unwrap();

        let install = list_dir(root, PickerMode::Install);
        assert!(install.error.is_none());
        assert_eq!(install.path, root.to_string_lossy());
        assert!((install.entries[0].is_dir && install.entries[1].is_dir));
        let install_names = install
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(
            install_names,
            std::collections::HashSet::from([
                "alpha",
                "Beta",
                "basalt",
                "basalt.exe",
                "basalt-optimize",
                "basalt-optimize.exe",
            ])
        );
        assert!(!install_names.contains("other.txt"));
        assert!(!install_names.contains("Pack.basalt"));
        assert!(!install_names.contains(".hidden-dir"));

        let output = list_dir(root, PickerMode::OutputFolder);
        let output_names = output
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(output_names, vec!["alpha", "Beta"]);

        let models_folder = list_dir(root, PickerMode::ModelsFolder);
        let models_folder_names = models_folder
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(models_folder_names, vec!["alpha", "Beta"]);
        assert!(!models_folder_names.contains(&"Pack.basalt"));
    }

    #[test]
    fn picker_reports_missing_and_file_paths() {
        let temp = Temp::new("errors");
        let missing = list_dir(&temp.path().join("nope"), PickerMode::ModelsFolder);
        assert!(missing.error.unwrap().contains("Could not open"));
        assert!(missing.entries.is_empty());

        let file = temp.path().join("plain.txt");
        fs::write(&file, b"x").unwrap();
        let listing = list_dir(&file, PickerMode::ModelsFolder);
        assert!(listing.error.unwrap().contains("is not a folder"));
        assert!(listing.parent.is_some());
    }
}
