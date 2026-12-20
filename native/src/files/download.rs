//! Frozen selection -> independently observed OS chooser -> application-owned file jobs.
use super::*;
use fstty_core::{
    desktop_actions::{Outcome, Pending, Request},
    download::Plan,
};
struct Choice {
    reply: Pending,
    plan: Plan,
}
#[derive(Default)]
pub(super) struct State {
    choice: Option<Choice>,
}
impl State {
    pub(super) fn idle(&self) -> bool {
        self.choice.is_none()
    }
}
impl Ui {
    pub(super) fn download(&self, ui: &NativeWindow, plan: Plan) {
        if !self.download.borrow().idle()
            || self.desktop.status().busy
            || !self.runtime.tasks.available(&plan.target)
            || self.current(ui).is_none_or(|c| c.target != plan.target)
            || Self::blocked(ui)
        {
            return;
        }
        let request = Request::TransferDestination {
            owner: crate::window_owner(ui),
            suggested_name: plan.suggested_name.clone(),
            english: ui.get_settings_english(),
        };
        match self.desktop.start_observed(request) {
            Ok(reply) => {
                self.blur();
                self.download.borrow_mut().choice = Some(Choice { reply, plan });
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }
    pub(super) fn sync_download(&self, ui: &NativeWindow) {
        let result = self
            .download
            .borrow()
            .choice
            .as_ref()
            .and_then(|c| c.reply.result());
        if let Some(result) = result {
            let Some(choice) = self.download.borrow_mut().choice.take() else {
                return;
            };
            if let Some(current) = self.current(ui).filter(|c| c.target == choice.plan.target) {
                let result = match result {
                    Ok(Outcome::TransferDestination(Some(path))) => match choice
                        .plan
                        .operation(&current.target, path)
                        .and_then(|op| self.runtime.tasks.begin(current.target, op))
                    {
                        Ok(start) => {
                            self.runtime
                                .task_starts
                                .borrow_mut()
                                .push((choice.plan.target, start));
                            Ok(())
                        }
                        Err(e) => Err(e.to_string()),
                    },
                    Ok(Outcome::TransferDestination(None)) => Ok(()),
                    Ok(_) => Err(if ui.get_settings_english() {
                        "Unexpected download chooser response"
                    } else {
                        "下载选择窗口返回了无效结果"
                    }
                    .into()),
                    Err(e) => Err(e.to_string()),
                };
                if let Err(e) = result {
                    ui.invoke_app_notice(e.into());
                }
                if ui.get_files_open() && !Self::blocked(ui) {
                    ui.invoke_focus_files_list();
                }
            } else {
                ui.invoke_app_notice(
                    if ui.get_settings_english() {
                        "Download target changed or disconnected. Select again."
                    } else {
                        "下载目标连接已变化或失效，请重新选择。"
                    }
                    .into(),
                );
            }
        }
    }
}
