use std::fs;
use std::path::{Path, PathBuf};

/// Remove the Windows extended-length prefix from a path.
///
/// `\\?\C:\dir` becomes `C:\dir` and `\\?\UNC\server\share` becomes
/// `\\server\share`. Volume paths such as `\\?\Volume{...}` keep their prefix,
/// because removing it would make the path invalid.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case(r"UNC\"))
        {
            return PathBuf::from(format!(r"\\{}", &rest[4..]));
        }
        let mut chars = rest.chars();
        let drive = chars.next();
        let colon = chars.next();
        if drive.is_some_and(|ch| ch.is_ascii_alphabetic()) && colon == Some(':') {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Remove the Windows extended-length prefix from a saved path string.
pub fn strip_verbatim_text(text: &str) -> String {
    if text.contains(r"\\?\") {
        strip_verbatim_prefix(Path::new(text))
            .to_string_lossy()
            .into_owned()
    } else {
        text.to_string()
    }
}

/// Canonicalize a path and return a plain path on Windows.
///
/// Basalt resolves its own folders from the executable path. Windows extended
/// paths (`\\?\...`) break that lookup, so Forge strips the prefix here and
/// uses the same plain paths for runs, saves and display.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    fs::canonicalize(path).map(|path| strip_verbatim_prefix(&path))
}

fn windows_path_key(path: &Path) -> String {
    let text = strip_verbatim_prefix(path)
        .to_string_lossy()
        .replace('/', r"\");
    let trimmed = text.trim_end_matches('\\');
    // Keep the root separator: `C:\` and `\` are roots, `C:` is relative.
    let key = if trimmed.len() != text.len() && (trimmed.is_empty() || trimmed.ends_with(':')) {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    };
    key.to_lowercase()
}

fn same_path_on(a: &Path, b: &Path, windows: bool) -> bool {
    if windows {
        windows_path_key(a) == windows_path_key(b)
    } else {
        strip_verbatim_prefix(a) == strip_verbatim_prefix(b)
    }
}

/// Compare two paths the way the platform does.
///
/// Windows ignores case and accepts both slash styles. Other platforms compare
/// path text as is.
pub fn same_path(a: &Path, b: &Path) -> bool {
    same_path_on(a, b, cfg!(windows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_drive_and_unc_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\Example\runs\newer")),
            PathBuf::from(r"C:\Users\Example\runs\newer")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\D:\")),
            PathBuf::from(r"D:\")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\models\pack.basalt")),
            PathBuf::from(r"\\server\share\models\pack.basalt")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\Unc\Server\Share")),
            PathBuf::from(r"\\Server\Share")
        );
    }

    #[test]
    fn keeps_plain_paths_and_volume_paths_unchanged() {
        for path in [
            r"C:\Users\Example\runs",
            r"\\server\share\models",
            r"\\?\Volume{6f9f2c1e-0000-0000-0000-100000000000}\data",
            "/tmp/forge/pack.basalt",
        ] {
            assert_eq!(strip_verbatim_prefix(Path::new(path)), PathBuf::from(path));
        }
    }

    #[test]
    fn strips_saved_path_text_and_keeps_other_text() {
        assert_eq!(
            strip_verbatim_text(r"\\?\C:\Basalt\models\Test.basalt"),
            r"C:\Basalt\models\Test.basalt"
        );
        assert_eq!(
            strip_verbatim_text(r"\\?\Volume{6f9f2c1e-0000-0000-0000-100000000000}\data"),
            r"\\?\Volume{6f9f2c1e-0000-0000-0000-100000000000}\data"
        );
        assert_eq!(strip_verbatim_text(r"C:\Basalt"), r"C:\Basalt");
        assert_eq!(strip_verbatim_text(""), "");
    }

    #[test]
    fn canonicalize_returns_a_plain_absolute_path() {
        let base = std::env::temp_dir().join(format!(
            "basalt-forge-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let plain = canonicalize(&base).unwrap();
        assert!(plain.is_absolute());
        assert_eq!(
            plain,
            strip_verbatim_prefix(&fs::canonicalize(&base).unwrap())
        );
        assert!(!plain.to_string_lossy().starts_with(r"\\?\"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn windows_paths_compare_without_case_or_slash_differences() {
        assert!(same_path_on(
            Path::new(r"C:\Models\Test.basalt"),
            Path::new(r"c:\models\TEST.basalt"),
            true
        ));
        assert!(same_path_on(
            Path::new(r"\\?\C:\Models\Test.basalt"),
            Path::new(r"C:/Models/Test.basalt"),
            true
        ));
        assert!(same_path_on(
            Path::new(r"\\?\UNC\Server\Share\Models"),
            Path::new(r"\\server\share\models"),
            true
        ));
        assert!(same_path_on(
            Path::new(r"C:\Models\Test.basalt\"),
            Path::new(r"C:\Models\Test.basalt"),
            true
        ));
        assert!(same_path_on(
            Path::new(r"\\?\UNC\Server\Share\"),
            Path::new(r"\\server\share"),
            true
        ));
        assert!(!same_path_on(Path::new(r"C:\"), Path::new(r"C:"), true));
        assert!(!same_path_on(
            Path::new(r"C:\Models\one.basalt"),
            Path::new(r"C:\Models\two.basalt"),
            true
        ));
        assert!(!same_path_on(
            Path::new("/Models/Test.basalt"),
            Path::new("/models/test.basalt"),
            false
        ));
        assert!(same_path(
            Path::new("/Models/Test.basalt"),
            Path::new("/Models/Test.basalt")
        ));
    }

    #[test]
    fn no_direct_canonicalize_calls_outside_this_module() {
        fn scan(dir: &Path, offenders: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    scan(&path, offenders);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs")
                    || path.file_name().and_then(|name| name.to_str()) == Some("paths.rs")
                {
                    continue;
                }
                let text = fs::read_to_string(&path).unwrap();
                if text.contains("fs::canonicalize") || text.contains(".canonicalize(") {
                    offenders.push(path.display().to_string());
                }
            }
        }
        let mut offenders = Vec::new();
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut offenders,
        );
        assert!(
            offenders.is_empty(),
            "Call paths::canonicalize instead of canonicalizing directly: {offenders:?}"
        );
    }
}
