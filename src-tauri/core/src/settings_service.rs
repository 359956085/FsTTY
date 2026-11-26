use crate::mcp_command_policy::normalize_policy;
use crate::models::{
    AppError, AppSettings, FontFamilyPreference, Language, McpGroupPermission, ShortcutBinding,
    ShortcutSettings, TerminalColorScheme, ThemePreference, UpdateSourcePreference,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const STORE_VERSION: u8 = 1;
const STORE_FILE: &str = "settings.v1.json";
const STORE_BACKUP_FILE: &str = "settings.v1.json.bak";
const STORE_TEMP_FILE: &str = "settings.v1.json.tmp";
const MAX_STORE_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsStore {
    version: u8,
    #[serde(flatten)]
    settings: AppSettings,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            settings: default_settings(),
        }
    }
}

pub trait ThemeObserver: Send + Sync {
    fn theme_changed(&self, theme: ThemePreference);
}
struct NoopThemeObserver;
impl ThemeObserver for NoopThemeObserver {
    fn theme_changed(&self, _: ThemePreference) {}
}

pub struct SettingsService {
    theme_observer: Arc<dyn ThemeObserver>,
    settings: AppSettings,
    store_path: PathBuf,
    backup_path: PathBuf,
    temp_path: PathBuf,
    primary_trusted: bool,
    mcp_permissions_externalized: bool,
}

impl SettingsService {
    pub fn load(app_data_dir: &Path) -> Self {
        Self::load_with_theme_observer(app_data_dir, Arc::new(NoopThemeObserver))
    }

    pub fn load_with_theme_observer(app_data_dir: &Path, observer: Arc<dyn ThemeObserver>) -> Self {
        let store_path = app_data_dir.join(STORE_FILE);
        let backup_path = app_data_dir.join(STORE_BACKUP_FILE);
        let temp_path = app_data_dir.join(STORE_TEMP_FILE);

        let (store, primary_trusted) = match read_store(&store_path) {
            Ok(Some(store)) => (store, true),
            Ok(None) => match read_store(&backup_path) {
                Ok(Some(store)) => (store, false),
                _ => (SettingsStore::default(), true),
            },
            Err(_) => match read_store(&backup_path) {
                Ok(Some(store)) => (store, false),
                _ => (SettingsStore::default(), false),
            },
        };

        let mut service =
            Self::from_store(store, store_path, backup_path, temp_path, primary_trusted);
        service.theme_observer = observer;
        service.theme_observer.theme_changed(service.settings.theme);
        service
    }

    fn from_store(
        store: SettingsStore,
        store_path: PathBuf,
        backup_path: PathBuf,
        temp_path: PathBuf,
        primary_trusted: bool,
    ) -> Self {
        Self {
            theme_observer: Arc::new(NoopThemeObserver),
            settings: store.settings,
            store_path,
            backup_path,
            temp_path,
            primary_trusted,
            mcp_permissions_externalized: false,
        }
    }

    pub fn load_for_stdio(directory: &Path) -> Result<Self, AppError> {
        let path = directory.join(STORE_FILE);
        let store = read_store(&path)?
            .filter(|store| store.settings.mcp_enabled)
            .ok_or_else(|| AppError::Validation("MCP 服务未启用".into()))?;
        Ok(Self::from_store(
            store,
            path,
            directory.join(STORE_BACKUP_FILE),
            directory.join(STORE_TEMP_FILE),
            true,
        ))
    }

    pub fn get(&self) -> AppSettings {
        self.settings.clone()
    }

    pub fn proxy_snapshot(&self) -> fstty_network::ProxySnapshot {
        fstty_network::ProxySnapshot(if self.settings.proxy_enabled {
            if self.settings.proxy_address.trim().is_empty() {
                // 损坏的“已启用但无地址”配置必须失败关闭，不能意外直连。
                "http://".to_owned()
            } else {
                self.settings.proxy_address.clone()
            }
        } else {
            String::new()
        })
    }

    pub fn reload_mcp_runtime_settings(&mut self) -> Result<(), AppError> {
        // MCP 独立进程同步传输开关和通用运行时字段；分组授权由独立数据库实时读取。
        let store = read_store(&self.store_path)?
            .ok_or_else(|| AppError::Persistence("MCP 权限设置文件不存在".to_owned()))?;
        self.settings.language = store.settings.language;
        self.settings.mcp_enabled = store.settings.mcp_enabled;
        self.settings.mcp_http_enabled = store.settings.mcp_http_enabled;
        if !self.mcp_permissions_externalized {
            self.settings.mcp_group_permissions = store.settings.mcp_group_permissions;
        }
        self.settings.record_mcp_tool_inputs = store.settings.record_mcp_tool_inputs;
        self.settings.proxy_address = store.settings.proxy_address;
        self.settings.proxy_enabled = store.settings.proxy_enabled;
        Ok(())
    }

    pub fn externalize_mcp_permissions(
        &mut self,
        permissions: Vec<McpGroupPermission>,
    ) -> Result<(), AppError> {
        let permissions = validate_mcp_permissions(permissions)?;
        // Only the GUI writes this file. Re-read after the SQLite migration.
        let current = read_store(&self.store_path)?;
        let needs_cleanup = current
            .as_ref()
            .is_some_and(|store| !store.settings.mcp_group_permissions.is_empty());
        if let Some(current) = current {
            self.settings = current.settings;
            self.primary_trusted = true;
        }
        self.settings.mcp_group_permissions = permissions;
        self.mcp_permissions_externalized = true;
        if needs_cleanup {
            self.persist()?;
        }
        Ok(())
    }

    pub fn set_mcp_permissions_in_memory(&mut self, permissions: Vec<McpGroupPermission>) {
        self.settings.mcp_group_permissions = permissions;
    }

    pub fn set_language(&mut self, language: Language) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.language = language;
        self.replace(next)
    }

    pub fn set_theme(&mut self, theme: ThemePreference) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.theme = theme;
        let saved = self.replace(next)?;
        self.theme_observer.theme_changed(theme);
        Ok(saved)
    }

    pub fn set_terminal_color_scheme(
        &mut self,
        color_scheme: TerminalColorScheme,
    ) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.terminal_color_scheme = color_scheme;
        self.replace(next)
    }

    pub fn set_local_terminal_highlight_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.local_terminal_highlight_enabled = enabled;
        self.replace(next)
    }

    pub fn set_terminal_font_size(&mut self, font_size: u8) -> Result<AppSettings, AppError> {
        validate_terminal_font_size(font_size)?;
        let mut next = self.settings.clone();
        next.terminal_font_size = font_size;
        self.replace(next)
    }

    pub fn set_font_family(
        &mut self,
        font_family: FontFamilyPreference,
    ) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.font_family = font_family;
        self.replace(next)
    }

    pub fn update(
        &mut self,
        auto_update: bool,
        allow_remote_clipboard_write: bool,
        update_source: UpdateSourcePreference,
    ) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.auto_update = auto_update;
        next.allow_remote_clipboard_write = allow_remote_clipboard_write;
        next.update_source = update_source;
        self.replace(next)
    }

    pub fn set_proxy_address(&mut self, address: String) -> Result<AppSettings, AppError> {
        fstty_network::parse_proxy(&address).map_err(AppError::Validation)?;
        self.set_proxy_settings(!address.trim().is_empty(), address)
    }

    pub fn set_proxy_settings(
        &mut self,
        enabled: bool,
        address: String,
    ) -> Result<AppSettings, AppError> {
        if enabled
            && fstty_network::parse_proxy(&address)
                .map_err(AppError::Validation)?
                .is_none()
        {
            return Err(AppError::Validation("开启代理前请输入代理地址".into()));
        }
        let mut next = self.settings.clone();
        next.proxy_address = address.trim().to_owned();
        next.proxy_enabled = enabled;
        self.replace(next)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn update_mcp(
        &mut self,
        enabled: bool,
        http_enabled: bool,
        http_port: u16,
        group_permissions: Vec<McpGroupPermission>,
    ) -> Result<AppSettings, AppError> {
        if http_port == 0 {
            return Err(AppError::Validation("MCP HTTP 端口无效".to_owned()));
        }
        let group_permissions = validate_mcp_permissions(group_permissions)?;
        let mut next = self.settings.clone();
        next.mcp_enabled = enabled;
        next.mcp_http_enabled = http_enabled;
        next.mcp_http_port = http_port;
        next.mcp_group_permissions = group_permissions;
        self.replace(next)
    }

    pub fn update_mcp_transport(
        &mut self,
        enabled: bool,
        http_enabled: bool,
        http_port: u16,
    ) -> Result<AppSettings, AppError> {
        if http_port == 0 {
            return Err(AppError::Validation("MCP HTTP 端口无效".to_owned()));
        }
        let mut next = self.settings.clone();
        next.mcp_enabled = enabled;
        next.mcp_http_enabled = http_enabled;
        next.mcp_http_port = http_port;
        self.replace(next)
    }

    pub fn update_log_settings(
        &mut self,
        record_mcp_tool_inputs: bool,
    ) -> Result<AppSettings, AppError> {
        let mut next = self.settings.clone();
        next.record_mcp_tool_inputs = record_mcp_tool_inputs;
        self.replace(next)
    }

    pub fn update_shortcut_settings(
        &mut self,
        shortcuts: ShortcutSettings,
    ) -> Result<AppSettings, AppError> {
        validate_shortcut_settings(&shortcuts)?;
        let mut next = self.settings.clone();
        next.shortcuts = shortcuts;
        self.replace(next)
    }

    pub fn set_ignored_update_version(&mut self, version: String) -> Result<AppSettings, AppError> {
        validate_release_version(&version)?;
        let mut next = self.settings.clone();
        next.ignored_update_version = Some(version);
        self.replace(next)
    }

    fn replace(&mut self, next: AppSettings) -> Result<AppSettings, AppError> {
        let previous = std::mem::replace(&mut self.settings, next);
        if let Err(error) = self.persist() {
            self.settings = previous;
            return Err(error);
        }
        Ok(self.settings.clone())
    }

    fn persist(&mut self) -> Result<(), AppError> {
        fs::create_dir_all(
            self.store_path
                .parent()
                .ok_or_else(|| AppError::Persistence("设置存储目录无效".to_owned()))?,
        )
        .map_err(|_| AppError::Persistence("无法创建设置存储目录".to_owned()))?;
        let mut stored_settings = self.settings.clone();
        if self.mcp_permissions_externalized {
            stored_settings.mcp_group_permissions.clear();
        }
        let content = serde_json::to_vec_pretty(&SettingsStore {
            version: STORE_VERSION,
            settings: stored_settings,
        })
        .map_err(|_| AppError::Persistence("无法序列化设置数据".to_owned()))?;
        if content.len() as u64 > MAX_STORE_BYTES {
            return Err(AppError::Validation("设置数据超过 256 KiB 上限".to_owned()));
        }
        let mut temp = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&self.temp_path)
            .map_err(|_| AppError::Persistence("无法写入设置临时文件".to_owned()))?;
        temp.write_all(&content)
            .and_then(|_| temp.sync_all())
            .map_err(|_| AppError::Persistence("无法同步设置临时文件".to_owned()))?;
        drop(temp);

        if self.store_path.exists() {
            if self.primary_trusted {
                let _ = fs::remove_file(&self.backup_path);
                fs::rename(&self.store_path, &self.backup_path)
                    .map_err(|_| AppError::Persistence("无法备份设置数据".to_owned()))?;
            } else {
                fs::remove_file(&self.store_path)
                    .map_err(|_| AppError::Persistence("无法替换损坏的设置数据".to_owned()))?;
            }
        }
        if fs::rename(&self.temp_path, &self.store_path).is_err() {
            if !self.store_path.exists() && self.backup_path.exists() {
                let _ = fs::copy(&self.backup_path, &self.store_path);
            }
            return Err(AppError::Persistence("无法提交设置数据".to_owned()));
        }
        self.primary_trusted = true;
        Ok(())
    }
}

fn default_settings() -> AppSettings {
    AppSettings {
        language: Language::ZhCn,
        theme: ThemePreference::System,
        terminal_color_scheme: TerminalColorScheme::Default,
        terminal_font_size: 13,
        font_family: FontFamilyPreference::Default,
        local_terminal_highlight_enabled: true,
        auto_update: true,
        update_source: UpdateSourcePreference::Auto,
        proxy_address: String::new(),
        proxy_enabled: false,
        allow_remote_clipboard_write: true,
        record_mcp_tool_inputs: false,
        ignored_update_version: None,
        mcp_enabled: false,
        mcp_http_enabled: false,
        mcp_http_port: 37_653,
        mcp_group_permissions: Vec::new(),
        shortcuts: ShortcutSettings::default(),
    }
}

fn validate_terminal_font_size(font_size: u8) -> Result<(), AppError> {
    if !(8..=32).contains(&font_size) {
        return Err(AppError::Validation(
            "终端字号必须为 8～32 的整数".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_shortcut_settings(shortcuts: &ShortcutSettings) -> Result<(), AppError> {
    let mut bindings = vec![
        &shortcuts.terminal_copy,
        &shortcuts.terminal_paste,
        &shortcuts.command_history,
        &shortcuts.command_history_search,
    ];
    bindings.extend(
        [
            shortcuts.new_session.as_ref(),
            shortcuts.next_tab.as_ref(),
            shortcuts.previous_tab.as_ref(),
        ]
        .into_iter()
        .flatten(),
    );
    let keyboard_count = bindings.len();
    bindings.extend(
        [
            shortcuts.terminal_font_increase.as_ref(),
            shortcuts.terminal_font_decrease.as_ref(),
        ]
        .into_iter()
        .flatten(),
    );
    for (index, binding) in bindings.iter().enumerate() {
        if index >= keyboard_count && matches!(binding.code.as_str(), "WheelUp" | "WheelDown") {
            if !binding.ctrl && !binding.alt {
                return Err(AppError::Validation(
                    "滚轮快捷键必须包含 Ctrl 或 Alt".to_owned(),
                ));
            }
        } else {
            validate_shortcut_binding(binding)?;
        }
        if bindings[..index].contains(binding) {
            return Err(AppError::Validation("快捷键不能重复".to_owned()));
        }
    }
    Ok(())
}

fn validate_shortcut_binding(binding: &ShortcutBinding) -> Result<(), AppError> {
    if (!binding.ctrl && !binding.alt)
        || !is_supported_shortcut_code(&binding.code)
        || is_reserved_shortcut(binding)
    {
        return Err(AppError::Validation("快捷键无效或被系统保留".to_owned()));
    }
    Ok(())
}

fn is_supported_shortcut_code(code: &str) -> bool {
    let key = code
        .strip_prefix("Key")
        .is_some_and(|value| value.len() == 1 && value.as_bytes()[0].is_ascii_uppercase());
    let digit = code
        .strip_prefix("Digit")
        .is_some_and(|value| value.len() == 1 && value.as_bytes()[0].is_ascii_digit());
    let function = code
        .strip_prefix('F')
        .and_then(|value| value.parse::<u8>().ok())
        .is_some_and(|value| (1..=12).contains(&value));
    key || digit
        || function
        || matches!(
            code,
            "Minus"
                | "Equal"
                | "BracketLeft"
                | "BracketRight"
                | "Backslash"
                | "Semicolon"
                | "Quote"
                | "Comma"
                | "Period"
                | "Slash"
                | "Backquote"
                | "Space"
                | "Tab"
                | "Home"
                | "End"
                | "PageUp"
                | "PageDown"
                | "Insert"
                | "Delete"
        )
}

fn is_reserved_shortcut(binding: &ShortcutBinding) -> bool {
    match binding.code.as_str() {
        "F4" => binding.alt && !binding.ctrl,
        "Delete" => binding.ctrl && binding.alt,
        _ => false,
    }
}

fn validate_mcp_permissions(
    permissions: Vec<McpGroupPermission>,
) -> Result<Vec<McpGroupPermission>, AppError> {
    if permissions.len() > 100 {
        return Err(AppError::Validation("MCP 分组权限数量过多".to_owned()));
    }
    let mut result = Vec::with_capacity(permissions.len());
    for permission in permissions {
        let name = permission.group_name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(AppError::Validation("MCP 分组名称无效".to_owned()));
        }
        if result
            .iter()
            .any(|current: &McpGroupPermission| current.group_name == name)
        {
            return Err(AppError::Validation("MCP 分组权限重复".to_owned()));
        }
        let command_policy = normalize_policy(permission.command_policy)?;
        result.push(McpGroupPermission {
            group_name: name.to_owned(),
            command_policy,
            ..permission
        });
    }
    Ok(result)
}

fn validate_release_version(version: &str) -> Result<(), AppError> {
    let parts = version.split('.').collect::<Vec<_>>();
    let valid = version.len() <= 64
        && !version.chars().any(char::is_control)
        && parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.chars().all(|character| character.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u64>().is_ok()
        });
    if !valid {
        return Err(AppError::Validation("忽略的更新版本无效".to_owned()));
    }
    Ok(())
}

fn read_store(path: &Path) -> Result<Option<SettingsStore>, AppError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(AppError::Persistence("无法读取设置数据".to_owned())),
    };
    if !metadata.is_file() || metadata.len() > MAX_STORE_BYTES {
        return Err(AppError::Persistence("设置文件无效".to_owned()));
    }
    let content =
        fs::read(path).map_err(|_| AppError::Persistence("无法读取设置数据".to_owned()))?;
    let mut wire: serde_json::Value = serde_json::from_slice(&content)
        .map_err(|_| AppError::Persistence("设置数据格式无效".to_owned()))?;
    if let Some(object) = wire.as_object_mut() {
        // 旧版以非空地址表示启用；显式保存的关闭状态不得被旧地址覆盖。
        if !object.contains_key("proxyEnabled") {
            let enabled = object
                .get("proxyAddress")
                .or_else(|| object.get("updateProxy"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|address| !address.trim().is_empty());
            object.insert("proxyEnabled".into(), serde_json::Value::Bool(enabled));
        }
    }
    let missing_shortcuts = [
        "newSession",
        "nextTab",
        "previousTab",
        "terminalFontIncrease",
        "terminalFontDecrease",
    ]
    .map(|key| {
        wire.get("shortcuts")
            .and_then(|value| value.get(key))
            .is_none()
    });
    let mut store = serde_json::from_value::<SettingsStore>(wire)
        .map_err(|_| AppError::Persistence("设置数据格式无效".to_owned()))?;
    if store.version != STORE_VERSION {
        return Err(AppError::Persistence("设置存储版本无效".to_owned()));
    }
    // 旧代理配置可能不符合新规则；保留其他设置，在建连和保存时严格校验，禁止直连回退。
    store
        .settings
        .shortcuts
        .preserve_existing_bindings(missing_shortcuts);
    validate_shortcut_settings(&store.settings.shortcuts)?;
    validate_terminal_font_size(store.settings.terminal_font_size)?;
    store.settings.mcp_group_permissions =
        validate_mcp_permissions(store.settings.mcp_group_permissions)?;
    Ok(Some(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn workspace_shortcuts_migrate_without_overwriting_explicit_bindings() {
        let directory = test_directory("workspace-shortcuts");
        let mut json = serde_json::to_value(SettingsStore::default()).unwrap();
        let keys = json["shortcuts"].as_object_mut().unwrap();
        keys.insert("terminalCopy".into(), keys["newSession"].clone());
        keys.insert(
            "nextTab".into(),
            serde_json::json!({"code":"Tab","ctrl":true,"alt":false,"shift":true}),
        );
        keys.remove("newSession");
        keys.remove("previousTab");
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec(&json).unwrap(),
        )
        .unwrap();
        let mut service = SettingsService::load(&directory);
        let shortcuts = service.get().shortcuts;
        assert_eq!(shortcuts.terminal_copy.code, "KeyT");
        assert!(shortcuts.new_session.is_none());
        assert!(shortcuts.previous_tab.is_none());
        assert!(shortcuts.next_tab.as_ref().unwrap().shift);
        assert!(validate_shortcut_settings(&shortcuts).is_ok());
        service.update_shortcut_settings(shortcuts.clone()).unwrap();
        assert_eq!(SettingsService::load(&directory).get().shortcuts, shortcuts);
        let mut conflict = ShortcutSettings::default();
        conflict.new_session = Some(conflict.terminal_copy.clone());
        assert!(validate_shortcut_settings(&conflict).is_err());
        assert!(validate_shortcut_binding(&ShortcutBinding {
            code: "Tab".into(),
            ctrl: true,
            alt: false,
            shift: false
        })
        .is_ok());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn font_shortcuts_migrate_clear_and_validate_wheel_scope() {
        let directory = test_directory("font-shortcuts");
        let mut json = serde_json::to_value(SettingsStore::default()).unwrap();
        json["shortcuts"]
            .as_object_mut()
            .unwrap()
            .remove("terminalFontIncrease");
        json["shortcuts"]
            .as_object_mut()
            .unwrap()
            .remove("terminalFontDecrease");
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec(&json).unwrap(),
        )
        .unwrap();
        let mut service = SettingsService::load(&directory);
        let mut shortcuts = service.get().shortcuts;
        assert_eq!(
            shortcuts.terminal_font_increase.as_ref().unwrap().code,
            "WheelUp"
        );
        assert_eq!(
            shortcuts.terminal_font_decrease.as_ref().unwrap().code,
            "WheelDown"
        );
        shortcuts.terminal_font_increase = None;
        service.update_shortcut_settings(shortcuts.clone()).unwrap();
        assert_eq!(SettingsService::load(&directory).get().shortcuts, shortcuts);
        let wheel = shortcuts.terminal_font_decrease.clone().unwrap();
        let mut invalid = shortcuts.clone();
        invalid.terminal_copy = wheel.clone();
        invalid.terminal_font_decrease = None;
        assert!(validate_shortcut_settings(&invalid).is_err());
        invalid = shortcuts.clone();
        invalid.terminal_font_increase = Some(wheel.clone());
        assert!(validate_shortcut_settings(&invalid).is_err());
        invalid = shortcuts;
        invalid.terminal_font_decrease.as_mut().unwrap().ctrl = false;
        assert!(validate_shortcut_settings(&invalid).is_err());
        let _ = fs::remove_dir_all(directory);
    }

    fn test_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("fstty-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).expect("无法创建测试目录");
        directory
    }

    fn mcp_permission(command_execute: bool) -> McpGroupPermission {
        McpGroupPermission {
            group_name: "生产".to_owned(),
            enabled: true,
            session_read: true,
            file_read: true,
            file_transfer: false,
            command_execute,
            file_write: false,
            file_delete: false,
            command_policy: Default::default(),
        }
    }

    #[test]
    fn 旧_cnb_偏好读取后保存为自动模式() {
        let directory = test_directory("legacy-update-source");
        let mut stored = serde_json::to_value(SettingsStore::default()).unwrap();
        stored["updateSource"] = serde_json::json!("cnb");
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec(&stored).unwrap(),
        )
        .unwrap();

        let mut service = SettingsService::load(&directory);
        assert_eq!(service.get().update_source, UpdateSourcePreference::Auto);
        service
            .update(true, true, UpdateSourcePreference::Auto)
            .unwrap();
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.join(STORE_FILE)).unwrap()).unwrap();
        assert_eq!(persisted["updateSource"], "auto");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 旧代理字段迁移不丢失设置且非法旧代理禁止直连回退() {
        for address in ["http://127.0.0.1:7890", "http://proxy:0"] {
            let directory = test_directory("legacy-global-proxy");
            let mut expected = default_settings();
            expected.language = Language::EnUs;
            expected.theme = ThemePreference::Dark;
            expected.auto_update = false;
            expected.allow_remote_clipboard_write = false;
            expected.proxy_address = address.into();
            expected.proxy_enabled = true;
            let mut json = serde_json::to_value(SettingsStore {
                version: STORE_VERSION,
                settings: expected.clone(),
            })
            .unwrap();
            let object = json.as_object_mut().unwrap();
            object.remove("proxyAddress");
            object.remove("proxyEnabled");
            object.insert("updateProxy".into(), serde_json::json!(address));
            fs::write(
                directory.join(STORE_FILE),
                serde_json::to_vec(&json).unwrap(),
            )
            .unwrap();
            let mut service = SettingsService::load(&directory);
            assert_eq!(service.get(), expected);
            service
                .update(false, false, UpdateSourcePreference::Mirror)
                .unwrap();
            assert_eq!(service.get().proxy_address, address);
            let content = fs::read_to_string(directory.join(STORE_FILE)).unwrap();
            assert!(content.contains("proxyAddress"));
            assert!(!content.contains("updateProxy"));
            if address.ends_with(":0") {
                assert!(fstty_network::parse_proxy(&service.proxy_snapshot().0).is_err());
            }
            service
                .set_proxy_address("  socks5://127.0.0.1:1080  ".into())
                .unwrap();
            let restored = SettingsService::load(&directory).get();
            assert_eq!(restored.proxy_address, "socks5://127.0.0.1:1080");
            assert_eq!(restored.language, Language::EnUs);
            assert_eq!(restored.theme, ThemePreference::Dark);
            assert!(!restored.auto_update);
            assert!(!restored.allow_remote_clipboard_write);
            assert_eq!(restored.update_source, UpdateSourcePreference::Mirror);
            assert!(!format!("{:?}", service.get()).contains("socks5://"));
            let _ = fs::remove_dir_all(directory);
        }
    }

    #[test]
    fn 代理开关独立保存且关闭快照不使用保留地址() {
        let directory = test_directory("proxy-toggle");
        let mut service = SettingsService::load(&directory);
        assert!(!service.get().proxy_enabled);
        assert_eq!(service.proxy_snapshot().0, "");
        service
            .set_proxy_settings(false, "  待填写地址  ".into())
            .unwrap();
        assert_eq!(service.get().proxy_address, "待填写地址");
        assert_eq!(service.proxy_snapshot().0, "");
        let saved = service.get();
        for address in ["", "http://proxy:0", "ftp://proxy:80"] {
            assert!(service.set_proxy_settings(true, address.into()).is_err());
            assert_eq!(service.get(), saved);
        }
        service
            .set_proxy_settings(true, "socks5://127.0.0.1:1080".into())
            .unwrap();
        assert_eq!(service.proxy_snapshot().0, "socks5://127.0.0.1:1080");
        service
            .set_proxy_settings(false, service.get().proxy_address)
            .unwrap();
        let restored = SettingsService::load(&directory);
        assert!(!restored.get().proxy_enabled);
        assert_eq!(restored.get().proxy_address, "socks5://127.0.0.1:1080");
        assert_eq!(restored.proxy_snapshot().0, "");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn 旧地址启用迁移及显式关闭状态优先() {
        for field in ["proxyAddress", "updateProxy"] {
            for address in ["", "http://127.0.0.1:7890", "http://proxy:0"] {
                let directory = test_directory("proxy-enabled-migration");
                let mut json = serde_json::to_value(SettingsStore::default()).unwrap();
                let object = json.as_object_mut().unwrap();
                object.remove("proxyEnabled");
                object.remove("proxyAddress");
                object.insert(field.into(), serde_json::json!(address));
                fs::write(
                    directory.join(STORE_FILE),
                    serde_json::to_vec(&json).unwrap(),
                )
                .unwrap();
                let mut service = SettingsService::load(&directory);
                assert_eq!(service.get().proxy_enabled, !address.is_empty());
                assert_eq!(service.proxy_snapshot().0, address);
                if address.ends_with(":0") {
                    assert!(fstty_network::parse_proxy(&service.proxy_snapshot().0).is_err());
                }
                service.set_proxy_settings(false, address.into()).unwrap();
                let restored = SettingsService::load(&directory);
                assert!(!restored.get().proxy_enabled);
                assert_eq!(restored.get().proxy_address, address);
                assert_eq!(restored.proxy_snapshot().0, "");
                fs::remove_dir_all(directory).unwrap();
            }
        }
    }

    #[test]
    fn 已启用但地址为空时联网快照拒绝直连() {
        let directory = test_directory("proxy-enabled-empty");
        let mut json = serde_json::to_value(SettingsStore::default()).unwrap();
        let object = json.as_object_mut().unwrap();
        object.insert("proxyEnabled".into(), serde_json::Value::Bool(true));
        object.insert(
            "proxyAddress".into(),
            serde_json::Value::String(String::new()),
        );
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec(&json).unwrap(),
        )
        .unwrap();
        let service = SettingsService::load(&directory);
        assert!(fstty_network::parse_proxy(&service.proxy_snapshot().0).is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn 代理开关热加载同步到独立进程且兼容旧设置命令() {
        let directory = test_directory("proxy-toggle-reload");
        let mut writer = SettingsService::load(&directory);
        writer
            .set_proxy_address("http://127.0.0.1:7890".into())
            .unwrap();
        let mut reader = SettingsService::load(&directory);
        assert!(reader.get().proxy_enabled);
        writer
            .set_proxy_settings(false, writer.get().proxy_address)
            .unwrap();
        reader.reload_mcp_runtime_settings().unwrap();
        assert!(!reader.get().proxy_enabled);
        assert_eq!(reader.get().proxy_address, "http://127.0.0.1:7890");
        assert_eq!(reader.proxy_snapshot().0, "");
        writer.set_proxy_address("".into()).unwrap();
        assert!(!writer.get().proxy_enabled);
        assert_eq!(writer.get().proxy_address, "");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn uses_defaults_and_restores_persisted_settings() {
        let directory = test_directory("settings-persist");
        let mut service = SettingsService::load(&directory);
        assert_eq!(service.get(), default_settings());

        service
            .set_proxy_address("http://127.0.0.1:7890".into())
            .expect("保存代理失败");
        service
            .update(false, false, UpdateSourcePreference::GitHub)
            .expect("保存更新设置失败");
        service.set_language(Language::EnUs).expect("保存语言失败");
        service
            .set_ignored_update_version("0.5.0".to_owned())
            .expect("保存忽略版本失败");

        let restored = SettingsService::load(&directory).get();
        assert_eq!(restored.language, Language::EnUs);
        assert!(!restored.auto_update);
        assert_eq!(restored.proxy_address, "http://127.0.0.1:7890");
        assert!(!restored.allow_remote_clipboard_write);
        assert_eq!(restored.update_source, UpdateSourcePreference::GitHub);
        assert_eq!(restored.ignored_update_version.as_deref(), Some("0.5.0"));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn persists_mcp_group_permissions() {
        let directory = test_directory("settings-mcp-permissions");
        let mut service = SettingsService::load(&directory);
        let permission = mcp_permission(false);

        service
            .update_mcp(true, true, 37_653, vec![permission.clone()])
            .expect("保存 MCP 设置失败");

        let restored = SettingsService::load(&directory).get();
        assert!(restored.mcp_enabled);
        assert!(restored.mcp_http_enabled);
        assert_eq!(restored.mcp_group_permissions, vec![permission]);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 外置权限后设置文件不再保存规则正文() {
        let directory = test_directory("settings-mcp-externalized");
        let mut service = SettingsService::load(&directory);
        let permission = mcp_permission(true);
        service
            .update_mcp(true, false, 37_653, vec![permission.clone()])
            .expect("应保存旧权限");
        service
            .externalize_mcp_permissions(vec![permission.clone()])
            .expect("应外置权限");

        let content = fs::read_to_string(directory.join(STORE_FILE)).expect("应读取设置文件");
        assert!(!content.contains("生产"));
        assert_eq!(service.get().mcp_group_permissions, vec![permission]);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 日志设置默认关闭并持久化() {
        let directory = test_directory("settings-log-inputs");
        let mut service = SettingsService::load(&directory);
        assert!(!service.get().record_mcp_tool_inputs);

        service.update_log_settings(true).expect("保存日志设置失败");
        assert!(
            SettingsService::load(&directory)
                .get()
                .record_mcp_tool_inputs
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 快捷键默认值兼容旧设置并独立持久化() {
        let directory = test_directory("settings-shortcuts");
        fs::write(
            directory.join(STORE_FILE),
            r#"{
  "version": 1,
  "language": "zh-CN",
  "autoUpdate": true,
  "proxyAddress": ""
}"#,
        )
        .expect("无法写入旧设置文件");
        let mut service = SettingsService::load(&directory);
        assert_eq!(service.get().shortcuts, ShortcutSettings::default());

        let shortcuts = ShortcutSettings {
            command_history: ShortcutBinding {
                code: "KeyJ".to_owned(),
                ctrl: true,
                alt: false,
                shift: true,
            },
            ..ShortcutSettings::default()
        };
        service
            .update_shortcut_settings(shortcuts.clone())
            .expect("无法保存快捷键");
        let restored = SettingsService::load(&directory).get();
        assert_eq!(restored.shortcuts, shortcuts);
        assert!(restored.auto_update);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn local_highlight_defaults_for_legacy_settings_and_persists_toggle() {
        let directory = test_directory("highlight-legacy");
        fs::write(
            directory.join(STORE_FILE),
            r#"{"version":1,"language":"zh-CN","autoUpdate":true,"proxyAddress":""}"#,
        )
        .unwrap();
        let mut service = SettingsService::load(&directory);
        assert!(service.get().local_terminal_highlight_enabled);
        service.set_local_terminal_highlight_enabled(false).unwrap();
        assert!(
            !SettingsService::load(&directory)
                .get()
                .local_terminal_highlight_enabled
        );
        service.set_local_terminal_highlight_enabled(true).unwrap();
        assert!(
            SettingsService::load(&directory)
                .get()
                .local_terminal_highlight_enabled
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 旧权限设置自动补充关闭的高级命令策略() {
        let directory = test_directory("settings-command-policy-default");
        fs::write(
            directory.join(STORE_FILE),
            r#"{
  "version": 1,
  "language": "zh-CN",
  "autoUpdate": true,
  "proxyAddress": "",
  "mcpGroupPermissions": [{
    "groupName": "生产",
    "enabled": true,
    "sessionRead": true,
    "fileRead": true,
    "commandExecute": true,
    "fileWrite": false,
    "fileDelete": false
  }]
}"#,
        )
        .expect("无法写入旧设置文件");
        let restored = SettingsService::load(&directory).get();
        assert_eq!(
            restored.mcp_group_permissions[0].command_policy,
            Default::default()
        );
        assert!(!restored.mcp_group_permissions[0].file_transfer);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 拒绝重复和系统保留快捷键且不修改内存() {
        let directory = test_directory("settings-shortcuts-invalid");
        let mut service = SettingsService::load(&directory);
        let defaults = service.get();

        let defaults_shortcuts = ShortcutSettings::default();
        let duplicate = ShortcutSettings {
            command_history: defaults_shortcuts.terminal_copy.clone(),
            ..defaults_shortcuts
        };
        assert!(service.update_shortcut_settings(duplicate).is_err());
        assert_eq!(service.get(), defaults);

        let reserved = ShortcutSettings {
            command_history: ShortcutBinding {
                code: "F4".to_owned(),
                ctrl: false,
                alt: true,
                shift: false,
            },
            ..ShortcutSettings::default()
        };
        assert!(service.update_shortcut_settings(reserved).is_err());
        assert_eq!(service.get(), defaults);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 热加载跨设置实例授予和撤销权限() {
        let directory = test_directory("settings-mcp-hot-reload");
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(false)])
            .expect("保存初始 MCP 权限失败");
        let mut reader = SettingsService::load(&directory);

        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(true)])
            .expect("授予命令权限失败");
        reader
            .reload_mcp_runtime_settings()
            .expect("热加载授权失败");
        assert!(reader.get().mcp_group_permissions[0].command_execute);

        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(false)])
            .expect("撤销命令权限失败");
        reader
            .reload_mcp_runtime_settings()
            .expect("热加载撤权失败");
        assert!(!reader.get().mcp_group_permissions[0].command_execute);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 热加载只替换mcp运行时字段() {
        let directory = test_directory("settings-mcp-hot-reload-scope");
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(false)])
            .expect("保存初始 MCP 权限失败");
        let mut reader = SettingsService::load(&directory);
        reader.settings.language = Language::EnUs;
        reader.settings.mcp_enabled = false;
        reader.settings.mcp_http_enabled = false;
        reader.settings.mcp_http_port = 40_000;
        reader.settings.proxy_address = "socks5://127.0.0.1:7890".to_owned();

        writer
            .update_mcp(true, true, 45_678, vec![mcp_permission(true)])
            .expect("保存新 MCP 权限失败");
        writer
            .update_log_settings(true)
            .expect("保存 MCP 日志设置失败");
        writer
            .set_proxy_address("http://127.0.0.1:7891".into())
            .expect("保存代理失败");
        reader
            .reload_mcp_runtime_settings()
            .expect("热加载权限失败");
        let settings = reader.get();
        assert!(settings.mcp_group_permissions[0].command_execute);
        assert_eq!(settings.language, Language::ZhCn);
        assert!(settings.record_mcp_tool_inputs);
        assert!(settings.mcp_enabled);
        assert!(settings.mcp_http_enabled);
        assert_eq!(settings.mcp_http_port, 40_000);
        assert_eq!(settings.proxy_address, "http://127.0.0.1:7891");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 热加载异常时不回退备份或旧授权() {
        let directory = test_directory("settings-mcp-hot-reload-fail-closed");
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(true)])
            .expect("保存初始 MCP 权限失败");
        let mut reader = SettingsService::load(&directory);
        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(false)])
            .expect("保存撤权设置失败");
        reader
            .reload_mcp_runtime_settings()
            .expect("热加载撤权失败");

        fs::remove_file(directory.join(STORE_FILE)).expect("无法移除主设置文件");
        assert!(reader.reload_mcp_runtime_settings().is_err());
        assert!(!reader.get().mcp_group_permissions[0].command_execute);

        fs::write(directory.join(STORE_FILE), b"damaged").expect("无法写入损坏设置");
        assert!(reader.reload_mcp_runtime_settings().is_err());
        assert!(!reader.get().mcp_group_permissions[0].command_execute);

        let mut invalid_settings = writer.get();
        invalid_settings.mcp_group_permissions = vec![mcp_permission(true), mcp_permission(false)];
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec_pretty(&SettingsStore {
                version: STORE_VERSION,
                settings: invalid_settings,
            })
            .expect("无法序列化重复权限"),
        )
        .expect("无法写入重复权限");
        assert!(reader.reload_mcp_runtime_settings().is_err());
        assert!(!reader.get().mcp_group_permissions[0].command_execute);

        let mut invalid_name = mcp_permission(true);
        invalid_name.group_name = "\n".to_owned();
        let mut invalid_settings = writer.get();
        invalid_settings.mcp_group_permissions = vec![invalid_name];
        fs::write(
            directory.join(STORE_FILE),
            serde_json::to_vec_pretty(&SettingsStore {
                version: STORE_VERSION,
                settings: invalid_settings,
            })
            .expect("无法序列化非法分组"),
        )
        .expect("无法写入非法分组");
        assert!(reader.reload_mcp_runtime_settings().is_err());
        assert!(!reader.get().mcp_group_permissions[0].command_execute);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn loads_legacy_settings_with_remote_clipboard_enabled() {
        let directory = test_directory("settings-legacy-clipboard");
        fs::write(
            directory.join(STORE_FILE),
            br#"{
  "version": 1,
  "language": "zh-CN",
  "autoUpdate": true,
  "proxyAddress": ""
}"#,
        )
        .expect("无法写入旧设置文件");

        let restored = SettingsService::load(&directory).get();
        assert!(restored.allow_remote_clipboard_write);
        assert!(!restored.record_mcp_tool_inputs);
        assert_eq!(restored.ignored_update_version, None);
        assert_eq!(restored.update_source, UpdateSourcePreference::Auto);
        assert_eq!(restored.theme, ThemePreference::System);
        assert_eq!(restored.terminal_color_scheme, TerminalColorScheme::Default);
        assert_eq!(restored.terminal_font_size, 13);
        assert_eq!(restored.font_family, FontFamilyPreference::Default);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 主题偏好可独立持久化() {
        let directory = test_directory("settings-theme");
        let mut service = SettingsService::load(&directory);

        for theme in [
            ThemePreference::Light,
            ThemePreference::Dark,
            ThemePreference::System,
            ThemePreference::Terracotta,
            ThemePreference::Mint,
            ThemePreference::Lavender,
            ThemePreference::IridescentGlass,
            ThemePreference::IceGlass,
        ] {
            service.set_theme(theme).expect("保存主题失败");
            assert_eq!(SettingsService::load(&directory).get().theme, theme);
        }
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn 终端文字配色独立保存且主题切换保留选择() {
        let directory = test_directory("terminal-colors");
        let mut service = SettingsService::load(&directory);
        service.set_theme(ThemePreference::Light).unwrap();
        let original = service.get();

        for color_scheme in [
            TerminalColorScheme::AyuMirage,
            TerminalColorScheme::Catppuccin,
            TerminalColorScheme::Dracula,
            TerminalColorScheme::Everforest,
            TerminalColorScheme::Gruvbox,
            TerminalColorScheme::Kanagawa,
            TerminalColorScheme::Nord,
            TerminalColorScheme::OneHalf,
            TerminalColorScheme::RosePine,
            TerminalColorScheme::Solarized,
            TerminalColorScheme::Default,
        ] {
            let mut expected = original.clone();
            expected.terminal_color_scheme = color_scheme;
            assert_eq!(
                service.set_terminal_color_scheme(color_scheme).unwrap(),
                expected
            );
            assert_eq!(SettingsService::load(&directory).get(), expected);
        }

        service
            .set_terminal_color_scheme(TerminalColorScheme::RosePine)
            .unwrap();
        service.set_theme(ThemePreference::Dark).unwrap();
        let restored = SettingsService::load(&directory).get();
        assert_eq!(restored.theme, ThemePreference::Dark);
        assert_eq!(
            restored.terminal_color_scheme,
            TerminalColorScheme::RosePine
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn restores_backup_and_replaces_damaged_primary() {
        let directory = test_directory("settings-backup");
        let mut service = SettingsService::load(&directory);
        service
            .set_language(Language::EnUs)
            .expect("保存第一版设置失败");
        service
            .update(false, true, UpdateSourcePreference::Auto)
            .expect("保存第二版设置失败");
        fs::write(directory.join(STORE_FILE), b"damaged").expect("无法损坏主设置文件");

        let mut recovered = SettingsService::load(&directory);
        assert_eq!(recovered.get().language, Language::EnUs);
        assert!(recovered.get().auto_update);
        recovered
            .update(false, true, UpdateSourcePreference::Mirror)
            .expect("无法替换损坏的设置文件");
        recovered
            .set_proxy_address("socks5://127.0.0.1:7890".into())
            .expect("保存代理失败");
        assert_eq!(
            SettingsService::load(&directory).get().proxy_address,
            "socks5://127.0.0.1:7890"
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn falls_back_to_defaults_when_all_files_are_damaged() {
        let directory = test_directory("settings-damaged");
        fs::write(directory.join(STORE_FILE), b"damaged").expect("无法写入损坏主文件");
        fs::write(directory.join(STORE_BACKUP_FILE), b"damaged").expect("无法写入损坏备份");

        let mut recovered = SettingsService::load(&directory);
        assert_eq!(recovered.get(), default_settings());
        recovered
            .set_language(Language::EnUs)
            .expect("无法修复损坏的设置文件");
        assert_eq!(
            SettingsService::load(&directory).get().language,
            Language::EnUs
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn rejects_invalid_proxy_without_changing_memory() {
        let directory = test_directory("settings-proxy");
        let mut service = SettingsService::load(&directory);

        assert!(service
            .set_proxy_address("ftp://127.0.0.1".to_owned())
            .is_err());
        assert_eq!(service.get(), default_settings());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn rejects_invalid_ignored_version_without_changing_memory() {
        let directory = test_directory("settings-ignored-version");
        let mut service = SettingsService::load(&directory);

        assert!(service
            .set_ignored_update_version("v0.5.0".to_owned())
            .is_err());
        assert_eq!(service.get(), default_settings());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn font_family_presets_persist_without_modifying_size_or_other_settings() {
        let directory = test_directory("font-family");
        let mut service = SettingsService::load(&directory);
        service.set_terminal_font_size(19).unwrap();
        service.set_theme(ThemePreference::Dark).unwrap();
        let original = service.get();
        for family in [
            FontFamilyPreference::Default,
            FontFamilyPreference::JetBrainsMono,
            FontFamilyPreference::CascadiaMono,
            FontFamilyPreference::CascadiaCode,
            FontFamilyPreference::Consolas,
            FontFamilyPreference::CourierNew,
            FontFamilyPreference::LucidaConsole,
            FontFamilyPreference::FiraCode,
            FontFamilyPreference::SourceCodePro,
        ] {
            let mut expected = original.clone();
            expected.font_family = family;
            assert_eq!(service.set_font_family(family).unwrap(), expected);
            assert_eq!(SettingsService::load(&directory).get(), expected);
        }
        let mut wire = serde_json::to_value(service.get()).unwrap();
        wire["fontFamily"] = serde_json::json!("unsupported");
        assert!(serde_json::from_value::<AppSettings>(wire).is_err());
        assert_eq!(
            serde_json::to_value(FontFamilyPreference::JetBrainsMono).unwrap(),
            serde_json::json!("jetBrainsMono")
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn terminal_font_size_validates_and_persists_without_changing_other_settings() {
        let directory = test_directory("terminal-font-size");
        let mut service = SettingsService::load(&directory);
        let original = service.get();
        for size in [8, 13, 32] {
            let mut expected = original.clone();
            expected.terminal_font_size = size;
            assert_eq!(service.set_terminal_font_size(size).unwrap(), expected);
            assert_eq!(SettingsService::load(&directory).get(), expected);
        }
        let saved = service.get();
        for size in [0, 7, 33, 255] {
            assert!(service.set_terminal_font_size(size).is_err());
            assert_eq!(service.get(), saved);
        }
        assert_eq!(SettingsService::load(&directory).get(), saved);
        // A malformed new field must not silently become an unsafe font size.
        for value in [
            serde_json::json!(12.5),
            serde_json::json!(-1),
            serde_json::json!("16"),
        ] {
            let mut wire = serde_json::to_value(&saved).unwrap();
            wire["terminalFontSize"] = value;
            assert!(serde_json::from_value::<AppSettings>(wire).is_err());
        }
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn rolls_back_memory_when_persistence_fails() {
        let directory = test_directory("settings-rollback");
        let mut service = SettingsService::load(&directory);
        let blocked_path = directory.join("blocked-temp");
        fs::create_dir_all(&blocked_path).expect("无法创建阻断目录");
        service.temp_path = blocked_path;

        assert!(service.set_language(Language::EnUs).is_err());
        assert!(service.set_terminal_font_size(16).is_err());
        assert!(service
            .set_font_family(FontFamilyPreference::JetBrainsMono)
            .is_err());
        assert_eq!(service.get(), default_settings());
        assert!(service.update_log_settings(true).is_err());
        assert!(!service.get().record_mcp_tool_inputs);
        assert!(service
            .set_proxy_address("http://127.0.0.1:7890".into())
            .is_err());
        assert_eq!(service.get().proxy_address, "");
        assert!(!service.get().proxy_enabled);
        assert!(service
            .set_proxy_settings(false, "待填写地址".into())
            .is_err());
        assert_eq!(service.get(), default_settings());
        let _ = fs::remove_dir_all(directory);
    }
}

#[cfg(test)]
mod observer_tests {
    use super::*;
    #[derive(Default)]
    struct Observer(std::sync::Mutex<Vec<ThemePreference>>);
    impl ThemeObserver for Observer {
        fn theme_changed(&self, theme: ThemePreference) {
            self.0.lock().unwrap().push(theme);
        }
    }
    #[test]
    fn platform_theme_changes_only_after_a_successful_save() {
        let directory =
            std::env::temp_dir().join(format!("fstty-theme-observer-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let observer = Arc::new(Observer::default());
        let mut service = SettingsService::load_with_theme_observer(&directory, observer.clone());
        service.set_theme(ThemePreference::Dark).unwrap();
        fs::create_dir(&service.temp_path).unwrap();
        assert!(service.set_theme(ThemePreference::Mint).is_err());
        assert_eq!(service.get().theme, ThemePreference::Dark);
        assert_eq!(
            *observer.0.lock().unwrap(),
            vec![ThemePreference::System, ThemePreference::Dark]
        );
        assert!(directory.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn stdio_constructor_leaves_primary_backup_and_temporary_files_untouched() {
        let directory =
            std::env::temp_dir().join(format!("fstty-readonly-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let mut service = SettingsService::load(&directory);
        service.update_mcp_transport(true, false, 37653).unwrap();
        fs::write(directory.join(STORE_BACKUP_FILE), b"backup sentinel").unwrap();
        fs::write(directory.join(STORE_TEMP_FILE), b"temporary sentinel").unwrap();
        let files = [STORE_FILE, STORE_BACKUP_FILE, STORE_TEMP_FILE];
        let before = files.map(|name| fs::read(directory.join(name)).unwrap());
        assert!(
            SettingsService::load_for_stdio(&directory)
                .unwrap()
                .get()
                .mcp_enabled
        );
        assert_eq!(
            before,
            files.map(|name| fs::read(directory.join(name)).unwrap())
        );
        fs::write(directory.join(STORE_FILE), b"broken").unwrap();
        assert!(SettingsService::load_for_stdio(&directory).is_err());
        assert!(directory.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(directory).unwrap();
    }
}
