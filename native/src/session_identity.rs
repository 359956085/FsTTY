//! Application presentation only. No view allocation, transport access or credential lookup.
use crate::{
    runtime::{Phase, TerminalHandle},
    TabStatus, TerminalKind, TerminalPane,
};
use fstty_core::{catalogue::Target, models::LocalShell};

pub fn kind(shell: LocalShell) -> TerminalKind {
    match shell {
        LocalShell::Cmd => TerminalKind::Cmd,
        LocalShell::Powershell => TerminalKind::Powershell,
        LocalShell::GitBash => TerminalKind::GitBash,
    }
}
pub fn catalogue_kind(target: Option<&Target>) -> TerminalKind {
    match target {
        Some(Target::Local(s)) => kind(s.shell),
        Some(Target::Quick(shell, _)) => kind(*shell),
        Some(Target::Ssh(_)) | None => TerminalKind::Ssh,
    }
}
pub fn status(phase: &Phase) -> TabStatus {
    match phase {
        Phase::Restored => TabStatus::Idle,
        Phase::Opening => TabStatus::Opening,
        Phase::Running => TabStatus::Running,
        Phase::Exited(_) | Phase::Closed => TabStatus::Exited,
        Phase::Failed(_) => TabStatus::Failed,
    }
}
fn description(kind: TerminalKind, admin: bool, state: TabStatus, english: bool) -> String {
    let name = match kind {
        TerminalKind::Ssh => "SSH",
        TerminalKind::Cmd => "CMD",
        TerminalKind::Powershell => "PowerShell",
        TerminalKind::GitBash => "Git Bash",
    };
    let role = if kind == TerminalKind::Ssh {
        ""
    } else {
        match (admin, english) {
            (true, true) => " · Administrator",
            (true, false) => " · 管理员权限",
            (false, true) => " · Standard",
            (false, false) => " · 普通权限",
        }
    };
    let state = match (state, english) {
        (TabStatus::Idle, true) => "Not started",
        (TabStatus::Idle, false) => "未启动",
        (TabStatus::Opening, true) => "Connecting",
        (TabStatus::Opening, false) => "正在连接",
        (TabStatus::Running, true) => "Running",
        (TabStatus::Running, false) => "运行中",
        (TabStatus::Exited, true) => "Stopped",
        (TabStatus::Exited, false) => "已停止",
        (TabStatus::Failed, true) => "Failed",
        (TabStatus::Failed, false) => "失败",
    };
    format!("{name}{role} · {state}")
}
/// Human-facing lifecycle text; transport errors stay intact and issues appear only once.
pub fn status_text(snapshot: &crate::runtime::Snapshot, english: bool) -> String {
    let issue = snapshot.issue.as_deref().map(|issue| {
        if english && issue == crate::runtime::HISTORY_BUDGET_NOTICE {
            "Terminal history was trimmed to fit the memory budget"
        } else {
            issue
        }
    });
    let text = match (&snapshot.phase, english) {
        (Phase::Restored, true) => "Restored tab — connect to start".into(),
        (Phase::Restored, false) => "标签已恢复，点击连接后启动".into(),
        (Phase::Opening, true) => "Connecting…".into(),
        (Phase::Opening, false) => "正在连接…".into(),
        (Phase::Running, _) => issue
            .unwrap_or_else(|| crate::remote_shell::message(snapshot.remote_shell, english))
            .into(),
        (Phase::Exited(Some(code)), true) => format!("Process exited (code {code})"),
        (Phase::Exited(Some(code)), false) => format!("进程已退出（退出码 {code}）"),
        (Phase::Exited(None), true) => "Process exited".into(),
        (Phase::Exited(None), false) => "进程已退出".into(),
        (Phase::Closed, true) => "Closed".into(),
        (Phase::Closed, false) => "已关闭".into(),
        (Phase::Failed(error), _) => error.clone(),
    };
    match issue {
        Some(issue) if !issue.is_empty() && !text.contains(issue) => format!("{text} · {issue}"),
        _ => text,
    }
}
pub fn pane(
    terminal: &TerminalHandle,
    snapshot: &crate::runtime::Snapshot,
    english: bool,
) -> TerminalPane {
    let (kind, administrator) = terminal
        .local_profile()
        .map(|(s, a)| (kind(s), a))
        .unwrap_or((TerminalKind::Ssh, false));
    let status = status(&snapshot.phase);
    TerminalPane {
        key: terminal.id().to_string().into(),
        title: snapshot.title.clone().into(),
        kind,
        administrator,
        status,
        status_label: description(kind, administrator, status, english).into(),
        ..Default::default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(phase: Phase, issue: Option<&str>) -> crate::runtime::Snapshot {
        crate::runtime::Snapshot {
            title: "user title".into(),
            phase,
            directory: None,
            previous_directory: None,
            remote_shell: fstty_core::remote_shell::Status::NotApplicable,
            integration_shell: None,
            issue: issue.map(str::to_owned),
            local_history_clear: false,
            local_history_control: false,
        }
    }
    #[test]
    fn lifecycle_text_localizes_known_and_unknown_exit_codes() {
        for (phase, en, zh) in [
            (Phase::Opening, "Connecting…", "正在连接…"),
            (
                Phase::Exited(Some(0)),
                "Process exited (code 0)",
                "进程已退出（退出码 0）",
            ),
            (
                Phase::Exited(Some(7)),
                "Process exited (code 7)",
                "进程已退出（退出码 7）",
            ),
            (Phase::Exited(None), "Process exited", "进程已退出"),
            (Phase::Closed, "Closed", "已关闭"),
        ] {
            let s = snapshot(phase, None);
            assert_eq!(status_text(&s, true), en);
            assert_eq!(status_text(&s, false), zh);
        }
    }
    #[test]
    fn status_keeps_original_errors_and_single_issue_across_lifecycle() {
        let original = "SSH peer disconnected: 主机拒绝连接";
        assert_eq!(
            status_text(&snapshot(Phase::Failed(original.into()), None), true),
            original
        );
        let text = status_text(
            &snapshot(Phase::Failed(original.into()), Some("cleanup incomplete")),
            true,
        );
        assert_eq!(text, format!("{original} · cleanup incomplete"));
        assert_eq!(
            status_text(
                &snapshot(Phase::Failed(text.clone()), Some("cleanup incomplete")),
                true
            ),
            text
        );
        let s = snapshot(Phase::Running, Some(crate::runtime::HISTORY_BUDGET_NOTICE));
        assert_eq!(
            status_text(&s, true),
            "Terminal history was trimmed to fit the memory budget"
        );
        assert_eq!(
            status_text(&s, false),
            crate::runtime::HISTORY_BUDGET_NOTICE
        );
        assert_eq!(
            s.issue.as_deref(),
            Some(crate::runtime::HISTORY_BUDGET_NOTICE)
        );
        let exited = status_text(
            &snapshot(Phase::Exited(Some(7)), Some("cleanup incomplete")),
            true,
        );
        assert_eq!(exited, "Process exited (code 7) · cleanup incomplete");
    }
    #[test]
    fn typed_shells_and_quick_targets_do_not_depend_on_names() {
        for (shell, expected) in [
            (LocalShell::Cmd, TerminalKind::Cmd),
            (LocalShell::Powershell, TerminalKind::Powershell),
            (LocalShell::GitBash, TerminalKind::GitBash),
        ] {
            assert_eq!(catalogue_kind(Some(&Target::Quick(shell, true))), expected);
            let mut local = match crate::local(shell, false) {
                crate::Open::Quick(s) => s,
                _ => unreachable!(),
            };
            local.name = "SSH / wrong user label".into();
            assert_eq!(catalogue_kind(Some(&Target::Local(local))), expected);
        }
        assert_eq!(
            catalogue_kind(Some(&Target::Ssh("CMD".into()))),
            TerminalKind::Ssh
        );
    }
    #[test]
    fn every_runtime_phase_has_a_distinct_safe_presentation() {
        for (phase, expected) in [
            (Phase::Restored, TabStatus::Idle),
            (Phase::Opening, TabStatus::Opening),
            (Phase::Running, TabStatus::Running),
            (Phase::Exited(Some(7)), TabStatus::Exited),
            (Phase::Closed, TabStatus::Exited),
            (Phase::Failed("private detail".into()), TabStatus::Failed),
        ] {
            assert_eq!(status(&phase), expected);
        }
    }
    #[test]
    fn accessible_identity_keeps_permission_and_state_in_both_languages() {
        assert_eq!(
            description(TerminalKind::Cmd, true, TabStatus::Idle, false),
            "CMD · 管理员权限 · 未启动"
        );
        assert_eq!(
            description(TerminalKind::Cmd, true, TabStatus::Running, true),
            "CMD · Administrator · Running"
        );
        assert_eq!(
            description(TerminalKind::Ssh, true, TabStatus::Failed, true),
            "SSH · Failed"
        );
    }
}
