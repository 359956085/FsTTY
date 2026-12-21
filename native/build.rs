#[path = "../src-tauri/windows_version.rs"]
mod windows_version;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_version::embed(
            "fstty-native",
            "fstty",
            "FsTTY",
            Some(include_bytes!("../src-tauri/icons/icon.ico")),
        );
    }
    // Generated native widget initialization needs more stack in unoptimized Windows builds.
    // Reserve virtual address space only; keep the release linker settings unchanged.
    if std::env::var("PROFILE").as_deref() == Ok("debug")
        && std::env::var("TARGET").is_ok_and(|t| t.ends_with("windows-msvc"))
    {
        println!("cargo:rustc-link-arg-bin=fstty-native=/STACK:16777216");
    }
    let directory = std::env::var_os("DEP_SLINT_TERM_UI_UI").expect("slint-term UI directory");
    let config = slint_build::CompilerConfiguration::new().with_library_paths(
        [("slint-term".to_owned(), std::path::PathBuf::from(directory))].into(),
    );
    let ui = std::env::var("FSTTY_NATIVE_UI").unwrap_or_else(|_| "ui/main.slint".into());
    println!("cargo:rerun-if-env-changed=FSTTY_NATIVE_UI");
    slint_build::compile_with_config(ui, config).expect("native UI");
}
