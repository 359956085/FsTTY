//! Process entries shared without creating a GUI.
use crate::{app_paths, logging, mcp, services};

/// Classify arguments after argv[0], before any GUI or profile initialization.
/// The installer and local host own the first argument. Older agent launchers
/// may put additional arguments before the STDIO switch.
#[derive(Debug, PartialEq, Eq)]
pub enum ProcessEntry<'a> {
    Desktop,
    #[cfg(windows)]
    InstallerProbe,
    LocalTerminalHost(&'a [String]),
    McpStdio,
}

impl<'a> ProcessEntry<'a> {
    pub fn from_args(args: &'a [String]) -> Self {
        match args.split_first() {
            #[cfg(windows)]
            Some((flag, _)) if flag == "--check-webview-runtime" => Self::InstallerProbe,
            Some((flag, tail)) if flag == "--local-terminal-host" => Self::LocalTerminalHost(tail),
            _ if args.iter().any(|a| a == "--mcp-stdio") => Self::McpStdio,
            _ => Self::Desktop,
        }
    }
}

pub fn run_local_terminal_host(arguments: &[String]) -> Result<(), String> {
    let result = services::local_terminal_service::run_host(arguments);
    #[cfg(windows)]
    if let Err(message) = &result {
        // Record failures before the authenticated pipe is ready as well. Do
        // not initialize GUI services or run profile migrations in the host.
        logging::record_local_terminal_host_failure(message);
    }
    result
}

#[cfg(all(windows, feature = "tauri-ui"))]
pub(crate) fn show_gui_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            fstty_broker::windows::wide(message).as_ptr(),
            fstty_broker::windows::wide("FsTTY").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn run_mcp_stdio() -> Result<(), String> {
    #[cfg(windows)]
    if let Some(record) = fstty_broker::installation::read()? {
        use sha2::{Digest, Sha256};
        let executable = std::env::current_exe().map_err(|_| "无法读取当前 MCP 版本")?;
        let bytes = std::fs::read(executable).map_err(|_| "无法读取 MCP 程序")?;
        if format!("{:x}", Sha256::digest(bytes)) != record.sha256 {
            return Err("MCP 运行副本已过期，请启动当前 FsTTY 并重启 Agent".into());
        }
    }
    let directory = app_paths::stdio_data_directory()?;
    let settings =
        services::SettingsService::load_for_stdio(&directory).map_err(|error| error.to_string())?;
    serve_stdio(directory, settings)
}

pub(crate) fn serve_stdio(
    directory: std::path::PathBuf,
    settings: services::SettingsService,
) -> Result<(), String> {
    let logs = directory.join("logs");
    logging::prepare_log_directory(&directory, &logs)?;
    logging::init_stdio(logs)?;
    log::info!("FsTTY MCP stdio 服务启动");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(mcp::run_stdio(directory, settings))
}

#[cfg(test)]
mod tests {
    use super::ProcessEntry;

    #[test]
    fn entry_keeps_desktop_and_stdio_separate() {
        for args in [
            vec![],
            vec!["--login".into()],
            vec!["--mcp-stdio-extra".into()],
        ] {
            assert_eq!(ProcessEntry::from_args(&args), ProcessEntry::Desktop);
        }
        let args = ["--client-option".into(), "--mcp-stdio".into()];
        assert_eq!(ProcessEntry::from_args(&args), ProcessEntry::McpStdio);
        assert_eq!(ProcessEntry::from_args(&args[1..]), ProcessEntry::McpStdio);
    }

    #[test]
    fn host_owns_its_entire_tail_even_if_it_contains_another_switch() {
        let args = [
            "--local-terminal-host".into(),
            "a b".into(),
            "--mcp-stdio".into(),
        ];
        assert_eq!(
            ProcessEntry::from_args(&args),
            ProcessEntry::LocalTerminalHost(&args[1..])
        );
        assert_eq!(
            ProcessEntry::from_args(&args[..1]),
            ProcessEntry::LocalTerminalHost(&[])
        );
    }

    #[cfg(windows)]
    #[test]
    fn installer_probe_is_only_recognized_in_first_position() {
        let args = ["--check-webview-runtime".into(), "--mcp-stdio".into()];
        assert_eq!(ProcessEntry::from_args(&args), ProcessEntry::InstallerProbe);
        let args = ["other".into(), "--check-webview-runtime".into()];
        assert_eq!(ProcessEntry::from_args(&args), ProcessEntry::Desktop);
    }
}
