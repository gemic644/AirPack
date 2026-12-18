//! Embeds the application's icon in `airpack-app.exe`: Explorer, the taskbar, the commands of
//! the shell extension and self-extracting archives take the icon of the executable.

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // The resource script is written for this build, naming the icon where it is: the resource
    // compilers take a relative name from their working directory, which is not this one's. The
    // path is made absolute without resolving it, which on Windows would give it a `\\?\`
    // prefix, and its separators are turned the way both compilers and the system take.
    let icon = std::path::absolute(root.join("../../release/icons/airpack.ico"))
        .expect("the icon's path could not be made absolute");
    println!("cargo:rerun-if-changed={}", icon.display());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let script = out.join("icon.rc");
    let name = icon.display().to_string().replace('\\', "/");
    std::fs::write(&script, format!("1 ICON \"{name}\"\n"))
        .expect("the icon resource script could not be written");
    embed_resource::compile(&script, embed_resource::NONE)
        .manifest_required()
        .expect("the icon resource could not be compiled");
}
