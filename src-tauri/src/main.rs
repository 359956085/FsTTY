#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    use fstty_lib::ProcessEntry;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match ProcessEntry::from_args(&arguments) {
        ProcessEntry::Desktop => return fstty_lib::run(),
        #[cfg(windows)]
        ProcessEntry::InstallerProbe => fstty_lib::check_webview_runtime().map(|_| ()),
        ProcessEntry::LocalTerminalHost(tail) => {
            if fstty_lib::run_local_terminal_host(tail).is_err() {
                std::process::exit(1);
            }
            return;
        }
        ProcessEntry::McpStdio => fstty_lib::run_mcp_stdio(),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
