//! Puts the icon, the product name and the version into mp-launcher.exe.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icon.ico");
    // the target, not the PC that builds: build scripts run on that one
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-env-changed=MP_RELEASE");
    let mut resources = winresource::WindowsResource::new();
    // the release workflow names the version (the crate's own says nothing about it)
    if let Ok(release) = std::env::var("MP_RELEASE") {
        resources.set("FileVersion", &release).set("ProductVersion", &release);
    }
    resources
        .set_icon("icon.ico")
        .set("ProductName", "SubwaySim 2 Multiplayer")
        .set("FileDescription", "SubwaySim 2 Multiplayer Launcher")
        .compile()
        .expect("the Windows resources");
}
