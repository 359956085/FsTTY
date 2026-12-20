//! Sequential roots; cancellation never drops an in-flight SFTP future.
use super::*;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    Stopped { modified: bool },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteState {
    Pending,
    Running,
    Deleted,
    Failed(String),
    Stopped { modified: bool },
}
#[derive(Clone, Debug)]
pub struct DeleteItem {
    pub path: String,
    pub directory: bool,
    pub state: DeleteState,
}
impl Controller {
    pub fn open_delete(
        &self,
        target: Target,
        parent: String,
        entries: Vec<FileEntry>,
    ) -> Result<(), AppError> {
        directory(&parent)?;
        if entries.is_empty() || entries.len() > 256 {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        let mut items = Vec::new();
        for entry in entries {
            let path = if parent == "/" {
                format!("/{}", entry.name)
            } else {
                format!("{parent}/{}", entry.name)
            };
            if entry.name.is_empty()
                || entry.name == "."
                || entry.name == ".."
                || entry.name.contains('/')
                || entry.name.chars().any(char::is_control)
                || entry.path != path
            {
                return Err(invalid());
            }
            directory(&path)?;
            if seen.insert(path.clone()) {
                items.push(DeleteItem {
                    path,
                    directory: entry.kind == crate::models::FileKind::Folder,
                    state: DeleteState::Pending,
                });
            }
        }
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy || !self.tasks.available(&target) {
            return Err(AppError::Busy(
                "File operation is busy / 文件操作正在处理".into(),
            ));
        }
        let revision = s.status.revision;
        let completed = s.status.completed.clone();
        s.status = Status {
            revision,
            completed,
            open: true,
            target: Some(target),
            parent,
            kind: Some(Kind::Delete),
            items: Arc::new(items),
            ..Default::default()
        };
        self.publish(&mut s);
        Ok(())
    }
    pub(super) fn submit_delete(&self, expected: &Target) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed
            || s.status.target.as_ref() != Some(expected)
            || !matches!(s.status.kind, Some(Kind::Delete))
            || !s.status.can_submit()
        {
            return Err(invalid());
        }
        let reservation = self.tasks.reserve(expected)?;
        let mut items = (*s.status.items).clone();
        for item in &mut items {
            if !matches!(item.state, DeleteState::Deleted) {
                item.state = DeleteState::Pending;
            }
        }
        s.status.items = Arc::new(items);
        s.status.busy = true;
        s.status.cancel_requested = false;
        s.status.error = None;
        self.inner.cancel.send_replace(false);
        self.publish(&mut s);
        let target = expected.clone();
        let parent = s.status.parent.clone();
        let paths = s
            .status
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| !matches!(i.state, DeleteState::Deleted))
            .map(|(index, i)| (index, i.path.clone()))
            .collect::<Vec<_>>();
        drop(s);
        let completion = Completion {
            inner: self.inner.clone(),
            reservation: Some(reservation),
            path: String::new(),
            target: target.clone(),
            parent,
            done: false,
        };
        let store = self.store.clone();
        let cancel = self.inner.cancel.subscribe();
        self.executor.spawn(async move {
            for (index, path) in paths {
                if *cancel.borrow() {
                    break;
                }
                completion.item(index, DeleteState::Running);
                let result = store.delete(target.clone(), path, cancel.clone()).await;
                let stop = matches!(result, Ok(DeleteOutcome::Stopped { .. }));
                completion.item(
                    index,
                    match result {
                        Ok(DeleteOutcome::Deleted) => DeleteState::Deleted,
                        Ok(DeleteOutcome::Stopped { modified }) => {
                            DeleteState::Stopped { modified }
                        }
                        Err(e) => DeleteState::Failed(e.to_string()),
                    },
                );
                if stop {
                    break;
                }
            }
            completion.finish(Ok(()));
        });
        Ok(())
    }
}
impl Completion {
    fn item(&self, index: usize, value: DeleteState) {
        let mut s = self.inner.state.lock().unwrap();
        let mut items = (*s.status.items).clone();
        items[index].state = value;
        s.status.items = Arc::new(items);
        s.status.revision = s.status.revision.wrapping_add(1);
        self.inner.updates.send_replace(s.status.clone());
    }
}
