//! Embeds the icon in the Windows executable.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    embed_resource::compile("assets/icon/icon.rc", embed_resource::NONE).manifest_optional().unwrap();
}
