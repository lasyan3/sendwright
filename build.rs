//! Embeds the icon and the version of `Cargo.toml` in the Windows executable.
use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    embed_resource::compile("assets/icon/icon.rc", embed_resource::NONE).manifest_optional().unwrap();

    let var = |name: &str| env::var(name).unwrap();
    let version = var("CARGO_PKG_VERSION");
    let numbers = ["MAJOR", "MINOR", "PATCH"].map(|part| var(&format!("CARGO_PKG_VERSION_{part}"))).join(",");
    // 0x40004: Windows. 1: application. 040904B0: US English, Unicode.
    let resource = format!(
        r#"1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Sendwright"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "sendwright"
      VALUE "OriginalFilename", "sendwright.exe"
      VALUE "ProductName", "Sendwright"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04B0
  END
END
"#
    );
    let path = Path::new(&var("OUT_DIR")).join("version.rc");
    fs::write(&path, resource).unwrap();
    embed_resource::compile(&path, embed_resource::NONE).manifest_optional().unwrap();
}
