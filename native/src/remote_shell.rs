//! Host policy maps SDK capabilities; no OSC parsing or copied hook scripts here.
use crate::runtime::RemoteMetadata;
#[cfg(feature = "sdk-next")]
use fstty_core::models::ShellName;
use fstty_core::remote_shell::{Bootstrap, Status};
use slint_term_core::Terminal;
use std::time::Instant;
pub fn home(path: &str) -> Option<String> {
    fstty_core::workspace_state::valid_directory(path, false).then(|| path.into())
}
pub struct Integration {
    gate: Bootstrap,
    #[cfg(feature = "sdk-next")]
    shell: Option<ShellName>,
    #[cfg(feature = "sdk-next")]
    token: String,
}
impl Integration {
    pub fn new(remote: Option<&RemoteMetadata>, local: bool) -> Self {
        let shell = remote.and_then(|r| r.shell_name);
        Self {
            gate: Bootstrap::new(
                remote.is_some() && !local,
                shell.is_some() && cfg!(feature = "sdk-next"),
                Instant::now(),
            ),
            #[cfg(feature = "sdk-next")]
            shell,
            #[cfg(feature = "sdk-next")]
            token: uuid::Uuid::new_v4().simple().to_string(),
        }
    }
    pub fn status(&self) -> Status {
        self.gate.status()
    }
    pub fn pending(&self) -> bool {
        self.gate.pending()
    }
    pub fn user_input(&mut self) {
        self.gate.user_input();
    }
    pub fn write_failed(&mut self) {
        self.gate.write_failed();
    }
    pub fn confirmed(&mut self, terminal: &mut Terminal, queued: bool) -> Option<Vec<u8>> {
        #[cfg(feature = "sdk-next")]
        {
            if queued || terminal.alternate() || terminal.shell_state().native_commands {
                return None;
            }
            let shell = match self.shell? {
                ShellName::Bash => slint_term_core::fstty::Shell::Bash,
                ShellName::Zsh => slint_term_core::fstty::Shell::Zsh,
            };
            if !self.gate.confirm(Instant::now()) {
                return None;
            }
            let hook = terminal.integration().activate(shell, &self.token);
            if hook.is_none() {
                self.gate.write_failed();
            }
            hook
        }
        #[cfg(not(feature = "sdk-next"))]
        {
            let _ = (terminal, queued);
            None
        }
    }
    pub fn poll(&mut self, terminal: &mut Terminal, queued: bool) -> Option<Vec<u8>> {
        #[cfg(feature = "sdk-next")]
        {
            let state = terminal.shell_state();
            if self.gate.poll(
                Instant::now(),
                state.prompt_ready,
                state.native_commands,
                state.managed_ready,
                terminal.alternate(),
                queued,
            ) {
                let shell = match self.shell? {
                    ShellName::Bash => slint_term_core::fstty::Shell::Bash,
                    ShellName::Zsh => slint_term_core::fstty::Shell::Zsh,
                };
                let hook = terminal
                    .integration()
                    .activate_at_prompt(shell, &self.token);
                if hook.is_none() {
                    self.gate.write_failed();
                }
                return hook;
            }
        }
        #[cfg(not(feature = "sdk-next"))]
        {
            let _ = (terminal, queued);
        }
        None
    }
}
pub fn message(status: Status, english: bool) -> &'static str {
    match(status,english){
 (Status::Waiting,false)=>"正在等待 Shell 提示符就绪；普通输入不受影响",
 (Status::Waiting,true)=>"Waiting for Shell prompt readiness; normal input remains available",
 (Status::Installing,false)=>"正在启用 Shell 目录与命令历史集成",
 (Status::Installing,true)=>"Enabling Shell directory and command history integration",
 (Status::AckTimedOut,false)=>"未收到 Shell 集成确认；本次连接不会重复执行脚本",
 (Status::AckTimedOut,true)=>"Shell integration was not acknowledged; the script will not run again in this connection",
 (Status::TimedOut,false)=>"Shell 未确认就绪，未自动启用集成；终端仍可正常使用",
 (Status::TimedOut,true)=>"Shell readiness was not confirmed; integration stays disabled and the terminal remains usable",
 (Status::UserInput,false)=>"已开始输入，跳过 Shell 集成自动注入",
 (Status::UserInput,true)=>"Input has started; automatic Shell integration was skipped",
 (Status::Foreground,false)=>"检测到前台程序，跳过 Shell 集成自动注入",
 (Status::Foreground,true)=>"A foreground screen is active; automatic Shell integration was skipped",
 (Status::Unsupported,false)=>"当前 Shell 或 SDK 不支持自动集成；终端仍可正常使用",
 (Status::Unsupported,true)=>"Automatic integration is unavailable for this Shell or SDK; the terminal remains usable",
 _=>""
}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_home_requires_an_absolute_clean_path() {
        assert_eq!(home("/home/中文"), Some("/home/中文".into()));
        for path in ["", "relative", "/a\n", "/a\0"] {
            assert!(home(path).is_none());
        }
    }
}
