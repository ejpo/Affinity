use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = dir.join("..").join("assets").join("icon.ico");
    let manifest = dir.join("helper.manifest");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());

    // Version info: the UAC prompt shows FileDescription as the program name.
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut nums: Vec<u16> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    nums.resize(4, 0);
    let numeric = nums.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    let slash = |p: &PathBuf| p.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Ethan O'Donnell"
      VALUE "FileDescription", "Affinity system helper"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "affinity-helper"
      VALUE "LegalCopyright", "Copyright (c) 2026 Ethan O'Donnell. MIT License."
      VALUE "OriginalFilename", "affinity-helper.exe"
      VALUE "ProductName", "Affinity"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = slash(&icon),
        manifest = slash(&manifest),
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("helper.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile_for(&out, ["affinity-helper"], embed_resource::NONE)
        .manifest_required()
        .unwrap();

    // Resolve the exe's own DLL imports from System32 only, so a DLL placed
    // next to the exe is never loaded (LOAD_LIBRARY_SEARCH_SYSTEM32).
    println!("cargo:rustc-link-arg-bin=affinity-helper=/DEPENDENTLOADFLAG:0x800");
}
