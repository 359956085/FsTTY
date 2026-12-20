//! Native general preferences. Confirmed publication, field-only writes and existing atomic storage.
use crate::{
    appearance::SaveFuture,
    committed,
    models::{AppError, AppSettings, Language, UpdateSourcePreference},
};
use std::sync::Arc;
#[derive(Clone, PartialEq, Eq)]
pub struct Values {
    pub language: Language,
    pub local_highlight: bool,
    pub remote_clipboard: bool,
    pub log_inputs: bool,
    pub auto_update: bool,
    pub update_source: UpdateSourcePreference,
    pub proxy_enabled: bool,
    pub proxy_address: String,
}
impl From<&AppSettings> for Values {
    fn from(s: &AppSettings) -> Self {
        Self {
            language: s.language.clone(),
            local_highlight: s.local_terminal_highlight_enabled,
            remote_clipboard: s.allow_remote_clipboard_write,
            log_inputs: s.record_mcp_tool_inputs,
            auto_update: s.auto_update,
            update_source: s.update_source,
            proxy_enabled: s.proxy_enabled,
            proxy_address: s.proxy_address.clone(),
        }
    }
}
#[derive(Clone)]
pub enum Change {
    Language(Language),
    LocalHighlight(bool),
    RemoteClipboard(bool),
    LogInputs(bool),
    AutoUpdate(bool),
    UpdateSource(UpdateSourcePreference),
    Proxy { enabled: bool, address: String },
}
pub trait Store: Send + Sync + 'static {
    fn save(&self, change: Change) -> SaveFuture<'_>;
}
#[derive(Clone)]
struct Revision {
    value: Values,
    change: Option<Change>,
}
struct Adapter(Arc<dyn Store>);
impl committed::Store<Revision> for Adapter {
    fn save(&self, next: Revision) -> SaveFuture<'_> {
        match next.change {
            Some(change) => self.0.save(change),
            None => Box::pin(async { Ok(()) }),
        }
    }
}
#[derive(Clone)]
pub struct Controller {
    inner: committed::Controller<Revision>,
}
impl Controller {
    pub fn new(value: Values, store: Arc<dyn Store>, executor: tokio::runtime::Handle) -> Self {
        Self {
            inner: committed::Controller::new(
                Revision {
                    value,
                    change: None,
                },
                Arc::new(Adapter(store)),
                executor,
            ),
        }
    }
    pub fn status(&self) -> committed::Status<Values> {
        let s = self.inner.status();
        committed::Status {
            value: s.value.value,
            saving: s.saving,
            error: s.error,
            revision: s.revision,
        }
    }
    pub fn change(&self, mut change: Change) -> Result<(), AppError> {
        self.inner.edit(move |current| {
            let mut next = current.value.clone();
            match &mut change {
                Change::Language(v) => next.language = v.clone(),
                Change::LocalHighlight(v) => next.local_highlight = *v,
                Change::RemoteClipboard(v) => next.remote_clipboard = *v,
                Change::LogInputs(v) => next.log_inputs = *v,
                Change::AutoUpdate(v) => next.auto_update = *v,
                Change::UpdateSource(v) => next.update_source = *v,
                Change::Proxy { enabled, address } => {
                    *address = address.trim().into();
                    if *enabled
                        && fstty_network::parse_proxy(address)
                            .map_err(AppError::Validation)?
                            .is_none()
                    {
                        return Err(AppError::Validation(
                            "Enter a proxy address before enabling / 开启代理前请输入地址".into(),
                        ));
                    }
                    next.proxy_enabled = *enabled;
                    next.proxy_address = address.clone();
                }
            }
            if next == current.value {
                return Ok(None);
            }
            Ok(Some(Revision {
                value: next,
                change: Some(change),
            }))
        })
    }
    pub async fn wait(&self) -> Result<(), AppError> {
        self.inner.wait().await
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.inner.shutdown().await
    }
}
#[cfg(test)]
mod tests;
