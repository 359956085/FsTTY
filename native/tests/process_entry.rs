//! Launch the actual binary without a desktop profile, GUI or installed runtime writes.
use std::{fs, process::Command};

fn headless(args: &[&str], success: bool) -> String {
    let root = std::env::temp_dir().join(format!("fstty-entry-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fstty-native"))
        .args(args)
        .env("APPDATA", &root)
        .env("XDG_CONFIG_HOME", &root)
        .current_dir(&root)
        .output()
        .unwrap();
    // An empty profile must remain empty even on startup errors.
    fs::remove_dir(&root).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{args:?}: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "unexpected STDIO output: {args:?}"
    );
    stderr
}

#[cfg(windows)]
#[test]
fn windows_binary_matches_broker_deployment_metadata() {
    use fstty_broker::installation::validate_desktop_payload;
    use std::path::Path;
    validate_desktop_payload(Path::new(env!("CARGO_BIN_EXE_fstty-native"))).unwrap();
    assert!(validate_desktop_payload(&std::env::current_exe().unwrap()).is_err());
}

#[cfg(windows)]
#[test]
fn legacy_installer_probe_needs_no_gui_profile_or_webview() {
    assert!(headless(&["--check-webview-runtime"], true).is_empty());
}

#[test]
fn stdio_rejects_unregistered_copy_or_disabled_profile_before_startup() {
    for args in [&["--mcp-stdio"][..], &["--client-option", "--mcp-stdio"]] {
        let error = headless(args, false);
        // With an installed desktop, the preview binary must fail the hash check.
        // On a clean machine the empty profile must leave the service disabled.
        assert!(
            error.contains("MCP 运行副本已过期") || error.contains("MCP 服务未启用"),
            "{error}"
        );
    }
}

#[test]
fn stdio_cannot_ignore_an_isolated_profile_or_invoke_probes() {
    for args in [
        &["--mcp-stdio", "--data-dir", "isolated"][..],
        &["--smoke-local", "--mcp-stdio"],
        &["--probe-git-root", "isolated", "--mcp-stdio"],
    ] {
        assert!(headless(args, false).contains("cannot be combined"));
    }
    assert!(headless(&[], false).contains("--data-dir"));
    assert!(headless(&["--data-dir", "--smoke-local"], false).contains("--data-dir"));
}

#[cfg(windows)]
#[test]
fn renaming_a_preview_cannot_open_the_installed_profile() {
    let root = std::env::temp_dir().join(format!("fstty-copy-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let copy = root.join("fstty.exe");
    fs::copy(env!("CARGO_BIN_EXE_fstty-native"), &copy).unwrap();
    let result = Command::new(&copy)
        .env("APPDATA", &root)
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(
        error.contains("已不是当前安装") || error.contains("--data-dir"),
        "{error}"
    );
    // No migration lock, logs, database or settings should have been created.
    // Windows can briefly retain the image mapping after the process exits.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match fs::remove_file(&copy) {
            Ok(()) => break,
            Err(e) if e.raw_os_error() == Some(32) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => panic!("cannot remove {}: {e}", copy.display()),
        }
    }
    fs::remove_dir(root).unwrap();
}

#[cfg(windows)]
#[test]
fn secondaries_signal_the_owner_before_any_profile_initialization() {
    use fstty_backend::native::DesktopInstance;
    let root = std::env::temp_dir().join(format!("fstty-instance-{}", uuid::Uuid::new_v4()));
    let profile = root.join("Primary 空格");
    let alias = root.join("Primary 空格").join("..").join("Primary 空格");
    let owner = DesktopInstance::acquire(&profile, false).unwrap().unwrap();
    let other = DesktopInstance::acquire(&root.join("other"), false)
        .unwrap()
        .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fstty-native"));
    cmd.env("APPDATA", &root)
        .current_dir(&root)
        .arg("--data-dir")
        .arg(&alias);
    assert!(!owner.take_activation().unwrap());
    // A burst before the first UI frame is one pending restore.
    let mut children: Vec<_> = (0..4).map(|_| cmd.spawn().unwrap()).collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while children.iter_mut().any(|c| c.try_wait().unwrap().is_none()) {
        if std::time::Instant::now() > deadline {
            for child in &mut children {
                let _ = child.kill();
                let _ = child.wait();
            }
            panic!("secondary started a desktop or stalled");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(children.iter_mut().all(|c| c.wait().unwrap().success()));
    assert!(owner.take_activation().unwrap());
    assert!(!owner.take_activation().unwrap());
    assert!(!other.take_activation().unwrap());
    // A diagnostic collision must not signal the owner or change language.
    let out = cmd.arg("--smoke-settings-en").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already in use"));
    assert!(!owner.take_activation().unwrap());
    drop(owner);
    let next = DesktopInstance::acquire(&alias, false).unwrap().unwrap();
    assert!(!next.take_activation().unwrap());
    drop((next, other));
    // A secondary must not have created logs, settings or databases.
    fs::remove_dir(profile).unwrap();
    fs::remove_dir(root.join("other")).unwrap();
    fs::remove_dir(root).unwrap();
}
