//! Explicit diagnostic Shell selection. No setting or production fallback changes.
use std::{io, path::Path};
fn requested_root(args: &[String]) -> io::Result<Option<&Path>> {
    let indexes: Vec<_> = args
        .iter()
        .enumerate()
        .filter_map(|(i, a)| (a == "--probe-git-root").then_some(i))
        .collect();
    let Some(&index) = indexes.first() else {
        return Ok(None);
    };
    let root = args
        .get(index + 1)
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| io::Error::other("--probe-git-root needs an absolute Git copy directory"))?;
    let data = args
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| Path::new(&p[1]));
    if indexes.len() != 1
        || !Path::new(root).is_absolute()
        || !data.is_some_and(Path::is_absolute)
        || !args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--smoke-local" | "--smoke-history" | "--smoke-history-en"
            )
        })
    {
        return Err(io::Error::other("Git runtime probe requires one absolute root, an absolute --data-dir and an explicit smoke scenario"));
    }
    Ok(Some(Path::new(root)))
}
pub fn configure(args: &[String]) -> io::Result<()> {
    let root = requested_root(args)?;
    #[cfg(all(windows, feature = "runtime-probe"))]
    {
        fstty_backend::native::NativeHost::configure_git_runtime_probe(root)
            .map_err(io::Error::other)
    }
    #[cfg(not(all(windows, feature = "runtime-probe")))]
    {
        if root.is_some() {
            return Err(io::Error::other(
                "--probe-git-root requires the Windows runtime-probe diagnostic feature",
            ));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|a| (*a).into()).collect()
    }
    #[test]
    fn normal_acceptance_has_no_override() {
        assert!(requested_root(&args(&["app", "--smoke-local"]))
            .unwrap()
            .is_none());
    }
    #[test]
    fn malformed_requests_are_rejected() {
        for a in [
            vec!["app", "--probe-git-root"],
            vec!["app", "--probe-git-root", "relative"],
            vec!["app", "--probe-git-root", "--smoke-local"],
        ] {
            assert!(requested_root(&args(&a)).is_err());
        }
    }
    #[test]
    fn requires_smoke_isolated_data_and_exactly_one_root() {
        let root = std::env::temp_dir();
        let root = root.to_str().unwrap();
        let accepted = args(&[
            "app",
            "--probe-git-root",
            root,
            "--data-dir",
            root,
            "--smoke-history",
        ]);
        assert_eq!(requested_root(&accepted).unwrap(), Some(Path::new(root)));
        for rejected in [
            args(&[
                "app",
                "--probe-git-root",
                root,
                "--data-dir",
                root,
                "--smoke-unknown",
            ]),
            args(&["app", "--probe-git-root", root, "--data-dir", root]),
            args(&[
                "app",
                "--probe-git-root",
                root,
                "--data-dir",
                "relative",
                "--smoke-history",
            ]),
            args(&[
                "app",
                "--probe-git-root",
                root,
                "--data-dir",
                root,
                "--smoke-history",
                "--probe-git-root",
                root,
            ]),
        ] {
            assert!(requested_root(&rejected).is_err());
        }
    }
}
