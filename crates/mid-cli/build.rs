//! Gives `mid.exe` the app's icon on Windows (Explorer, the taskbar, the Start menu entry the
//! installer makes). The icon is the desktop app's: one set of art, in `src-tauri/icons`.

fn main() {
    println!("cargo:rerun-if-changed=mid.rc");
    println!("cargo:rerun-if-changed=../../src-tauri/icons/icon.ico");
    #[cfg(windows)]
    embed_resource::compile("mid.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embedding the icon in mid.exe");
}
