//! One application-level update session, independent of transient Slint windows.
use crate::{NativeHost, NativeWindow, UpdatePanel};
use fstty_core::models::{AppUpdateInfo, AppUpdateSource, Language};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::{oneshot, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Automatic,
    Check,
    Download,
    Install,
    Ignore,
    Discard,
}
pub enum Outcome {
    Checked(Option<AppUpdateInfo>),
    Verified(Package),
    Cleared,
}
// Transfer ownership with the reply so cancelling also drops a buffered download.
#[derive(Clone)]
pub enum Package {
    #[cfg(windows)]
    Download(std::sync::Arc<fstty_backend::native::updates::VerifiedDownload>),
    Probe(usize),
}
impl Package {
    fn size(&self) -> usize {
        match self {
            #[cfg(windows)]
            Self::Download(download) => download.size(),
            Self::Probe(size) => *size,
        }
    }
}
pub type Reply = Result<Outcome, String>;
pub type Progress = (u64, Option<u64>);
type Saves = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(), fstty_core::models::AppError>> + Send>,
>;
pub struct Install {
    pub package: Package,
    pub saves: Saves,
}
pub struct Request {
    pub action: Action,
    pub install: Option<Install>,
    pub reply: oneshot::Sender<Reply>,
    pub progress: watch::Sender<Progress>,
}
struct Pending {
    action: Action,
    reply: oneshot::Receiver<Reply>,
    progress: watch::Receiver<Progress>,
}
#[derive(Default)]
struct State {
    pending: Option<Pending>,
    info: Option<AppUpdateInfo>,
    verified: Option<Package>,
    error: Option<String>,
    current: bool,
    notice: bool,
    exit_requested: bool,
    english: Option<bool>,
}

pub struct Runtime {
    start: Box<dyn Fn(Request)>,
    state: RefCell<State>,
}

impl Runtime {
    pub fn installed(host: &NativeHost, executor: tokio::runtime::Handle) -> Option<Rc<Self>> {
        host.installation_directory()?;
        #[cfg(windows)]
        {
            let auto = host.settings().ok()?.auto_update;
            let service = std::sync::Arc::new(tokio::sync::Mutex::new(Session::default()));
            let host = host.clone();
            Some(Self::new(
                auto,
                move |Request {
                          action,
                          install,
                          mut reply,
                          progress,
                      }| {
                    let host = host.clone();
                    let service = service.clone();
                    executor.spawn(async move {
                        let mut session = service.lock().await;
                        let work = session.run(&host, action, progress, install);
                        let result = tokio::select! {
                            biased;
                            _=reply.closed(), if !matches!(action, Action::Ignore | Action::Install) => return,
                            result=work=>result,
                        };
                        let _ = reply.send(result);
                    });
                },
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = executor;
            None
        }
    }

    pub fn new(automatic: bool, start: impl Fn(Request) + 'static) -> Rc<Self> {
        let runtime = Rc::new(Self {
            start: Box::new(start),
            state: Default::default(),
        });
        if automatic {
            runtime.dispatch(Action::Automatic);
        }
        runtime
    }

    fn dispatch(&self, action: Action) {
        self.submit(action, None);
    }

    pub fn installing(&self) -> bool {
        self.state
            .borrow()
            .pending
            .as_ref()
            .is_some_and(|p| p.action == Action::Install)
    }

    pub fn exit_requested(&self) -> bool {
        self.state.borrow().exit_requested
    }

    fn submit(&self, action: Action, saves: Option<Saves>) {
        let mut state = self.state.borrow_mut();
        if state.pending.is_some() || state.exit_requested {
            return;
        }
        let install = match action {
            Action::Automatic | Action::Check if state.info.is_none() => None,
            Action::Ignore | Action::Download
                if state.info.is_some() && state.verified.is_none() =>
            {
                None
            }
            Action::Install if state.info.is_some() => {
                let (Some(package), Some(saves)) = (state.verified.clone(), saves) else {
                    return;
                };
                Some(Install { package, saves })
            }
            Action::Discard if state.info.is_some() => None,
            _ => return,
        };
        state.error = None;
        state.current = false;
        let (reply, rx) = oneshot::channel();
        let (progress, changes) = watch::channel((0, None));
        state.pending = Some(Pending {
            action,
            reply: rx,
            progress: changes,
        });
        drop(state);
        (self.start)(Request {
            action,
            install,
            reply,
            progress,
        });
    }

    fn cancel(&self) {
        let mut state = self.state.borrow_mut();
        if state.pending.as_ref().is_some_and(|p| {
            matches!(
                p.action,
                Action::Check | Action::Automatic | Action::Download
            )
        }) {
            state.pending = None;
        }
    }

    pub fn attach(
        self: &Rc<Self>,
        ui: &NativeWindow,
        prepare: impl Fn(&NativeWindow) -> Option<Saves> + 'static,
    ) {
        let panel = ui.global::<UpdatePanel>();
        let weak = ui.as_weak();
        let runtime = self.clone();
        panel.on_action(move |value| {
            let Some(ui) = weak.upgrade() else { return };
            if !crate::about::allowed(&ui) {
                return;
            }
            match value {
                0 if !ui.get_general_busy() => runtime.dispatch(Action::Check),
                1 if !ui.get_general_busy() => runtime.dispatch(Action::Download),
                2 => runtime.dispatch(Action::Ignore),
                3 => runtime.dispatch(Action::Discard),
                4 => runtime.cancel(),
                5 if !ui.get_general_busy()
                    && !ui.global::<crate::InstallationPanel>().get_busy()
                    && !ui.global::<UpdatePanel>().get_busy()
                    && ui.global::<UpdatePanel>().get_verified() =>
                {
                    runtime.submit(Action::Install, prepare(&ui))
                }
                _ => return,
            }
            runtime.render(&ui);
        });
        self.render(ui);
    }

    pub fn poll(&self, ui: &NativeWindow) {
        let mut s = self.state.borrow_mut();
        let mut changed = s.english != Some(ui.get_settings_english());
        if let Some(pending) = s.pending.as_mut() {
            use oneshot::error::TryRecvError;
            let result = match pending.reply.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Closed) => Some(Err("Update interrupted / 更新任务中断".into())),
            };
            if let Some(result) = result {
                let action = pending.action;
                let auto = action == Action::Automatic;
                s.pending = None;
                match result {
                    Ok(Outcome::Checked(info)) => {
                        s.current = !auto && info.is_none();
                        s.notice = auto && info.is_some();
                        s.info = info;
                    }
                    Ok(Outcome::Verified(package)) => s.verified = Some(package),
                    Ok(Outcome::Cleared) => {
                        s.exit_requested = action == Action::Install;
                        s.info = None;
                        s.verified = None;
                        s.notice = false;
                    }
                    Err(error) => s.error = Some(error),
                }
                changed = true;
            } else if pending.progress.has_changed().unwrap_or(false) {
                changed = true;
            }
        }
        if s.notice {
            s.notice = false;
            if let Some(info) = &s.info {
                let text = if ui.get_settings_english() {
                    "Update available in About"
                } else {
                    "发现新版本，请前往「关于」查看"
                };
                ui.invoke_app_notice(format!("{text} · v{}", info.version).into());
            }
        }
        drop(s);
        if changed {
            self.render(ui);
        }
    }

    fn render(&self, ui: &NativeWindow) {
        let mut s = self.state.borrow_mut();
        let en = ui.get_settings_english();
        s.english = Some(en);
        let panel = ui.global::<UpdatePanel>();
        panel.set_enabled(true);
        panel.set_busy(s.pending.is_some());
        panel.set_installing(
            s.pending
                .as_ref()
                .is_some_and(|job| job.action == Action::Install),
        );
        panel.set_available(s.info.is_some());
        panel.set_verified(s.verified.is_some());
        panel.set_current(s.current);
        panel.set_error(s.error.as_deref().unwrap_or_default().into());
        let mut title = String::new();
        let mut notes = String::new();
        if let Some(info) = &s.info {
            let source = match info.source {
                AppUpdateSource::Mirror if en => "Official mirror",
                AppUpdateSource::Mirror => "官方镜像",
                AppUpdateSource::GitHub => "GitHub",
            };
            title = format!("v{} · {source}", info.version);
            if let Some(package) = &s.verified {
                title.push_str(&format!(" · {} KiB", package.size().div_ceil(1024)));
            }
            let language = if en { Language::EnUs } else { Language::ZhCn };
            notes =
                fstty_core::about::localized(info.body.as_deref().unwrap_or_default(), &language)
                    .unwrap_or_default();
        }
        panel.set_title(title.into());
        panel.set_notes(notes.into());
        let mut cancellable = false;
        let mut progress = String::new();
        if let Some(job) = &mut s.pending {
            cancellable = matches!(
                job.action,
                Action::Check | Action::Automatic | Action::Download
            );
            progress = match job.action {
                Action::Download => {
                    let (received, total) = *job.progress.borrow_and_update();
                    let label = if en {
                        "Downloading and verifying"
                    } else {
                        "下载并验签中"
                    };
                    match total {
                        Some(n) => format!("{label} · {} / {} KiB", received / 1024, n / 1024),
                        None => format!("{label} · {} KiB", received / 1024),
                    }
                }
                Action::Check | Action::Automatic => {
                    if en { "Checking…" } else { "正在检查…" }.into()
                }
                Action::Install => if en {
                    "Preparing update. Complete the Windows prompts."
                } else {
                    "正在准备更新，请在 Windows 窗口中确认。"
                }
                .into(),
                _ => if en { "Saving…" } else { "正在保存…" }.into(),
            };
        }
        panel.set_cancellable(cancellable);
        panel.set_progress(progress.into());
    }

    pub async fn shutdown(&self) {
        let pending = self.state.borrow_mut().pending.take();
        if let Some(job) = pending.filter(|p| matches!(p.action, Action::Ignore | Action::Install))
        {
            let _ = job.reply.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstty_core::models::AppUpdateSource;

    #[test]
    fn cancellation_discards_a_buffered_download_and_allows_retry() {
        let runtime = Runtime::new(false, |request| {
            assert_eq!(request.action, Action::Download);
            assert!(request
                .reply
                .send(Ok(Outcome::Verified(Package::Probe(4096))))
                .is_ok());
        });
        runtime.state.borrow_mut().info = Some(AppUpdateInfo {
            version: "9.8.7".into(),
            source: AppUpdateSource::GitHub,
            date: None,
            body: None,
        });
        runtime.dispatch(Action::Download);
        runtime.cancel();
        {
            let state = runtime.state.borrow();
            assert!(state.pending.is_none() && state.verified.is_none());
            assert!(state.info.is_some());
        }
        runtime.dispatch(Action::Download);
        assert!(runtime.state.borrow().pending.is_some());
    }
}

#[cfg(windows)]
#[derive(Default)]
struct Session {
    offer: Option<fstty_backend::native::updates::Offer>,
}
#[cfg(windows)]
impl Session {
    async fn run(
        &mut self,
        host: &NativeHost,
        action: Action,
        progress: watch::Sender<Progress>,
        install: Option<Install>,
    ) -> Reply {
        if matches!(action, Action::Check | Action::Automatic) {
            self.offer = host.check_update(action == Action::Automatic).await?;
            return Ok(Outcome::Checked(
                self.offer.as_ref().map(|o| o.info().clone()),
            ));
        }
        let offer = self.offer.as_ref().ok_or("Check again / 请重新检查更新")?;
        if action == Action::Download {
            let verified = host
                .download_update(offer, |n, total| {
                    progress.send_replace((n, total));
                })
                .await?;
            return Ok(Outcome::Verified(Package::Download(std::sync::Arc::new(
                verified,
            ))));
        }
        if action == Action::Install {
            let Some(Install {
                package: Package::Download(download),
                saves,
            }) = install
            else {
                return Err("Download required / 请重新下载更新包".into());
            };
            saves
                .await
                .map_err(|e| format!("Cannot save settings / 设置保存失败 · {e}"))?;
            host.install_update(&download).await?;
        }
        if action == Action::Ignore {
            host.ignore_update(offer).await?;
        }
        *self = Self::default();
        Ok(Outcome::Cleared)
    }
}
