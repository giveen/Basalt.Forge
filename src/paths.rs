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
    if let Some(rest) = text
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| text.strip_prefix(r"\\?\unc\"))
    {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let mut chars = rest.chars();
        let drive = chars.next();
        let colon = chars.next();
        if drive.is_some_and(|ch| ch.is_ascii_alphabetic()) && colon == Some(':') {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Canonicalize a path and return a plain path on Windows.
///
/// Basalt resolves its own folders from the executable path. Windows extended
/// paths (`\\?\...`) break that lookup, so Forge strips the prefix here and
/// uses the same plain paths for runs, saves and display.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    fs::canonicalize(path).map(|path| strip_verbatim_prefix(&path))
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
}
