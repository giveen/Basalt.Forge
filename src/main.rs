#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod artifacts;
mod builtin_optimizer;
#[allow(dead_code)]
mod input;
mod install;
mod models;
mod open;
mod optimizer;
mod pages;
mod picker;
mod process;
mod settings;
mod state;
mod theme;
mod verify;
#[cfg(target_os = "linux")]
mod x11_position;

// Kernel locks are released even after a crash. Keep the inode in place so
// two simultaneous launches can never lock different copies of the file.
fn claim_instance(dir: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    std::fs::create_dir_all(dir)?;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("forge.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => {
            match std::fs::create_dir(dir.join("activate-window")) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
            Ok(None)
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

fn main() -> std::io::Result<()> {
    let Some(_instance) = claim_instance(&settings::data_dir())? else {
        return Ok(());
    };
    app::run();
    Ok(())
}

#[test]
fn second_launch_requests_activation_until_lock_released() {
    let dir = std::env::temp_dir().join(format!("forge-instance-{}", std::process::id()));
    let first = claim_instance(&dir).unwrap().unwrap();
    assert!(claim_instance(&dir).unwrap().is_none());
    assert!(dir.join("activate-window").is_dir());
    drop(first);
    assert!(claim_instance(&dir).unwrap().is_some());
    std::fs::remove_dir_all(dir).unwrap();
}
