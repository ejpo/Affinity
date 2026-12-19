use std::process::Command;

fn main() {
    // Resource ID 1 is the exe icon; GPUI also loads ID 1 for the window and
    // taskbar icon, and the tray icon is created from it too.
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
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
