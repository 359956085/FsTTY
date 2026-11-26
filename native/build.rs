fn main() {
    let directory = std::env::var_os("DEP_SLINT_TERM_UI_UI").expect("slint-term UI directory");
    let config = slint_build::CompilerConfiguration::new().with_library_paths(
        [("slint-term".to_owned(), std::path::PathBuf::from(directory))].into(),
    );
    let ui = std::env::var("FSTTY_NATIVE_UI").unwrap_or_else(|_| "ui/main.slint".into());
    println!("cargo:rerun-if-env-changed=FSTTY_NATIVE_UI");
    slint_build::compile_with_config(ui, config).expect("native UI");
}
