//! FsTTY remote move planning; no SDK or transport types.
use super::*;
fn canonical(path: &str) -> Result<String, AppError> {
    directory(path)?;
    let mut parts = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}
/// Return canonical destination directory and final path. Paths preserve literal spaces.
pub fn move_target(path: &str, destination: &str) -> Result<(String, String), AppError> {
    let source = canonical(path)?;
    if source == "/" {
        return Err(invalid());
    }
    let destination = canonical(destination)?;
    let name = source.rsplit('/').next().ok_or_else(invalid)?;
    let result = if destination == "/" {
        format!("/{name}")
    } else {
        format!("{destination}/{name}")
    };
    directory(&result)?;
    if result == source || destination == source || destination.starts_with(&(source + "/")) {
        return Err(invalid());
    }
    Ok((destination, result))
}
impl Controller {
    pub fn open_move(
        &self,
        target: Target,
        parent: String,
        entry: FileEntry,
    ) -> Result<(), AppError> {
        self.open_entry(target, parent, Some(entry), true)
    }
}

impl Controller {
    /// A validated pointer drop is an explicit submit. Pending UI stays nonmodal;
    /// a failed write retains the usual move dialog and draft for manual retry.
    pub fn move_from_drop(
        &self,
        target: Target,
        parent: String,
        entry: FileEntry,
        destination: String,
    ) -> Result<(), AppError> {
        directory(&parent)?;
        let expected = if parent == "/" {
            format!("/{}", entry.name)
        } else {
            format!("{parent}/{}", entry.name)
        };
        if entry.path != expected
            || entry.name.is_empty()
            || entry.name == "."
            || entry.name == ".."
            || entry.name.contains('/')
            || entry.name.chars().any(char::is_control)
            || !matches!(
                entry.kind,
                crate::models::FileKind::File | crate::models::FileKind::Folder
            )
        {
            return Err(invalid());
        }
        let (destination, path) = move_target(&entry.path, &destination)?;
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy(
                "File operation is busy / 文件操作正在处理".into(),
            ));
        }
        let reservation = self.tasks.reserve(&target)?;
        let completed = s.status.completed.clone();
        let revision = s.status.revision;
        let operation = Operation::Move {
            path: entry.path.clone(),
            destination: destination.clone(),
        };
        s.status = Status {
            revision,
            completed,
            open: true,
            busy: true,
            background: true,
            target: Some(target.clone()),
            parent: parent.clone(),
            kind: Some(Kind::Move { path: entry.path }),
            draft: destination,
            ..Default::default()
        };
        self.publish(&mut s);
        drop(s);
        let completion = Completion {
            inner: self.inner.clone(),
            reservation: Some(reservation),
            target: target.clone(),
            path,
            parent,
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            completion.finish(store.apply(target, operation).await);
        });
        Ok(())
    }
}
