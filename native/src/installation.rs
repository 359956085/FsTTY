//! The application owns the repair job. A restored window just reattaches the panel.
use crate::{InstallationPanel, NativeHost, NativeWindow};
use fstty_backend::installation::InstallationStatus;
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::oneshot::{self, error::TryRecvError};

pub type Reply = Result<InstallationStatus, String>;
type Pending = oneshot::Receiver<Reply>;

pub struct Runtime {
    start: Box<dyn Fn(bool) -> Pending>,
    pending: RefCell<Option<Pending>>,
    status: RefCell<InstallationStatus>,
}

impl Runtime {
    pub fn installed(host: &NativeHost, executor: tokio::runtime::Handle) -> Option<Rc<Self>> {
        let directory = host.installation_directory()?;
        let host = host.clone();
        Some(Self::new(directory, move |force| {
            let host = host.clone();
            let (tx, rx) = oneshot::channel();
            executor.spawn(async move {
                let reply = host.repair_installation(force).await;
                if let Err(error) = &reply {
                    host.report_terminal_error("installation", error);
                }
                let _ = tx.send(reply);
            });
            rx
        }))
    }

    pub fn new(directory: String, start: impl Fn(bool) -> Pending + 'static) -> Rc<Self> {
        let pending = start(false);
        Rc::new(Self {
            start: Box::new(start),
            pending: RefCell::new(Some(pending)),
            status: RefCell::new(InstallationStatus {
                directory: Some(directory),
                ..Default::default()
            }),
        })
    }

    pub fn attach(self: &Rc<Self>, ui: &NativeWindow) {
        let weak = ui.as_weak();
        let runtime = self.clone();
        ui.global::<InstallationPanel>().on_repair(move || {
            let Some(ui) = weak.upgrade() else { return };
            if crate::about::allowed(&ui) && runtime.pending.borrow().is_none() {
                runtime.pending.replace(Some((runtime.start)(true)));
                runtime.render(&ui);
            }
        });
        self.render(ui);
    }

    fn render(&self, ui: &NativeWindow) {
        let status = self.status.borrow();
        let panel = ui.global::<InstallationPanel>();
        panel.set_directory(status.directory.as_deref().unwrap_or_default().into());
        panel.set_busy(self.pending.borrow().is_some());
        panel.set_issues(status.issues.join("\n").into());
        panel.set_restart_agent(status.restart_agent);
    }

    pub fn poll(&self, ui: &NativeWindow) {
        let result = match self.pending.borrow_mut().as_mut().map(Pending::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Err(TryRecvError::Closed)) => Err("Repair interrupted / 修复任务中断".into()),
            Some(Ok(result)) => result,
        };
        self.pending.take();
        let mut status = self.status.borrow_mut();
        match result {
            Ok(value) => {
                status.issues = value.issues;
                status.restart_agent |= value.restart_agent;
            }
            Err(error) => status.issues = vec![error],
        }
        drop(status);
        self.render(ui);
    }

    pub async fn shutdown(&self) {
        if let Some(pending) = self.pending.take() {
            let _ = pending.await;
        }
    }
}
