use crate::{
    runtime::{Palette, Workspace},
    NativeWindow,
};
use fstty_backend::native::NativeHost;
use fstty_core::{
    appearance::{Appearance, AppearanceStore, Change, SaveFuture},
    models::{FontFamilyPreference, TerminalColorScheme, ThemePreference},
};

pub struct Store(pub NativeHost);
impl AppearanceStore for Store {
    fn save(&self, change: Change) -> SaveFuture<'_> {
        Box::pin(self.0.save_appearance(change))
    }
}
#[derive(Clone)]
pub struct Runtime {
    pub language: fstty_core::models::Language,
    pub controller: fstty_core::appearance::AppearanceController,
    dark: std::sync::Arc<std::sync::atomic::AtomicBool>,
    bundled_ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    font_error: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}
impl Runtime {
    pub fn font_family(&self, preference: FontFamilyPreference) -> &'static str {
        if preference == FontFamilyPreference::JetBrainsMono
            && !self
                .bundled_ready
                .load(std::sync::atomic::Ordering::Acquire)
        {
            ""
        } else {
            font(preference)
        }
    }
    /// Called on the UI thread, before creating a window. Failure keeps the saved choice.
    pub fn font_issue(&self) -> Option<String> {
        self.font_error.lock().unwrap().clone()
    }
    pub fn register_fonts(&self) -> Result<(), String> {
        let result = self.load_fonts();
        self.finish_font_registration(&result);
        result
    }
    fn finish_font_registration(&self, result: &Result<(), String>) {
        *self.font_error.lock().unwrap() = result.as_ref().err().cloned();
        self.bundled_ready
            .store(result.is_ok(), std::sync::atomic::Ordering::Release);
    }
    fn load_fonts(&self) -> Result<(), String> {
        #[cfg(feature = "sdk-next")]
        {
            use slint::fontique_012::{fontique, shared_collection};
            let mut collection = shared_collection();
            for data in slint_term::fonts::bundled_font_data() {
                let registered = collection.register_fonts(
                    fontique::Blob::new(std::sync::Arc::new(data.to_vec())),
                    None,
                );
                if registered.is_empty() {
                    return Err("内置字体加载失败，已回退默认字体".into());
                }
            }
            if collection
                .family_id(slint_term::fonts::BUNDLED_FONT_FAMILY)
                .is_none()
            {
                return Err("内置字体未完成注册，已回退默认字体".into());
            }
            Ok(())
        }
        #[cfg(not(feature = "sdk-next"))]
        Err("当前 SDK 基线不提供共享内置字体，请使用配套 SDK 验收".into())
    }
    pub fn system_dark(&self) -> bool {
        self.dark.load(std::sync::atomic::Ordering::Acquire)
    }
}
pub fn start(
    host: NativeHost,
    workspace: Workspace,
    executor: &tokio::runtime::Handle,
) -> Result<(Runtime, tokio::task::JoinHandle<()>), fstty_core::models::AppError> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let settings = host.settings()?;
    let initial = Appearance::from(&settings);
    let dark = Arc::new(AtomicBool::new(host.system_uses_dark_theme()));
    let controller = fstty_core::appearance::AppearanceController::new(
        initial,
        Arc::new(Store(host.clone())),
        executor,
    );
    let theme = terminal(initial, dark.load(Ordering::Acquire));
    workspace.set_palette(Palette {
        ansi: theme.ansi,
        foreground: theme.foreground,
        background: theme.background,
        cursor: theme.cursor,
    });
    let mut updates = controller.subscribe();
    let system_dark = dark.clone();
    let worker=executor.spawn(async move {
        let mut clock=tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            let current_dark=host.system_uses_dark_theme();system_dark.store(current_dark,Ordering::Release);
            let value=updates.borrow_and_update().value;let theme=terminal(value,current_dark);
            workspace.set_palette(Palette {ansi:theme.ansi,foreground:theme.foreground,background:theme.background,cursor:theme.cursor});
            tokio::select! {_=clock.tick()=>{},changed=updates.changed()=>if changed.is_err(){break;}}
        }
    });
    Ok((
        Runtime {
            language: settings.language,
            controller,
            dark,
            bundled_ready: Default::default(),
            font_error: Default::default(),
        },
        worker,
    ))
}
pub fn surface(theme: ThemePreference, system_dark: bool) -> (&'static str, i32) {
    match theme {
        ThemePreference::System => {
            if system_dark {
                ("dark", 2)
            } else {
                ("light", 1)
            }
        }
        ThemePreference::Light => ("light", 1),
        ThemePreference::Dark => ("dark", 2),
        ThemePreference::Terracotta => ("terracotta", 3),
        ThemePreference::Mint => ("mint", 4),
        ThemePreference::Lavender => ("lavender", 5),
        ThemePreference::IridescentGlass => ("iridescentGlass", 6),
        ThemePreference::IceGlass => ("iceGlass", 7),
    }
}
pub fn colors(value: TerminalColorScheme) -> &'static str {
    match value {
        TerminalColorScheme::Default => "default",
        TerminalColorScheme::AyuMirage => "ayuMirage",
        TerminalColorScheme::Catppuccin => "catppuccin",
        TerminalColorScheme::Dracula => "dracula",
        TerminalColorScheme::Everforest => "everforest",
        TerminalColorScheme::Gruvbox => "gruvbox",
        TerminalColorScheme::Kanagawa => "kanagawa",
        TerminalColorScheme::Nord => "nord",
        TerminalColorScheme::OneHalf => "oneHalf",
        TerminalColorScheme::RosePine => "rosePine",
        TerminalColorScheme::Solarized => "solarized",
    }
}
pub fn font(value: FontFamilyPreference) -> &'static str {
    match value {
        FontFamilyPreference::Default => "",
        FontFamilyPreference::JetBrainsMono => {
            #[cfg(feature = "sdk-next")]
            {
                slint_term::fonts::BUNDLED_FONT_FAMILY
            }
            #[cfg(not(feature = "sdk-next"))]
            {
                "JetBrains Mono"
            }
        }
        FontFamilyPreference::CascadiaMono => "Cascadia Mono",
        FontFamilyPreference::CascadiaCode => "Cascadia Code",
        FontFamilyPreference::Consolas => "Consolas",
        FontFamilyPreference::CourierNew => "Courier New",
        FontFamilyPreference::LucidaConsole => "Lucida Console",
        FontFamilyPreference::FiraCode => "Fira Code",
        FontFamilyPreference::SourceCodePro => "Source Code Pro",
    }
}
pub fn terminal(value: Appearance, system_dark: bool) -> slint_term::Theme {
    slint_term::Theme::fstty(surface(value.theme, system_dark).0, colors(value.colors))
}
pub fn color(value: u32) -> slint::Color {
    slint::Color::from_argb_encoded(0xff000000 | value)
}
pub fn apply(ui: &NativeWindow, value: Appearance, dark: bool) {
    let theme = terminal(value, dark);
    let (_, kind) = surface(value.theme, dark);
    ui.set_appearance_kind(kind);
    ui.invoke_sync_controls_mode();
    ui.set_surface_color(color(theme.background));
    ui.set_content_text_color(color(theme.foreground));
    ui.set_accent_color(color(match kind {
        2 => 0x63b3ff,
        3 => 0xc45229,
        4 => 0x0c9f6e,
        5 => 0x8451dc,
        7 => 0x4cdaff,
        _ => 0x3b82f6,
    }));
    ui.set_side_color(color(match kind {
        2 => 0x11191f,
        3 => 0xf8eee7,
        4 => 0xeaf7f1,
        5 => 0xf2ebfc,
        6 => 0xe6e5f6,
        7 => 0x316c90,
        _ => 0xf1f5f8,
    }));
}
#[cfg(test)]
mod tests {
    use super::*;
    fn value(theme: ThemePreference) -> Appearance {
        Appearance {
            theme,
            font: FontFamilyPreference::Default,
            size: 13,
            colors: TerminalColorScheme::Default,
        }
    }
    #[test]
    fn all_theme_identities_and_system_resolution_are_preserved() {
        let themes = [
            ThemePreference::Light,
            ThemePreference::Dark,
            ThemePreference::Terracotta,
            ThemePreference::Mint,
            ThemePreference::Lavender,
            ThemePreference::IridescentGlass,
            ThemePreference::IceGlass,
        ];
        for (index, theme) in themes.into_iter().enumerate() {
            assert_eq!(surface(theme, false).1, index as i32 + 1);
            assert_eq!(terminal(value(theme), false), terminal(value(theme), true));
        }
        assert_eq!(
            terminal(value(ThemePreference::System), false),
            terminal(value(ThemePreference::Light), false)
        );
        assert_eq!(
            terminal(value(ThemePreference::System), true),
            terminal(value(ThemePreference::Dark), false)
        );
    }
    #[test]
    fn glass_keeps_light_ansi_and_transparency_and_manual_preset_wins() {
        let light = terminal(value(ThemePreference::Light), false);
        for theme in [ThemePreference::IridescentGlass, ThemePreference::IceGlass] {
            let mut requested = value(theme);
            let glass = terminal(requested, false);
            assert_eq!(glass.background_alpha, 0);
            assert_ne!(glass.background, 0);
            assert_eq!(glass.ansi, light.ansi);
            requested.colors = TerminalColorScheme::Dracula;
            assert_eq!(
                terminal(requested, false).ansi,
                slint_term::Theme::fstty("light", "dracula").ansi
            );
        }
    }
    #[tokio::test]
    async fn failed_registration_keeps_choice_and_retries_without_replacing_settings() {
        struct Noop;
        impl AppearanceStore for Noop {
            fn save(&self, _: Change) -> SaveFuture<'_> {
                Box::pin(async { Ok(()) })
            }
        }
        let mut initial = value(ThemePreference::Mint);
        initial.font = FontFamilyPreference::JetBrainsMono;
        let runtime = Runtime {
            language: fstty_core::models::Language::ZhCn,
            controller: fstty_core::appearance::AppearanceController::new(
                initial,
                std::sync::Arc::new(Noop),
                &tokio::runtime::Handle::current(),
            ),
            dark: Default::default(),
            bundled_ready: Default::default(),
            font_error: Default::default(),
        };
        runtime.finish_font_registration(&Err("font unavailable".into()));
        assert_eq!(runtime.font_family(initial.font), "");
        assert_eq!(runtime.controller.status().value, initial);
        assert!(runtime.font_issue().is_some());
        runtime.finish_font_registration(&Ok(()));
        assert_eq!(runtime.font_family(initial.font), font(initial.font));
        assert!(runtime.font_issue().is_none());
        runtime.controller.shutdown().await.unwrap();
    }
}
