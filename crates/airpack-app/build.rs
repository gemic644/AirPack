//! Embeds the application's icon in `airpack-app.exe`: Explorer, the taskbar, the commands of
//! the shell extension and self-extracting archives take the icon of the executable.

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=assets/airpack.ico");
    // The script names the icon relative to this directory, which the include directory makes
    // the resource compilers find whatever their working directory is.
    let root = std::env::var_os("CARGO_MANIFEST_DIR");
    embed_resource::compile("icon.rc", embed_resource::ParamsIncludeDirs(root))
        .manifest_required()
        .expect("the icon resource could not be compiled");
}
