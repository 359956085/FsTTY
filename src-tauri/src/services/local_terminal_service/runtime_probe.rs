//! Compile-time opt-in acceptance seam, never part of default binaries.
//! It selects a read-only Git copy; authentication, Host and Shell hooks stay unchanged.
use super::discovery::{self, ShellProgram};
use crate::models::LocalShell;
use std::path::{Path, PathBuf};
const SELECTOR: &str = "FSTTY_NATIVE_PROBE_GIT_ROOT";

fn validate(root: &Path) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err("runtime probe requires an absolute Git directory".into());
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("runtime probe Git directory: {e}"))?;
    for name in ["usr/bin/bash.exe", "usr/bin/msys-2.0.dll", "cmd/git.exe"] {
        if !root.join(name).is_file() {
            return Err(format!("runtime probe Git file is missing: {name}"));
        }
    }
    Ok(root)
}

pub(super) fn configure(root: Option<&Path>) -> Result<(), String> {
    // Called by the diagnostic CLI before its Tokio runtime or UI is created.
    std::env::remove_var(SELECTOR);
    if let Some(root) = root {
        std::env::set_var(SELECTOR, validate(root)?);
    }
    Ok(())
}

fn selected(
    root: Option<&Path>,
    shell: LocalShell,
    elevated: bool,
) -> Result<Option<ShellProgram>, String> {
    if shell != LocalShell::GitBash {
        return Ok(None);
    }
    let Some(root) = root else { return Ok(None) };
    if elevated {
        return Err("runtime probe only supports non-elevated Git Bash".into());
    }
    let root = validate(root)?;
    Ok(Some(ShellProgram {
        path: root.join("usr/bin/bash.exe").components().collect(),
        label: "Git Bash".into(),
        args: &["--login", "-i"],
    }))
}

pub(super) fn resolve(shell: LocalShell, elevated: bool) -> Result<ShellProgram, String> {
    let root = std::env::var_os(SELECTOR).map(PathBuf::from);
    selected(root.as_deref(), shell, elevated)?.map_or_else(|| discovery::resolve(shell), Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_selection_and_other_shells_keep_normal_discovery() {
        assert!(selected(None, LocalShell::GitBash, false)
            .unwrap()
            .is_none());
        for shell in [LocalShell::Cmd, LocalShell::Powershell] {
            assert!(selected(Some(Path::new("not-a-Git-root")), shell, false)
                .unwrap()
                .is_none());
        }
    }
    #[test]
    fn relative_missing_and_elevated_roots_fail_closed() {
        assert!(selected(Some(Path::new("relative")), LocalShell::GitBash, false).is_err());
        let missing = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        assert!(selected(Some(&missing), LocalShell::GitBash, false).is_err());
        assert!(selected(Some(&missing), LocalShell::GitBash, true)
            .unwrap_err()
            .contains("non-elevated"));
    }
    #[test]
    fn complete_copy_retains_default_arguments_and_requires_every_runtime_file() {
        let root = std::env::temp_dir().join(format!("git-runtime-probe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::create_dir(root.join("cmd")).unwrap();
        for name in ["usr/bin/bash.exe", "usr/bin/msys-2.0.dll"] {
            std::fs::write(root.join(name), []).unwrap();
        }
        assert!(selected(Some(&root), LocalShell::GitBash, false).is_err());
        std::fs::write(root.join("cmd/git.exe"), []).unwrap();
        let p = selected(Some(&root), LocalShell::GitBash, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            p.path,
            root.canonicalize()
                .unwrap()
                .join("usr/bin/bash.exe")
                .components()
                .collect::<PathBuf>()
        );
        assert_eq!(p.args, ["--login", "-i"]);
        // Only our three freshly created files and empty parents are removed.
        for name in ["usr/bin/bash.exe", "usr/bin/msys-2.0.dll", "cmd/git.exe"] {
            std::fs::remove_file(root.join(name)).unwrap();
        }
        for name in ["usr/bin", "usr", "cmd", ""] {
            std::fs::remove_dir(root.join(name)).unwrap();
        }
    }
}
