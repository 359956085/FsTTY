//! Committed SFTP paths only; a draft or stale pointer is never a navigation target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breadcrumb {
    pub label: String,
    pub path: String,
}
pub fn breadcrumbs(path: &str) -> Vec<Breadcrumb> {
    if !crate::workspace_state::valid_directory(path, false) {
        return vec![];
    }
    let mut rows = vec![Breadcrumb {
        label: "/".into(),
        path: "/".into(),
    }];
    let mut current = String::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        current.push('/');
        current.push_str(segment);
        rows.push(Breadcrumb {
            label: segment.into(),
            path: current.clone(),
        });
    }
    rows
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn committed_paths_preserve_unicode_spaces_and_literal_names() {
        let rows = breadcrumbs("/home/中文 long name/part%20/last\\name");
        assert_eq!(
            rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            ["/", "home", "中文 long name", "part%20", "last\\name"]
        );
        assert_eq!(rows[2].path, "/home/中文 long name");
        assert_eq!(
            rows.last().unwrap().path,
            "/home/中文 long name/part%20/last\\name"
        );
        assert_eq!(
            breadcrumbs("/"),
            [Breadcrumb {
                label: "/".into(),
                path: "/".into()
            }]
        );
        for path in ["", "relative", "C:/Users", "/bad\npath", "/bad\0"] {
            assert!(breadcrumbs(path).is_empty());
        }
    }
}
