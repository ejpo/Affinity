use std::process::Command;

fn main() {
    // Resource ID 1 is the exe icon; GPUI also loads ID 1 for the window and
    // taskbar icon, and the tray icon is created from it too.
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    // Fill in the template and compile the copy in OUT_DIR.
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let icon = std::path::Path::new(&env("CARGO_MANIFEST_DIR")).join("assets").join("icon.ico");
    let rc = std::fs::read_to_string("assets/app.rc")
        .expect("assets/app.rc")
        .replace("@ICON@", &icon.display().to_string().replace('\\', "\\\\"))
        .replace("@MAJOR@", &env("CARGO_PKG_VERSION_MAJOR"))
        .replace("@MINOR@", &env("CARGO_PKG_VERSION_MINOR"))
        .replace("@PATCH@", &env("CARGO_PKG_VERSION_PATCH"))
        .replace("@VERSION@", &env("CARGO_PKG_VERSION"));
    let out = std::path::Path::new(&env("OUT_DIR")).join("app.rc");
    std::fs::write(&out, rc).expect("write app.rc");
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .unwrap();

    // Facts shown in the About panel.
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rustc_version = Command::new(rustc)
        .arg("-V")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=AFFINITY_RUSTC_VERSION={rustc_version}");
    println!("cargo:rustc-env=AFFINITY_TARGET={}", std::env::var("TARGET").unwrap_or_default());

    println!("cargo:rerun-if-changed=Cargo.lock");
    let lock = std::fs::read_to_string("Cargo.lock").unwrap_or_default();
    println!("cargo:rustc-env=AFFINITY_GPUI_VERSION={}", locked_version(&lock, "gpui"));

    println!("cargo:rerun-if-changed=assets/THIRD_PARTY_LICENSES.txt");
}

/// Version of `name` as resolved in Cargo.lock.
fn locked_version(lock: &str, name: &str) -> String {
    let wanted = format!("name = \"{name}\"");
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() == wanted {
            if let Some(v) = lines.next().and_then(|l| l.trim().strip_prefix("version = ")) {
                return v.trim_matches('"').to_string();
            }
        }
    }
    "unknown".into()
}
