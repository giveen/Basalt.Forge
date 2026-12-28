use std::{env, fs, path::Path, path::PathBuf};

fn main() {
    let dir = Path::new("assets/icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "svg"))
        .collect::<Vec<_>>();
    files.sort();
    let mut icons = String::from("match path {\n");
    for file in files {
        let name = file.file_stem().unwrap().to_str().unwrap();
        let svg = fs::read_to_string(&file).unwrap();
        icons.push_str(&format!("{name:?} => Some({svg:?}),\n"));
    }
    icons.push_str("_ => None}\n");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out_dir.join("icons.rs"), icons).unwrap();

    link_xkbcommon_x11_fallback(&out_dir);
    embed_windows_icon();
}

/// Add the app icon to the Windows executable. Explorer, the title bar and the
/// taskbar read the icon from this resource.
fn embed_windows_icon() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/basalt-forge.rc");
    println!("cargo:rerun-if-changed=assets/basalt-forge.ico");
    embed_resource::compile("assets/basalt-forge.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("could not embed the Windows icon");
}

/// GPUI links the xkbcommon-x11 development library. Some Linux systems only
/// install the runtime `.so.0` file. Make a linker script that names the
/// runtime file so a plain `cargo build` still links there.
fn link_xkbcommon_x11_fallback(out_dir: &Path) {
    // A cross build must resolve libraries from the target sysroot.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux")
        || env::var_os("HOST") != env::var_os("TARGET")
    {
        return;
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let usr = format!("/usr/lib/{arch}-linux-gnu");
    let lib = format!("/lib/{arch}-linux-gnu");
    let dirs = [usr.as_str(), lib.as_str(), "/usr/lib64", "/usr/lib"];
    for dir in dirs {
        if Path::new(dir).join("libxkbcommon-x11.so").exists() {
            return;
        }
    }
    for dir in dirs {
        let runtime = Path::new(dir).join("libxkbcommon-x11.so.0");
        if runtime.exists() {
            let script = out_dir.join("libxkbcommon-x11.so");
            fs::write(&script, format!("INPUT({})\n", runtime.display())).unwrap();
            println!("cargo:rustc-link-search=native={}", out_dir.display());
            return;
        }
    }
}
