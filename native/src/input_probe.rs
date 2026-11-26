//! Controlled ConPTY comparison. Uses only generated echo commands and external fixture data.
use crate::{
    runtime::{Host, Open, TerminalInput, Workspace},
    shell_probe::ShellHost,
    NativeHost,
};
use slint_term_core::TerminalSize;
use std::{io, path::PathBuf, time::Duration};
pub async fn run(
    store: &NativeHost,
    executor: tokio::runtime::Handle,
) -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let value = |key: &str| args.windows(2).find(|p| p[0] == key).map(|p| p[1].clone());
    let data = PathBuf::from(value("--data-dir").ok_or("missing data directory")?);
    let direct = args.iter().any(|s| s == "--direct-host");
    let resize = !args.iter().any(|s| s == "--fixed-size");
    let fragmented = args.iter().any(|s| s == "--fragment-input");
    let count = value("--input-count")
        .map(|v| v.parse::<usize>())
        .transpose()?
        .unwrap_or(96)
        .clamp(1, 256);
    let host = ShellHost::fixture(store, &data);
    let app = Workspace::new(host.clone(), executor, false);
    let t = app.start(Open::Ssh("input-controlled-bash".into()))?;
    let mut expected = vec![];
    let result = async {
        crate::wait_running(&t).await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            while !t.snapshot().local_history_control {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(io::Error::other)?;
        let id = host.connection_id();
        for i in 0..count {
            let size = if resize {
                match i % 4 {
                    0 => TerminalSize::new(64, 31),
                    1 => TerminalSize::new(100, 25),
                    2 => TerminalSize::new(80, 35),
                    _ => TerminalSize::new(128, 30),
                }
            } else {
                TerminalSize::new(100, 30)
            };
            let marker = format!("FSTTY_INPUT_{i:03}");
            let command = format!("echo {marker}");
            expected.push(command.clone());
            let write_first = resize && (i / 4) % 2 == 1;
            let bytes = format!("{command}\r").into_bytes();
            // Place a resize between the first byte and the remainder in fragmented mode.
            // This is generated input only; it does not claim physical keyboard acceptance.
            let split = if fragmented { 1 } else { bytes.len() };
            let write = |bytes: Vec<u8>| {
                let id = id.clone();
                let host = host.clone();
                let t = t.clone();
                async move {
                    if direct { host.write(&id, bytes).await }
                    else { t.input(TerminalInput::Write(bytes)).await }
                }
            };
            if write_first { write(bytes[..split].to_vec()).await?; }
            if direct {
                t.screen().unwrap().lock().unwrap().resize(size);
                host.resize(&id, size).await?;
            } else { t.input(TerminalInput::Resize(size)).await?; }
            if !write_first { write(bytes[..split].to_vec()).await?; }
            if split < bytes.len() { write(bytes[split..].to_vec()).await?; }
            if let Err(e) = crate::wait_text(&t, &marker).await {
                let rows = t.screen().map(|s| {
                    let s = s.lock().unwrap();
                    (0..s.size().rows() as usize)
                        .map(|y| s.row(y).into_iter().map(|c| c.text).collect::<String>())
                        .collect::<Vec<_>>()
                });
                return Err(io::Error::other(format!(
                    "command {i} direct={direct} resize={resize} fragmented={fragmented}: {e}; rows={rows:?}"
                )));
            }
        }
        Ok::<_, io::Error>(())
    }
    .await;
    let cleanup = app.shutdown().await;
    host.save_trace(&data)?;
    let accepted = host.accepted_inputs().await?;
    std::fs::write(data.join("fixture-accepted.txt"), accepted.join("\n"))?;
    std::fs::write(data.join("fixture-expected.txt"), expected.join("\n"))?;
    cleanup?;
    result?;
    if accepted.len() != expected.len() {
        return Err(format!(
            "expected {} accepted commands, got {}: {accepted:?}",
            expected.len(),
            accepted.len()
        )
        .into());
    }
    for command in &expected {
        if accepted.iter().filter(|c| *c == command).count() != 1 {
            return Err(format!("expected exactly one accepted command: {command}").into());
        }
    }
    println!("input comparison: direct={direct}, resize={resize}, fragmented={fragmented}, {count} exact echo outputs and accepted commands; alternating write/resize ordering when resizing; no UI or OS input injection; SDK used only as existing output parser in direct mode");
    Ok(())
}
