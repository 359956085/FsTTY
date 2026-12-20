//! Slint settings and recording are FsTTY application concerns, not SDK behavior.
use crate::{appearance, NativeWindow};
use fstty_backend::native::NativeHost;
use fstty_core::{
    appearance::{Change, SaveFuture},
    font_input::Modifiers,
    models::{
        AppError, FontFamilyPreference as F, Language, ShortcutSettings, TerminalColorScheme as C,
        ThemePreference as T,
    },
    shortcuts::{self, Action, Controller, Recorded, Recorder, ShortcutStore},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc, sync::Arc};
pub const THEMES: [T; 8] = [
    T::System,
    T::Light,
    T::Dark,
    T::Terracotta,
    T::Mint,
    T::Lavender,
    T::IridescentGlass,
    T::IceGlass,
];
pub const FONTS: [F; 9] = [
    F::Default,
    F::JetBrainsMono,
    F::CascadiaMono,
    F::CascadiaCode,
    F::Consolas,
    F::CourierNew,
    F::LucidaConsole,
    F::FiraCode,
    F::SourceCodePro,
];
pub const COLORS: [C; 11] = [
    C::Default,
    C::AyuMirage,
    C::Catppuccin,
    C::Dracula,
    C::Everforest,
    C::Gruvbox,
    C::Kanagawa,
    C::Nord,
    C::OneHalf,
    C::RosePine,
    C::Solarized,
];
struct Store(NativeHost);
impl ShortcutStore for Store {
    fn save(&self, value: ShortcutSettings) -> SaveFuture<'_> {
        Box::pin(self.0.save_shortcuts(value))
    }
}
pub fn start(
    host: NativeHost,
    settings: ShortcutSettings,
    executor: tokio::runtime::Handle,
) -> Controller {
    Controller::new(settings, Arc::new(Store(host)), executor)
}
fn translated(current: ModelRc<SharedString>, values: &[&str]) -> ModelRc<SharedString> {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<SharedString>>() {
        if model.row_count() == values.len() {
            for (i, value) in values.iter().enumerate() {
                if model.row_data(i).as_deref() != Some(*value) {
                    model.set_row_data(i, (*value).into());
                }
            }
            return current;
        }
    }
    strings(values)
}
fn strings(values: &[&str]) -> ModelRc<SharedString> {
    Rc::new(VecModel::from(
        values.iter().map(|s| (*s).into()).collect::<Vec<_>>(),
    ))
    .into()
}
pub fn parse_size(text: &str) -> Result<u8, AppError> {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(value) = text.parse::<u8>() {
            if (8..=32).contains(&value) {
                return Ok(value);
            }
        }
    }
    Err(AppError::Validation("终端字号必须为 8～32 的整数".into()))
}
fn action(index: i32) -> Result<Action, AppError> {
    Action::from_index(index)
}
struct Editor {
    recorder: Recorder,
    error: Option<String>,
    focus_return: Action,
    rendered_shortcuts: Option<u64>,
    pending_focus: Option<Action>,
}
#[derive(Clone)]
pub struct Ui {
    editor: Rc<RefCell<Editor>>,
    pub shortcuts: Controller,
    appearance: appearance::Runtime,
    english: Rc<std::cell::Cell<bool>>,
    rows: Rc<VecModel<crate::ShortcutItem>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        appearance: appearance::Runtime,
        shortcuts: Controller,
        language: Language,
    ) -> Self {
        let initial = appearance.controller.status().value;
        appearance::apply(ui, initial, appearance.system_dark());
        ui.set_app_font_family(appearance.font_family(initial.font).into());
        let english = language == Language::EnUs;
        ui.set_settings_english(english);
        ui.set_input_supported(cfg!(feature = "sdk-next"));
        language_models(ui, english);
        let this = Self {
            editor: Rc::new(RefCell::new(Editor {
                recorder: Recorder::new(60.),
                error: None,
                focus_return: Action::Increase,
                rendered_shortcuts: None,
                pending_focus: None,
            })),
            shortcuts,
            appearance,
            english: Rc::new(std::cell::Cell::new(english)),
            rows: Rc::new(VecModel::default()),
        };
        ui.set_shortcut_items(this.rows.clone().into());
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_settings_toggle(move |open| {
                if let Some(ui) = weak.upgrade() {
                    this.open(&ui, open);
                }
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_theme_change(move |index| {
                if let Some(ui) = weak.upgrade() {
                    this.change(&ui, index, &THEMES, Change::Theme);
                }
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_font_change(move |index| {
                if let Some(ui) = weak.upgrade() {
                    this.change(&ui, index, &FONTS, Change::Font);
                }
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_colors_change(move |index| {
                if let Some(ui) = weak.upgrade() {
                    this.change(&ui, index, &COLORS, Change::Colors);
                }
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_size_commit(move |text| {
                let result = parse_size(&text).and_then(|size| {
                    if size == this.appearance.controller.status().value.size {
                        return Ok(());
                    }
                    if let Some(ui) = weak.upgrade() {
                        ui.set_settings_size(size.into());
                    }
                    this.appearance.controller.change(Change::Size(size), false)
                });
                if result.is_err() {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_settings_size_text(
                            this.appearance
                                .controller
                                .status()
                                .value
                                .size
                                .to_string()
                                .into(),
                        );
                    }
                }
                this.report(result);
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_shortcut_record(move |index| {
                if let Some(ui) = weak.upgrade() {
                    if this.shortcuts.status().saving || this.recording() {
                        return;
                    }
                    match action(index) {
                        Ok(action) => {
                            this.editor.borrow_mut().pending_focus = None;
                            this.editor.borrow_mut().recorder.start(action);
                            this.editor.borrow_mut().focus_return = action;
                            this.editor.borrow_mut().error = None;
                            this.sync(&ui);
                            ui.invoke_focus_recording();
                        }
                        Err(error) => this.report(Err(error)),
                    }
                }
            });
        }
        {
            let this = this.clone();
            ui.on_shortcut_clear(move |index| {
                let result = action(index)
                    .and_then(|a| a.edit(&this.shortcuts.status().value, None))
                    .and_then(|next| this.shortcuts.save(next));
                this.report(result);
            });
        }
        {
            let this = this.clone();
            ui.on_shortcut_reset(move |index| {
                let result = action(index)
                    .and_then(|a| a.reset(&this.shortcuts.status().value))
                    .and_then(|next| this.shortcuts.save(next));
                this.report(result);
            });
        }
        {
            let this = this.clone();
            ui.on_shortcuts_reset(move || {
                let result = this.shortcuts.save(shortcuts::reset_all());
                this.report(result);
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_recording_cancel(move || {
                if let Some(ui) = weak.upgrade() {
                    this.cancel(&ui, true);
                }
            });
        }
        {
            let this = this.clone();
            let weak = ui.as_weak();
            ui.on_recording_wheel(move |delta, m| {
                if let Some(ui) = weak.upgrade() {
                    let result = this.editor.borrow_mut().recorder.wheel(
                        delta,
                        Modifiers {
                            ctrl: m.control,
                            alt: m.alt,
                            shift: m.shift,
                            meta: m.meta,
                        },
                        std::time::Instant::now(),
                    );
                    this.recorded(&ui, result);
                }
            });
        }
        this.sync(ui);
        this
    }
    fn report(&self, result: Result<(), AppError>) {
        self.editor.borrow_mut().error = result.err().map(|e| self.error_text(&e));
    }
    fn error_text(&self, error: &AppError) -> String {
        if !self.english.get() {
            return error.to_string();
        }
        match error {
            AppError::Validation(_) => {
                "Invalid setting or shortcut conflicts with another binding.".into()
            }
            AppError::Persistence(_) => {
                "Could not save settings. The previous saved value is still in use.".into()
            }
            AppError::Busy(_) => "Settings are being saved. Please wait.".into(),
            _ => "The settings operation failed. Please retry.".into(),
        }
    }
    fn change<T: Copy>(
        &self,
        ui: &NativeWindow,
        index: i32,
        values: &[T],
        make: impl FnOnce(T) -> Change,
    ) {
        let result = values
            .get(index as usize)
            .copied()
            .ok_or_else(|| AppError::Validation("未知设置选项".into()))
            .and_then(|value| {
                let change = make(value);
                match change {
                    Change::Theme(_) => ui.set_settings_theme(index),
                    Change::Font(_) => ui.set_settings_font(index),
                    Change::Colors(_) => ui.set_settings_colors_index(index),
                    Change::Size(_) => {}
                }
                self.appearance.controller.change(change, false)
            });
        self.report(result);
    }
    pub fn recording(&self) -> bool {
        self.editor.borrow().recorder.action().is_some()
    }
    pub fn open(&self, ui: &NativeWindow, open: bool) {
        if (ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
            || ui.get_about_history_open()
            || ui.get_credentials_open()
        {
            return;
        }
        if !open && ui.get_settings_open() {
            ui.invoke_general_proxy_commit();
        }
        self.cancel(ui, false);
        ui.set_settings_open(open);
        if open {
            ui.invoke_focus_settings();
        } else {
            ui.invoke_focus_terminal();
        }
    }
    pub fn cancel(&self, ui: &NativeWindow, focus: bool) {
        let previous = self.editor.borrow().recorder.action();
        self.editor.borrow_mut().recorder.cancel();
        self.sync(ui);
        self.editor.borrow_mut().pending_focus = if focus { previous } else { None };
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if !ui.get_settings_open() {
            return false;
        }
        if self.recording() {
            let result = self
                .editor
                .borrow_mut()
                .recorder
                .key(code, m, repeat, composing);
            self.recorded(ui, result);
            return true;
        }
        if code == "Escape" && !composing && !repeat {
            self.open(ui, false);
            return true;
        }
        false
    }
    fn recorded(&self, ui: &NativeWindow, result: Result<Recorded, AppError>) {
        let previous = {
            let editor = self.editor.borrow();
            editor.recorder.action().or(Some(editor.focus_return))
        };
        match result {
            Ok(Recorded::Pending) => {}
            Ok(Recorded::Cancelled) => {
                self.sync(ui);
                if let Some(previous) = previous {
                    self.editor.borrow_mut().pending_focus = Some(previous);
                }
            }
            Ok(Recorded::Binding(binding)) => {
                if let Some(action) = previous {
                    let result = action
                        .edit(&self.shortcuts.status().value, Some(binding))
                        .and_then(|next| self.shortcuts.save(next));
                    let accepted = result.is_ok();
                    self.report(result);
                    if accepted {
                        self.cancel(ui, true);
                    }
                }
            }
            Err(error) => self.report(Err(error)),
        }
        self.sync(ui);
    }
    /// Called once at the start of the next UI frame, after the saved model/enabled state was published.
    pub fn finish_focus(&self, ui: &NativeWindow) {
        if !ui.get_settings_open() {
            self.editor.borrow_mut().pending_focus = None;
            return;
        }
        if self.recording() || self.shortcuts.status().saving || ui.get_shortcuts_saving() {
            return;
        }
        let action = self.editor.borrow_mut().pending_focus.take();
        if let Some(action) = action {
            ui.invoke_focus_shortcut(action.index());
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let english = ui.get_settings_english();
        if self.english.replace(english) != english {
            language_models(ui, english);
            self.editor.borrow_mut().rendered_shortcuts = None;
        }
        let appearance = self.appearance.controller.status();
        let status = self.shortcuts.status();
        let (recording, error) = {
            let editor = self.editor.borrow();
            (editor.recorder.action(), editor.error.clone())
        };
        ui.set_settings_theme(
            THEMES
                .iter()
                .position(|v| *v == appearance.value.theme)
                .unwrap() as i32,
        );
        ui.set_settings_font(
            FONTS
                .iter()
                .position(|v| *v == appearance.value.font)
                .unwrap() as i32,
        );
        ui.set_settings_colors_index(
            COLORS
                .iter()
                .position(|v| *v == appearance.value.colors)
                .unwrap() as i32,
        );
        ui.invoke_refresh_settings_choices();
        let size_changed = ui.get_settings_size() != i32::from(appearance.value.size);
        ui.set_settings_size(appearance.value.size.into());
        if size_changed && appearance.error.is_some() {
            ui.set_settings_size_text(appearance.value.size.to_string().into());
        }
        ui.set_shortcuts_saving(status.saving);
        ui.set_recording_action(recording.map_or(-1, Action::index));
        if self.editor.borrow().rendered_shortcuts != Some(status.revision) {
            self.editor.borrow_mut().rendered_shortcuts = Some(status.revision);
            for (index, a) in Action::ALL.into_iter().enumerate() {
                let row = crate::ShortcutItem {
                    action: a.index(),
                    label: a.label(self.english.get()).into(),
                    binding: shortcuts::format(&a.binding(&status.value), self.english.get())
                        .into(),
                    clearable: a.clearable(),
                    wheel: a.font(),
                };
                if index < self.rows.row_count() {
                    self.rows.set_row_data(index, row);
                } else {
                    self.rows.push(row);
                }
            }
        }
        ui.set_increase_binding(
            shortcuts::format(&status.value.terminal_font_increase, self.english.get()).into(),
        );
        ui.set_decrease_binding(
            shortcuts::format(&status.value.terminal_font_decrease, self.english.get()).into(),
        );
        ui.set_settings_error(
            error
                .or_else(|| appearance.error.map(|e| self.error_text(&e)))
                .or_else(|| status.error.map(|e| self.error_text(&e)))
                .unwrap_or_default()
                .into(),
        );
    }
}
fn language_models(ui: &NativeWindow, english: bool) {
    ui.set_settings_themes(translated(
        ui.get_settings_themes(),
        if english {
            &[
                "Follow system",
                "Light",
                "Dark",
                "Warm Terracotta",
                "Mint Green",
                "Lavender",
                "Rainbow Glass",
                "Ice Glass",
            ]
        } else {
            &[
                "跟随系统",
                "浅色",
                "暗色",
                "暖陶土",
                "薄荷绿",
                "薰衣草",
                "彩虹玻璃",
                "冰透玻璃",
            ]
        },
    ));
    ui.set_settings_fonts(translated(
        ui.get_settings_fonts(),
        &[
            if english { "Default" } else { "默认" },
            "JetBrains Mono",
            "Cascadia Mono",
            "Cascadia Code",
            "Consolas",
            "Courier New",
            "Lucida Console",
            "Fira Code",
            "Source Code Pro",
        ],
    ));
    ui.set_settings_colors(translated(
        ui.get_settings_colors(),
        &[
            if english {
                "Follow app theme"
            } else {
                "跟随应用主题"
            },
            "Ayu Mirage",
            "Catppuccin",
            "Dracula",
            "Everforest",
            "Gruvbox",
            "Kanagawa",
            "Nord",
            "One Half",
            "Rosé Pine",
            "Solarized",
        ],
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn localized_options_keep_model_identity_and_selection_rows() {
        let original = strings(&["默认", "字体"]);
        let changed = translated(original.clone(), &["Default", "Font"]);
        assert_eq!(changed, original);
        assert_eq!(changed.row_data(1).unwrap().as_str(), "Font");
    }
    #[test]
    fn font_size_entry_requires_integer_and_range() {
        for value in ["8", "13", "32", " 22 "] {
            assert!(parse_size(value).is_ok());
        }
        for value in ["", "7", "33", "13.0", "1e1", "-8", "+13", "999"] {
            assert!(parse_size(value).is_err());
        }
    }
}
