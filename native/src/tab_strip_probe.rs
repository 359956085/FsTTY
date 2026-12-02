//! Real tab geometry and live CMD, with dormant references for overflow. No OS input injection.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalHandle, TerminalInput, Workspace},
    LocalShell, NativeWindow, WindowChecks,
};
use fstty_core::{font_input::Modifiers, shortcuts::Controller};
use slint::{ComponentHandle, Model};
use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
#[derive(Default)]
struct State {
    step: u8,
    delay: u8,
    done: bool,
    error: Option<String>,
    view: Option<(usize, Option<String>)>,
    records: Vec<String>,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    ids: Rc<Vec<String>>,
    live: TerminalHandle,
    executor: tokio::runtime::Handle,
    completion: Arc<Mutex<Option<Result<(), String>>>>,
    data: PathBuf,
}
fn check(value: bool, message: &str) -> io::Result<()> {
    if value {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}
fn visible(ui: &NativeWindow, index: usize) -> io::Result<()> {
    let left = index as f32 * ui.get_tab_stride() + ui.get_tab_offset();
    let right = left + ui.get_tab_item_width();
    check(
        ui.get_tab_view_width() > 0. && left >= -1. && right <= ui.get_tab_view_width() + 1.,
        &format!(
            "tab {index} outside viewport: left={left}, right={right}, width={}, offset={}",
            ui.get_tab_view_width(),
            ui.get_tab_offset()
        ),
    )
}
impl Probe {
    pub fn tick(&self, ui: &NativeWindow, workspace: &Workspace, keyboard: &crate::KeyHandler) {
        let mut s = self.state.borrow_mut();
        if s.done {
            return;
        }
        if s.delay > 0 {
            s.delay -= 1;
            return;
        }
        if let Err(error) = self.advance(ui, workspace, keyboard, &mut s) {
            crate::workspace_probe::capture(ui, "tabs-failure");
            let _ = std::fs::write(
                self.data.join("tab-strip-failure.txt"),
                format!(
                    "step={} view={} content={} offset={} item={} active={}\n{}\n",
                    s.step,
                    ui.get_tab_view_width(),
                    ui.get_tab_content_width(),
                    ui.get_tab_offset(),
                    ui.get_tab_item_width(),
                    ui.get_active_tab(),
                    s.records.join("\n")
                ),
            );
            s.error = Some(error.to_string());
            s.done = true;
            let _ = slint::quit_event_loop();
        }
    }
    fn advance(
        &self,
        ui: &NativeWindow,
        workspace: &Workspace,
        keyboard: &crate::KeyHandler,
        s: &mut State,
    ) -> io::Result<()> {
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let width = ui.window().size().width as f32 / ui.window().scale_factor();
        if s.step > 0 {
            check(
                ui.get_new_tab_right() <= width + 1.,
                "new tab button outside window",
            )?;
            check(
                ui.get_tab_offset() <= 1.
                    && ui.get_tab_offset()
                        >= ui.get_tab_view_width() - ui.get_tab_content_width() - 1.,
                "tab offset outside bounds",
            )?;
        }
        s.records.push(format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            s.step,
            width,
            ui.get_new_tab_right(),
            ui.get_tab_view_width(),
            ui.get_tab_item_width(),
            ui.get_tab_content_width(),
            ui.get_tab_offset(),
            ui.get_active_tab(),
            ui.get_panes().row_count()
        ));
        match s.step {
            0 => {
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                ui.invoke_resize_sidebar(420);
                s.delay = 12;
            }
            1 => {
                check(
                    ui.get_panes().row_count() == 20 && ui.get_active_tab() == 19,
                    "overflow fixture lost tab order",
                )?;
                visible(ui, 19)?;
                for (index, terminal) in workspace.terminals().iter().enumerate() {
                    let pane = ui
                        .get_panes()
                        .row_data(index)
                        .ok_or_else(|| io::Error::other("missing identity row"))?;
                    let expected = if index == 0 || index % 4 == 0 {
                        crate::TerminalKind::Cmd
                    } else if index % 4 == 1 {
                        crate::TerminalKind::Powershell
                    } else if index % 4 == 2 {
                        crate::TerminalKind::GitBash
                    } else {
                        crate::TerminalKind::Ssh
                    };
                    check(pane.kind == expected, "typed terminal identity was lost")?;
                    check(
                        pane.administrator == (index > 0 && index % 4 != 3 && index % 3 == 0),
                        "launch permission snapshot was lost",
                    )?;
                    check(
                        pane.status
                            == if index == 0 {
                                crate::TabStatus::Running
                            } else {
                                crate::TabStatus::Idle
                            },
                        "incorrect running/dormant status",
                    )?;
                    check(!pane.status_label.is_empty(), "missing accessible status")?;
                    if index > 0 {
                        check(
                            terminal.screen().is_none(),
                            "metadata refresh allocated a dormant screen",
                        )?;
                    }
                }
                check(
                    ui.get_tab_content_width() > ui.get_tab_view_width(),
                    "fixture did not overflow",
                )?;
                crate::workspace_probe::capture(ui, "tabs-last");
                ui.invoke_select_tab(self.ids[0].clone().into());
                s.delay = 5;
            }
            2 => {
                visible(ui, 0)?;
                check(ui.get_tab_offset().abs() < 1., "first tab was not revealed")?;
                {
                    let screen = self.live.screen().unwrap();
                    let mut t = screen.lock().unwrap();
                    t.scroll(5);
                    check(t.offset() > 0, "fixture needs terminal history")?;
                    let row = (0..t.size().rows())
                        .find(|&y| {
                            t.row(y as usize)
                                .iter()
                                .take(6)
                                .any(|c| !c.text.trim().is_empty())
                        })
                        .ok_or_else(|| io::Error::other("fixture has no visible text"))?;
                    t.select((0, row), (5, row));
                    s.view = Some((t.offset(), t.selection()));
                }
                ui.invoke_scroll_tabs(-100000.);
                s.delay = 4;
            }
            3 => {
                check(
                    ui.get_active_tab() == 0 && ui.get_tab_offset() < -1.,
                    "manual header scrolling selected a tab or snapped back",
                )?;
                {
                    let screen = self.live.screen().unwrap();
                    let t = screen.lock().unwrap();
                    check(
                        Some((t.offset(), t.selection())) == s.view,
                        "header scrolling changed terminal viewport/selection",
                    )?;
                }
                crate::workspace_probe::capture(ui, "tabs-manual-browse");
                ui.invoke_scroll_tabs(100000.);
                check(
                    ui.get_tab_offset().abs() < 1.,
                    "header scroll did not clamp to start",
                )?;
                check(
                    keyboard(
                        ui,
                        "Tab",
                        Modifiers {
                            shift: true,
                            ..ctrl
                        },
                        false,
                        false,
                    ),
                    "previous-tab shortcut not consumed",
                )?;
                s.delay = 5;
            }
            4 => {
                check(ui.get_active_tab() == 19, "previous-tab wrap failed")?;
                visible(ui, 19)?;
                check(
                    keyboard(ui, "Tab", ctrl, false, false),
                    "next-tab shortcut not consumed",
                )?;
                s.delay = 5;
            }
            5 => {
                check(ui.get_active_tab() == 0, "next-tab wrap failed")?;
                visible(ui, 0)?;
                ui.invoke_focus_tab(self.ids[19].clone().into());
                s.delay = 5;
            }
            6 => {
                check(
                    ui.get_active_tab() == 0 && ui.get_tab_focus_key().as_str() == self.ids[19],
                    "focus-only tab navigation changed active terminal",
                )?;
                visible(ui, 19)?;
                crate::workspace_probe::capture(ui, "tabs-focus-last");
                ui.invoke_tab_navigate(self.ids[19].clone().into(), -2);
                s.delay = 5;
            }
            7 => {
                check(ui.get_active_tab() == 0, "Home tab navigation failed")?;
                visible(ui, 0)?;
                ui.invoke_close_tab(self.ids[5].clone().into());
                s.delay = 5;
            }
            8 => {
                if ui.get_panes().row_count() != 19 {
                    return Ok(());
                }
                check(
                    ui.get_active_tab() == 0,
                    "background close changed active tab",
                )?;
                visible(ui, 0)?;
                ui.invoke_select_tab(self.ids[19].clone().into());
                s.delay = 5;
            }
            9 => {
                check(
                    ui.get_active_tab() == 18,
                    "selected tab was not found after background removal",
                )?;
                visible(ui, 18)?;
                ui.invoke_close_tab(self.ids[19].clone().into());
                s.delay = 5;
            }
            10 => {
                if ui.get_panes().row_count() != 18 {
                    return Ok(());
                }
                check(
                    ui.get_active_tab() == 17,
                    "active close did not select adjacent tab",
                )?;
                visible(ui, 17)?;
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                ui.set_left_collapsed(true);
                ui.invoke_font_change(1);
                ui.invoke_theme_change(7);
                s.delay = 25;
            }
            11 => {
                if ui.get_appearance_kind() != 7 || ui.get_settings_font() != 1 {
                    return Ok(());
                }
                visible(ui, 17)?;
                crate::workspace_probe::capture(ui, "tabs-wide-glass");
                ui.invoke_select_tab(self.ids[0].clone().into());
                s.delay = 6;
            }
            12 => {
                visible(ui, 0)?;
                let terminal = self.live.clone();
                let reply = self.completion.clone();
                self.executor.spawn(async move {
                    let result = async {
                        terminal
                            .input(TerminalInput::Write(b"echo FSTTY_TABS_RETAINED\r".to_vec()))
                            .await?;
                        crate::wait_text(&terminal, "FSTTY_TABS_RETAINED").await
                    }
                    .await;
                    *reply.lock().unwrap() = Some(result.map_err(|e: io::Error| e.to_string()));
                });
                s.delay = 3;
            }
            13 => {
                let Some(result) = self.completion.lock().unwrap().take() else {
                    return Ok(());
                };
                result.map_err(io::Error::other)?;
                check(
                    workspace
                        .terminals()
                        .iter()
                        .filter(|t| t.id() != self.live.id())
                        .all(|t| {
                            t.snapshot().phase == Phase::Restored
                                && t.screen().is_none()
                                && t.generation().is_none()
                        }),
                    "dormant tab unexpectedly opened a connection",
                )?;
                crate::workspace_probe::capture(ui, "tabs-retained");
                std::fs::write(self.data.join("tab-strip-metrics.tsv"),format!("step\twindow\tnew_tab_right\tviewport\titem_width\tcontent\toffset\tactive\tcount\n{}\n",s.records.join("\n")))?;
                ui.invoke_select_tab(self.ids[17].clone().into());
                let terminal = self.live.clone();
                let reply = self.completion.clone();
                self.executor.spawn(async move {
                    let result = terminal
                        .input(TerminalInput::Write(b"exit\r".to_vec()))
                        .await
                        .map_err(|e| e.to_string());
                    *reply.lock().unwrap() = Some(result);
                });
                s.delay = 8;
            }
            14 => {
                if !matches!(self.live.snapshot().phase, Phase::Exited(_)) {
                    return Ok(());
                }
                let pane = ui
                    .get_panes()
                    .row_data(0)
                    .ok_or_else(|| io::Error::other("missing stopped row"))?;
                if pane.status != crate::TabStatus::Exited {
                    return Ok(());
                }
                check(
                    ui.get_active_tab() != 0,
                    "background exit changed the active tab",
                )?;
                check(
                    !pane.administrator && pane.kind == crate::TerminalKind::Cmd,
                    "exit changed identity",
                )?;
                check(
                    pane.status_label
                        .as_str()
                        .contains(if ui.get_settings_english() {
                            "Stopped"
                        } else {
                            "已停止"
                        }),
                    "stopped label not refreshed",
                )?;
                crate::workspace_probe::capture(ui, "tabs-background-exited");
                std::fs::write(self.data.join("identity-result.txt"),"typed list/tab metadata; normal CMD running/background exit; dormant SSH, three shells and administrator launch snapshots; no elevation performed\n")?;
                ui.invoke_select_tab(self.ids[0].clone().into());
                s.delay = 4;
            }
            15 => {
                check(
                    ui.get_status().as_str()
                        == if ui.get_settings_english() {
                            "Process exited (code 0)"
                        } else {
                            "进程已退出（退出码 0）"
                        },
                    &format!("incorrect localized exit status: {}", ui.get_status()),
                )?;
                crate::workspace_probe::capture(ui, "tabs-exit-status");
                let ids = ui.get_panes().iter().map(|p| p.key).collect::<Vec<_>>();
                for id in ids {
                    ui.invoke_close_tab(id);
                }
                s.delay = 5;
            }
            _ => {
                if ui.get_panes().row_count() != 0 {
                    return Ok(());
                }
                check(
                    ui.get_status().is_empty(),
                    &format!("empty workspace retained status: {}", ui.get_status()),
                )?;
                check(
                    ui.get_terminal_directory().is_empty()
                        && ui.get_previous_directory().is_empty(),
                    "empty workspace retained directory",
                )?;
                check(
                    workspace.terminals().is_empty(),
                    "close callbacks left visible terminals",
                )?;
                crate::workspace_probe::capture(ui, "tabs-empty-status");
                s.done = true;
                let _ = slint::quit_event_loop();
            }
        }
        s.step = s.step.saturating_add(1);
        Ok(())
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    check(
        workspace.terminals().is_empty(),
        "fixture requires empty workspace",
    )?;
    let args = std::env::args().collect::<Vec<_>>();
    let data = PathBuf::from(
        args.windows(2)
            .find(|p| p[0] == "--data-dir")
            .ok_or("missing isolated directory")?[1]
            .clone(),
    );
    let live = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(async {
        crate::wait_running(&live).await?;
        live.input(TerminalInput::Write(
            b"for /L %i in (1,1,120) do @echo FSTTY_TABS_ROW_%i\recho FSTTY_TABS_READY\r".to_vec(),
        ))
        .await?;
        crate::wait_text(&live, "FSTTY_TABS_READY").await
    })?;
    let screen = live.screen().unwrap();
    let generation = live.generation();
    for index in 1..20 {
        workspace.restore(
            uuid::Uuid::new_v4(),
            match index % 4 {
                0 => local(LocalShell::Cmd, index % 3 == 0),
                1 => local(LocalShell::Powershell, index % 3 == 0),
                2 => local(LocalShell::GitBash, index % 3 == 0),
                _ => crate::Open::Ssh(format!("never-open-{index}")),
            },
            format!("Dormant {index:02} / 长名称终端标签"),
            None,
        )?;
    }
    let state = Rc::new(RefCell::new(State {
        delay: 12,
        ..Default::default()
    }));
    let probe = Probe {
        state: state.clone(),
        ids: Rc::new(
            workspace
                .terminals()
                .iter()
                .map(|t| t.id().to_string())
                .collect(),
        ),
        live: live.clone(),
        executor: executor.handle().clone(),
        completion: Default::default(),
        data,
    };
    crate::show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            tab_strip: Some(probe),
            duration: Some(Duration::from_secs(45)),
            ..Default::default()
        },
    )?;
    let state = state.borrow();
    if let Some(error) = &state.error {
        return Err(error.clone().into());
    }
    check(state.done, "tab-strip fixture did not finish")?;
    check(
        Arc::ptr_eq(&screen, &live.screen().unwrap()) && generation == live.generation(),
        "tab-strip operations replaced the live session",
    )?;
    println!("tab strip: 20 tabs / one actual CMD, supported narrow/wide sizes, manual scroll isolation, active/focus reveal, shortcuts, close/reflow, glass/font and original session retained; physical wheel and DPI remain pending");
    Ok(())
}
