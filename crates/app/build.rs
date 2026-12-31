use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
    println!("cargo:rerun-if-changed=../../.git/refs/tags");
    println!("cargo:rerun-if-changed=../../.git/packed-refs");
    let version = Command::new("git")
        .args(["describe", "--tags", "--long", "--always"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|version| version.trim().to_owned())
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    println!("cargo:rustc-env=TERMINAL_BUILD_VERSION={version}");

    println!("cargo:rerun-if-changed=../../assets/branding/windows/terminal.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../assets/branding/windows/terminal.ico")
            .set("FileDescription", "Terminal")
            .set("ProductName", "Terminal")
            .set("InternalName", "terminal")
            .set("OriginalFilename", "terminal.exe")
            .compile()
            .expect("could not compile Terminal Windows resources");
    }
}
