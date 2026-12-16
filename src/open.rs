use std::process::Command;

pub fn open_path(path: &std::path::Path) -> Result<(), String> {
    let target = path.to_string_lossy().into_owned();
    #[cfg(target_os = "linux")]
    let result = Command::new("xdg-open").arg(&target).spawn();
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg(&target).spawn();
    #[cfg(target_os = "windows")]
    let result = Command::new("cmd")
        .args(["/C", "start", "", &target])
        .spawn();
    result
        .map(|_| ())
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
}
