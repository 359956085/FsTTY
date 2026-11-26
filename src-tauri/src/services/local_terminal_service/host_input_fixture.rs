//! Explicit, ignored Windows diagnostic. Raw I/O tracing is compiled out of product binaries.
use super::*;
use crate::models::LocalShell;
use std::{
    fmt::Write as _,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::Instant,
};
struct Trace {
    file: File,
    start: Instant,
    bytes: usize,
    sequence: u64,
}
pub(super) fn trace(kind: &str, data: &[u8]) {
    static TRACE: OnceLock<Option<Mutex<Trace>>> = OnceLock::new();
    let Some(trace) = TRACE.get_or_init(|| {
        let path = std::env::var_os("FSTTY_TEST_HOST_IO_TRACE")?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .ok()?;
        Some(Mutex::new(Trace {
            file,
            start: Instant::now(),
            bytes: 0,
            sequence: 0,
        }))
    }) else {
        return;
    };
    let mut trace = trace.lock().unwrap();
    if trace.bytes >= 8 << 20 {
        return;
    }
    trace.sequence += 1;
    let mut row = format!(
        "{}\t{}\t{kind}\t{}\t",
        trace.sequence,
        trace.start.elapsed().as_micros(),
        data.len()
    );
    for b in data.iter().take(16384) {
        write!(&mut row, "{b:02x}").unwrap();
    }
    row.push('\n');
    if trace.bytes + row.len() > 8 << 20 {
        return;
    }
    trace.bytes += row.len();
    let _ = trace.file.write_all(row.as_bytes());
}
pub(super) fn conpty_flags() -> u32 {
    let flags = std::env::var("FSTTY_TEST_HOST_FLAGS")
        .ok()
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|f| *f <= 7)
        .unwrap_or(0);
    trace("create-flags", flags.to_string().as_bytes());
    trace(
        "host-term",
        std::env::var("TERM")
            .unwrap_or_else(|_| "<unset>".into())
            .as_bytes(),
    );
    flags
}
pub(super) fn bash_arguments() -> &'static str {
    if std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("bare-noediting") {
        "--noprofile --norc --noediting -i"
    } else {
        "--noprofile --norc -i"
    }
}
pub(super) fn program(
    shell: LocalShell,
    mut program: discovery::ShellProgram,
) -> discovery::ShellProgram {
    let variant = match std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() {
        Some("bare-runtime-old") => "old",
        Some("bare-runtime-new") => "new",
        Some("bare-readline-new") => "readline-new",
        _ => return program,
    };
    assert_eq!(shell, LocalShell::GitBash);
    let root = std::path::PathBuf::from(
        std::env::var_os("FSTTY_INPUT_RUNTIME_ROOT").expect("explicit runtime root"),
    );
    assert!(root.is_absolute());
    program.path = root.join(variant).join("usr/bin/bash.exe");
    assert!(program.path.is_file());
    trace("bash-path", program.path.to_string_lossy().as_bytes());
    program
}
struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[tokio::test]
#[ignore = "Requires explicit FSTTY_INPUT_FIXTURE_ROOT, Windows ConPTY and Git Bash; generated commands only"]
async fn resize_and_idle_keep_the_first_input_byte() {
    let root = std::path::PathBuf::from(
        std::env::var_os("FSTTY_INPUT_FIXTURE_ROOT").expect("explicit fixture root required"),
    );
    assert!(root.is_absolute() && root.is_dir());
    let root = root.join(format!("host-input-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let count = std::env::var("FSTTY_INPUT_FIXTURE_COUNT")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(24)
        .clamp(1, 64);
    let cases = std::env::var("FSTTY_INPUT_FIXTURE_CASES")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(8)
        .clamp(1, 32);
    let mut failures = Vec::new();
    let isolation =
        std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("capture-controls");
    let bare = std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("bare-startup")
        || [
            "bare-flags",
            "bare-xterm",
            "bare-cygwin",
            "bare-xterm-flags",
            "bare-noediting",
            "bare-noresize",
            "bare-runtime-old",
            "bare-runtime-new",
            "bare-readline-new",
        ]
        .contains(
            &std::env::var("FSTTY_INPUT_FIXTURE_MODE")
                .unwrap_or_default()
                .as_str(),
        );
    let startup_resize =
        bare || std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("startup-resize");
    let static_modes: Vec<(&str, bool, Option<&str>)> = if isolation {
        vec![
            ("capture-original",true,None),
            ("capture-disabled",true,Some("__fstty_global_capture() { return 0; }")),
            ("capture-parent-bind",true,Some("__fstty_global_capture() { builtin bind -q kill-whole-line >/dev/null; return 0; }")),
            ("capture-notifications-only",true,Some("__fstty_global_capture() { __fstty_global_phase input:clear; __fstty_global_phase clear-control; return 0; }")),
        ]
    } else {
        vec![("no-command-hooks", false, None), ("hooks", true, None)]
    };
    let xterm_flags =
        std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("bare-xterm-flags");
    let flag_matrix = xterm_flags
        || std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref() == Some("bare-flags");
    let modes: Vec<(String, bool, Option<&str>)> = if flag_matrix {
        (0..if xterm_flags { 8 } else { 4 })
            .flat_map(|i| {
                if xterm_flags {
                    vec![1, 7]
                } else {
                    vec![0, 1, 2, 4, 6, 7]
                }
                .into_iter()
                .map(move |f| (format!("flag-{f}-{i}"), false, None))
            })
            .collect()
    } else if bare {
        (0..cases)
            .map(|i| (format!("bare-{i}"), false, None))
            .collect()
    } else if startup_resize {
        (0..8)
            .flat_map(|i| {
                [
                    (format!("startup-plain-{i}"), false, None),
                    (format!("startup-hooks-{i}"), true, None),
                ]
            })
            .collect()
    } else {
        static_modes
            .into_iter()
            .map(|(m, h, s)| (m.into(), h, s))
            .collect()
    };
    for (mode, hooks, setup) in modes {
        let dir = root.join(&mode);
        std::fs::create_dir(&dir).unwrap();
        let nonce = uuid::Uuid::new_v4().to_string();
        let token = uuid::Uuid::new_v4().to_string();
        let mut pipe = windows::listener(&nonce).unwrap();
        let mut child_command = Command::new(std::env::current_exe().unwrap());
        match std::env::var("FSTTY_INPUT_FIXTURE_MODE")
            .unwrap_or_default()
            .as_str()
        {
            "bare-xterm" | "bare-xterm-flags" | "bare-noediting" | "bare-noresize"
            | "bare-runtime-old" | "bare-runtime-new" | "bare-readline-new" => {
                child_command.env("TERM", "xterm-256color");
            }
            "bare-cygwin" => {
                child_command.env("TERM", "cygwin");
            }
            _ => {}
        }
        let requested_flags = if flag_matrix {
            mode.split('-').nth(1).unwrap().parse::<u32>().unwrap()
        } else {
            0
        };
        child_command.env("FSTTY_TEST_HOST_FLAGS", requested_flags.to_string());
        if bare {
            child_command.env("FSTTY_TEST_HOST_BARE_BASH", "1");
        } else {
            child_command.env_remove("FSTTY_TEST_HOST_BARE_BASH");
        }
        let mut child=Child(child_command
            .args(["--exact","services::local_terminal_service::host::tests::conpty_authenticated_host_and_parent_crash_cleanup","--ignored","--nocapture"])
            .env("FSTTY_TEST_LOCAL_ROLE","host")
            .env("HISTFILE","/dev/null").env("INPUTRC","/dev/null").env("FSTTY_TEST_PARENT_ID",std::process::id().to_string())
            .env("FSTTY_TEST_PIPE_NONCE",&nonce).env("FSTTY_TEST_HOST_IO_TRACE",dir.join("host-io.tsv"))
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn().unwrap());
        let result = async {
            pipe.connect().await?;
            let process = std::mem::ManuallyDrop::new(Handle(child.0.as_raw_handle()));
            windows::verify_client(&pipe, &process).map_err(std::io::Error::other)?;
            assert!(matches!(
                protocol::receive::<Response>(&mut pipe).await?,
                Response::Hello { .. }
            ));
            protocol::send(
                &mut pipe,
                &Request::Start(Startup {
                    session_id: Some(uuid::Uuid::new_v4().to_string()),
                    history_token: None,
                    command_token: hooks.then_some(token),
                    shell: LocalShell::GitBash,
                    directory: dir.display().to_string(),
                    columns: 100,
                    rows: 30,
                    elevated: fstty_broker::windows::current_identity().unwrap().elevated,
                    highlight_token: None,
                }),
            )
            .await?;
            assert!(matches!(
                protocol::receive::<Response>(&mut pipe).await?,
                Response::Ready { .. }
            ));
            if startup_resize
                && std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref()
                    != Some("bare-noresize")
            {
                protocol::send(
                    &mut pipe,
                    &Request::Resize {
                        columns: 188,
                        rows: 46,
                    },
                )
                .await?;
            }
            let (mut reader, mut writer) = tokio::io::split(&mut pipe);
            let (tx, mut rx) = tokio::sync::mpsc::channel(16);
            let read = async {
                while let Ok(response) = protocol::receive::<Response>(&mut reader).await {
                    if tx.send(response).await.is_err() {
                        break;
                    }
                }
            };
            let exercise = async {
                // Own the controlled startup schedule, not a product readiness rule.
                let started = Instant::now();
                let mut output = Vec::new();
                let mut cursor_replied = false;
                while started.elapsed() < Duration::from_secs(10) {
                    if let Ok(Some(Response::Data { data })) =
                        tokio::time::timeout(Duration::from_millis(50), rx.recv()).await
                    {
                        output.extend(data);
                        if !cursor_replied && output.windows(4).any(|w| w == b"\x1b[6n") {
                            protocol::send(
                                &mut writer,
                                &Request::Input {
                                    data: b"\x1b[1;1R".to_vec(),
                                },
                            )
                            .await?;
                            cursor_replied = true;
                        }
                    }
                }
                if let Some(setup) = setup {
                    protocol::send(
                        &mut writer,
                        &Request::Input {
                            data: format!("{setup}; printf 'FSTTY_SETUP_%s\\n' READY\r")
                                .into_bytes(),
                        },
                    )
                    .await?;
                    tokio::time::timeout(Duration::from_secs(8), async {
                        let mut ready = Vec::new();
                        loop {
                            if let Some(Response::Data { data }) = rx.recv().await {
                                output.extend(&data);
                                ready.extend(data);
                                if String::from_utf8_lossy(&ready).contains("FSTTY_SETUP_READY\r\n")
                                {
                                    break;
                                }
                            }
                        }
                    })
                    .await
                    .map_err(std::io::Error::other)?;
                }
                let mut report =
                    String::from("index\tinput\taccepted_by_hook\tmissing_first_byte\n");
                for i in 0..count {
                    let columns = match i % 4 {
                        0 => 64,
                        1 => 100,
                        2 => 80,
                        _ => 128,
                    };
                    if std::env::var("FSTTY_INPUT_FIXTURE_MODE").ok().as_deref()
                        != Some("bare-noresize")
                    {
                        protocol::send(&mut writer, &Request::Resize { columns, rows: 31 }).await?;
                    }
                    let idle = Instant::now();
                    while idle.elapsed() < Duration::from_millis(1100) {
                        if let Ok(Some(Response::Data { data })) =
                            tokio::time::timeout(Duration::from_millis(20), rx.recv()).await
                        {
                            output.extend(data);
                        }
                    }
                    let marker = format!("FSTTY_DIRECT_{i:03}");
                    let command = format!("echo {marker}");
                    protocol::send(
                        &mut writer,
                        &Request::Input {
                            data: format!("{command}\r").into_bytes(),
                        },
                    )
                    .await?;
                    let mut recent = Vec::new();
                    let mut accepted = String::new();
                    let deadline = Instant::now();
                    while deadline.elapsed() < Duration::from_secs(4) {
                        if let Ok(Some(response)) =
                            tokio::time::timeout(Duration::from_millis(50), rx.recv()).await
                        {
                            match response {
                                Response::Data { data } => {
                                    output.extend(&data);
                                    recent.extend(data);
                                }
                                Response::Command { command, .. } => accepted = command,
                                Response::Exit { .. } | Response::Error { .. } => {
                                    return Err(std::io::Error::other("Host exited"))
                                }
                                _ => {}
                            }
                        }
                        let text = String::from_utf8_lossy(&recent);
                        if (hooks && !accepted.is_empty())
                            || (!hooks && text.contains(&format!("\r\n{marker}\r\n")))
                        {
                            break;
                        }
                    }
                    let missing = if hooks {
                        accepted != command
                    } else {
                        !String::from_utf8_lossy(&recent).contains(&format!("\r\n{marker}\r\n"))
                    };
                    if missing {
                        failures.push(format!(
                            "mode={mode} index={i} command={command} accepted={accepted}"
                        ));
                    }
                    report.push_str(&format!("{i}\t{command}\t{accepted}\t{missing}\n"));
                }
                protocol::send(&mut writer, &Request::Stop {}).await?;
                std::fs::write(dir.join("client-output.bin"), output)?;
                std::fs::write(dir.join("commands.tsv"), report)?;
                Ok::<_, std::io::Error>(())
            };
            tokio::pin!(exercise);
            tokio::pin!(read);
            tokio::select! {r=&mut exercise=>r,_=&mut read=>Err(std::io::Error::other("Host read ended before test"))}
        };
        let result = tokio::time::timeout(Duration::from_secs(150), result).await;
        drop(pipe);
        let _ = child.0.kill();
        let _ = child.0.wait();
        assert!(dir.join("host-io.tsv").is_file());
        result.expect("fixture timed out").expect("fixture failed");
    }
    std::fs::write(root.join("failures.txt"), failures.join("\n")).unwrap();
    eprintln!(
        "direct Host fixture: {}; failures={}",
        root.display(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "first-character failures: {failures:?}"
    );
}
