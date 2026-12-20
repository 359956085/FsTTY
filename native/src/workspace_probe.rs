//! Real Slint/Host cross-process workspace fixture. No OS input injection.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalHandle, TerminalInput, Workspace},
    NativeWindow, WindowChecks,
};
use fstty_core::{models::LocalShell, shortcuts::Controller};
use slint::{ComponentHandle, Model};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
struct State {
    step: u8,
    delay: u8,
    old: Option<TerminalHandle>,
    columns: u16,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    load: bool,
    expected: Vec<String>,
    marker: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    executor: tokio::runtime::Handle,
    done: Rc<std::cell::Cell<bool>>,
}
impl Probe {
    pub fn tick(&self, ui: &NativeWindow, choices: &Rc<catalogue::Runtime>, workspace: &Workspace) {
        let mut s = self.state.borrow_mut();
        if s.delay > 0 {
            s.delay -= 1;
            return;
        }
        let terms = workspace.terminals();
        if terms.len() != 4 || ui.get_panes().row_count() != 4 {
            return;
        }
        assert_eq!(
            terms.iter().map(|t| t.id().to_string()).collect::<Vec<_>>(),
            self.expected
        );
        match (self.load, s.step) {
            (false, 0) => {
                if ui.get_active_tab() != 0 {
                    ui.invoke_select_tab(self.expected[0].clone().into());
                    return;
                }
                assert_eq!(
                    terms[0].snapshot().directory.as_deref(),
                    Some("/C:/reported folder")
                );
                assert_eq!(ui.get_terminal_directory().as_str(), "/C:/reported folder");
                if !capture(ui, "reported-directory") {
                    return;
                }
                s.old = Some(terms[0].clone());
                ui.invoke_resize_sidebar(999);
                assert_eq!(ui.get_left_width(), 420);
                ui.invoke_resize_sidebar(-1);
                assert_eq!(ui.get_left_width(), 220);
                ui.invoke_resize_sidebar(320);
                ui.set_left_collapsed(false);
                assert!(!ui.get_files_requested());
                assert_eq!(ui.get_files_width(), 460);
                assert_eq!(ui.get_files_name_width(), 140);
                assert_eq!(ui.get_files_size_width(), 72);
                assert_eq!(ui.get_files_modified_width(), 132);
                assert_eq!(
                    (ui.get_history_width(), ui.get_history_height()),
                    (640, 380)
                );
                ui.set_history_width(531);
                ui.set_history_height(349);
                ui.set_files_name_width(195);
                ui.set_files_size_width(90);
                ui.set_files_modified_width(166);
                // A local-only workspace should preserve the user's SSH panel preference.
                ui.set_files_width(527);
                ui.set_files_requested(true);
                ui.set_active_tab(2);
                s.step = 1;
                s.delay = 8;
            }
            (false, 1) => {
                assert!((ui.get_terminal_origin_x() - 334.).abs() < 3.);
                if !capture(ui, "expanded") {
                    return;
                }
                ui.set_left_collapsed(true);
                s.step = 2;
                s.delay = 8;
            }
            (false, 2) => {
                assert!(ui.get_terminal_origin_x() < 20.);
                let p = choices.layout.saved();
                if p.left_width != 320
                    || !p.left_collapsed
                    || p.right_collapsed
                    || p.right_width != 527
                    || p.history_width != 531
                    || p.history_height != 349
                    || p.file_columns.name != 195
                    || p.file_columns.size != 90
                    || p.file_columns.modified != 166
                    || p.tabs.len() != 4
                    || p.tabs[0].last_directory.as_deref() != Some("/C:/reported folder")
                    || p.active.as_deref() != Some(self.expected[2].as_str())
                {
                    return;
                }
                assert!(terms[0].same_instance(s.old.as_ref().unwrap()));
                assert!(Arc::ptr_eq(
                    &terms[0].screen().unwrap(),
                    &s.old.as_ref().unwrap().screen().unwrap()
                ));
                assert!(terms[1..]
                    .iter()
                    .all(|t| t.snapshot().phase == Phase::Restored && t.screen().is_none()));
                if !capture(ui, "saved") {
                    return;
                }
                self.done.set(true);
                let _ = slint::quit_event_loop();
            }
            (true, 0) => {
                assert!(terms.iter().all(|t| t.snapshot().phase == Phase::Restored
                    && t.screen().is_none()
                    && t.generation().is_none()
                    && !t.accepts_input()));
                assert!(terms.iter().all(|t| t.snapshot().directory.is_none()));
                assert_eq!(
                    terms[0].snapshot().previous_directory.as_deref(),
                    Some("/C:/reported folder")
                );
                assert!(terms[1..]
                    .iter()
                    .all(|t| t.snapshot().previous_directory.as_deref()
                        == Some("C:/previous 中文 folder")));
                assert_eq!(
                    ui.get_previous_directory().as_str(),
                    "C:/previous 中文 folder"
                );
                assert!(ui.get_terminal_directory().is_empty());
                assert!(ui.get_left_collapsed());
                assert_eq!(ui.get_left_width(), 320);
                assert_eq!(ui.get_files_width(), 527);
                assert_eq!(
                    (ui.get_history_width(), ui.get_history_height()),
                    (531, 349)
                );
                assert_eq!(ui.get_files_name_width(), 195);
                assert_eq!(ui.get_files_size_width(), 90);
                assert_eq!(ui.get_files_modified_width(), 166);
                assert!(ui.get_files_requested());
                assert!(!ui.get_files_available() && !ui.get_files_open());
                assert_eq!(ui.get_active_tab(), 2);
                assert!(ui.get_terminal_origin_x() < 20.);
                assert!(terms[3].restore_reference().run_as_admin);
                if !capture(ui, "restored") {
                    return;
                }
                s.old = Some(terms[0].clone());
                ui.set_left_collapsed(false);
                ui.invoke_select_tab(self.expected[0].clone().into());
                // A stale callback from another tab must not launch that host.
                ui.invoke_connect_tab(self.expected[1].clone().into());
                ui.invoke_focus_restored();
                assert!(ui.get_workspace_controls_focused());
                ui.invoke_connect_tab(self.expected[0].clone().into());
                ui.invoke_connect_tab(self.expected[0].clone().into());
                s.step = 1;
                s.delay = 8;
            }
            (true, 1) => {
                if terms[0].snapshot().phase != Phase::Running {
                    return;
                }
                assert!(!terms[0].same_instance(s.old.as_ref().unwrap()));
                assert!(terms[0].snapshot().previous_directory.is_none());
                assert!(ui.get_previous_directory().is_empty());
                assert!(terms[1..]
                    .iter()
                    .all(|t| t.snapshot().phase == Phase::Restored && t.screen().is_none()));
                let terminal = terms[0].clone();
                let marker = self.marker.clone();
                let error = self.error.clone();
                self.executor.spawn(async move {
                    let result = async {
                        terminal
                            .input(TerminalInput::Write(
                                b"echo FSTTY_RESTORED_MANUAL\r".to_vec(),
                            ))
                            .await?;
                        crate::wait_text(&terminal, "FSTTY_RESTORED_MANUAL").await
                    }
                    .await;
                    if let Err(e) = result {
                        *error.lock().unwrap() = Some(e.to_string());
                    }
                    marker.store(true, Ordering::Release);
                });
                s.step = 2;
            }
            (true, 2) => {
                if !self.marker.load(Ordering::Acquire) {
                    return;
                }
                let error = self.error.lock().unwrap().clone();
                assert!(error.is_none(), "{error:?}");
                assert!(terms[1..]
                    .iter()
                    .all(|t| t.snapshot().phase == Phase::Restored));
                assert!((ui.get_terminal_origin_x() - 334.).abs() < 3.);
                assert!(ui.get_terminal_scope_focused());
                s.old = Some(terms[0].clone());
                s.columns = terms[0].screen().unwrap().lock().unwrap().size().cols();
                ui.invoke_resize_sidebar(360);
                s.step = 3;
                s.delay = 8;
            }
            (true, 3) => {
                assert!(terms[0].same_instance(s.old.as_ref().unwrap()));
                assert!(terms[0].screen().unwrap().lock().unwrap().size().cols() < s.columns);
                if !capture(ui, "live-narrow") {
                    return;
                }
                ui.invoke_resize_sidebar(320);
                s.step = 4;
                s.delay = 8;
            }
            (true, 4) => {
                assert!(terms[0].same_instance(s.old.as_ref().unwrap()));
                assert_eq!(
                    terms[0].screen().unwrap().lock().unwrap().size().cols(),
                    s.columns
                );
                if !capture(ui, "started") {
                    return;
                }
                self.done.set(true);
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
    load: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    let data = PathBuf::from(&args[args.iter().position(|s| s == "--data-dir").unwrap() + 1]);
    let expected_file = data.join("fixture-workspace-ids.txt");
    let expected: Vec<String> = if load {
        std::fs::read_to_string(expected_file)?
            .lines()
            .map(str::to_string)
            .collect()
    } else {
        assert!(workspace.terminals().is_empty());
        let first = workspace.start(local(LocalShell::Cmd, false))?;
        executor.block_on(crate::wait_running(&first))?;
        // Fixture emits a directory report through actual CMD -> ConPTY -> SDK, without cd.
        executor.block_on(async {
            first.input(TerminalInput::Write(b"powershell -NoProfile -Command \"[Console]::Write([char]27+']7;file://localhost/C:/reported%20folder'+[char]7)\"\r".to_vec())).await?;
            tokio::time::timeout(Duration::from_secs(15), async {
                while first.snapshot().directory.as_deref() != Some("/C:/reported folder") {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.map_err(std::io::Error::other)
        })?;
        for (shell, admin) in [
            (LocalShell::Powershell, false),
            (LocalShell::GitBash, false),
            (LocalShell::Cmd, true),
        ] {
            workspace.restore(
                uuid::Uuid::new_v4(),
                local(shell, admin),
                "restored".into(),
                Some("C:/previous 中文 folder".into()),
            )?;
        }
        let ids = workspace
            .terminals()
            .iter()
            .map(|t| t.id().to_string())
            .collect::<Vec<_>>();
        std::fs::write(expected_file, ids.join("\n"))?;
        ids
    };
    let probe = Probe {
        state: Rc::new(RefCell::new(State {
            step: 0,
            delay: 12,
            old: None,
            columns: 0,
        })),
        load,
        expected,
        marker: Arc::new(AtomicBool::new(false)),
        error: Default::default(),
        executor: executor.handle().clone(),
        done: Default::default(),
    };
    let done = probe.done.clone();
    crate::show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            workspace_state: Some(probe),
            duration: Some(Duration::from_secs(70)),
            ..Default::default()
        },
    )?;
    assert!(
        done.get(),
        "workspace fixture did not reach its final check"
    );
    println!("workspace {}: actual Slint layout, four stable tab references, no restored SDK sessions/Hosts, admin stays dormant, explicit CMD start only, duplicate start suppressed, both sidebar preferences and active tab persisted across independent processes. Physical input/UAC/SSH remain pending.",if load{"load"}else{"save"});
    Ok(())
}
pub(super) fn capture(ui: &NativeWindow, name: &str) -> bool {
    let Some(dir) = std::env::var_os("FSTTY_NATIVE_CAPTURE_DIR") else {
        return true;
    };
    let image = match ui.window().take_snapshot() {
        Ok(image) => image,
        Err(error) => {
            eprintln!("Snapshot {name} unavailable: {error}");
            return false;
        }
    };
    let (w, h) = (image.width(), image.height());
    let mut out = vec![];
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for p in image.as_bytes().chunks_exact(4) {
        out.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        PathBuf::from(dir).join(format!(
            "workspace-{name}-{}.bmp",
            if ui.get_settings_english() {
                "en"
            } else {
                "zh"
            }
        )),
        out,
    )
    .unwrap();
    true
}
