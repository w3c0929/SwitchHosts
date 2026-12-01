//! `internal/config.json` reader/writer.
//!
//! `AppConfig` mirrors `ConfigsType` in
//! `src/common/default_configs.ts`. The front-end adapter layer sees it
//! as a flat object so existing renderer code keeps working; the
//! `format` / `schemaVersion` envelope metadata is injected at the I/O
//! boundary and stripped on the way out.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::atomic::atomic_write;
use super::error::StorageError;

pub const CONFIG_FORMAT: &str = "switchhosts-config";
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
const MAX_PROXY_PORT: u32 = 65535;

/// User-facing config. Field names match ConfigsType in TypeScript, so a
/// round-trip through `serde_json::Value` preserves renderer contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    // UI
    pub left_panel_show: bool,
    pub left_panel_width: u32,
    pub right_panel_show: bool,
    pub right_panel_width: u32,
    pub use_system_window_frame: bool,

    // preferences
    pub write_mode: String, // "overwrite" | "append" | ""
    pub history_limit: u32,
    /// 是否记录系统 hosts 历史版本。关闭后应用 hosts 不再写历史。
    pub history_enabled: bool,
    pub locale: Option<String>,
    pub theme: String, // "light" | "dark" | "system"
    pub choice_mode: u8,
    pub show_title_on_tray: bool,
    pub launch_at_login: bool,
    pub hide_at_launch: bool,
    pub send_usage_data: bool,
    pub cmd_after_hosts_apply: String,
    pub remove_duplicate_records: bool,
    pub hide_dock_icon: bool,
    pub multi_chose_folder_switch_all: bool,
    pub tray_mini_window: bool,
    pub lightweight_mode: bool,
    pub quit_on_close: bool,
    /// 点击左侧方案列表项时是否自动滚动到该项。默认 false（不滚动）。
    pub list_scroll_on_click: bool,
    /// 预编分屏：编辑区是否在左侧。默认 false（左预览 / 右编辑）。
    pub md_split_edit_left: bool,
    /// 预编分屏：编辑区与预览区是否同步滚动。默认 true。
    pub md_split_sync_scroll: bool,
    /// Markdown 条目的查看模式："preview"（默认）| "preview-edit" | "source"，
    /// 记住上次选择。
    pub md_view_mode: String,

    // find window
    pub find_is_regexp: bool,
    pub find_is_ignore_case: bool,
    pub find_result_column_widths: Vec<u32>,

    // proxy
    pub use_proxy: bool,
    pub proxy_protocol: String, // "http" | "https" | "socks5"
    pub proxy_host: String,
    pub proxy_port: u32,

    // remote hosts refresh
    pub refresh_remote_hosts_on_startup: bool,

    // http api
    pub http_api_on: bool,
    pub http_api_only_local: bool,
    /// HTTP API 监听端口。0 或非法值在 normalize 中回退为默认端口。
    pub http_api_port: u16,

    // update
    pub auto_check_update: bool,

    // global webhooks — shared across all schemes
    // key = channel name (wecom / dingtalk / other), value = URL list
    pub notify_webhooks: serde_json::Map<String, Value>,
    // dingtalk signing secrets, indexed parallel to the dingtalk webhook list
    pub notify_webhook_secrets: serde_json::Map<String, Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            left_panel_show: true,
            left_panel_width: 270,
            right_panel_show: false,
            right_panel_width: 240,
            use_system_window_frame: false,

            write_mode: "append".to_string(),
            history_limit: 50,
            history_enabled: true,
            locale: None,
            theme: "system".to_string(),
            choice_mode: 2,
            show_title_on_tray: false,
            launch_at_login: false,
            hide_at_launch: false,
            send_usage_data: false,
            cmd_after_hosts_apply: String::new(),
            remove_duplicate_records: false,
            hide_dock_icon: false,
            multi_chose_folder_switch_all: false,
            tray_mini_window: true,
            lightweight_mode: false,
            quit_on_close: false,
            list_scroll_on_click: false,
            md_split_edit_left: false,
            md_split_sync_scroll: true,
            md_view_mode: "preview".to_string(),

            find_is_regexp: false,
            find_is_ignore_case: false,
            find_result_column_widths: Vec::new(),

            use_proxy: false,
            proxy_protocol: "http".to_string(),
            proxy_host: String::new(),
            proxy_port: 0,

            refresh_remote_hosts_on_startup: false,

            http_api_on: false,
            http_api_only_local: true,
            http_api_port: crate::http_api::HTTP_API_PORT,

            auto_check_update: true,

            notify_webhooks: serde_json::Map::new(),
            notify_webhook_secrets: serde_json::Map::new(),
        }
    }
}

impl AppConfig {
    fn normalize(&mut self) {
        if !matches!(self.theme.as_str(), "light" | "dark" | "system") {
            self.theme = "system".to_string();
        }
        if !matches!(self.proxy_protocol.as_str(), "http" | "https" | "socks5") {
            self.proxy_protocol = "http".to_string();
        }
        if !matches!(
            self.md_view_mode.as_str(),
            "preview" | "preview-edit" | "source"
        ) {
            self.md_view_mode = "preview".to_string();
        }
        if self.http_api_port == 0 {
            self.http_api_port = crate::http_api::HTTP_API_PORT;
        }
        if self.proxy_port > MAX_PROXY_PORT {
            self.proxy_port = MAX_PROXY_PORT;
        }
        if !self.find_result_column_widths.is_empty() {
            if self.find_result_column_widths.len() != 3 {
                self.find_result_column_widths.clear();
            } else {
                for width in &mut self.find_result_column_widths {
                    *width = (*width).max(60);
                }
            }
        }
    }

    /// Load `internal/config.json`.
    ///
    /// - Missing file → default config in memory, no write.
    /// - Unreadable / unparsable file → default config in memory, log a
    ///   warning, and defer any overwrite until the user triggers a real
    ///   write. The corrupted file is left on disk for inspection.
    pub fn load(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<AppConfig>(&bytes) {
                Ok(mut cfg) => {
                    cfg.normalize();
                    cfg
                }
                Err(e) => {
                    log::warn!(
                        "config.json at {} failed to parse: {e}. Falling back to defaults in memory; the file will not be overwritten until the next explicit write.",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(e) => {
                log::warn!(
                    "config.json at {} unreadable: {e}. Falling back to defaults in memory.",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Save to disk with the format envelope, atomically.
    ///
    /// Writes a sibling `.tmp` file first, then renames it over the
    /// destination. Consistent with the "last successful rename wins"
    /// recovery strategy in the storage plan.
    pub fn save(&self, path: &Path) -> Result<(), StorageError> {
        let mut value = serde_json::to_value(self)
            .map_err(|e| StorageError::serialize(path.display().to_string(), e))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("format".into(), json!(CONFIG_FORMAT));
            obj.insert("schemaVersion".into(), json!(CONFIG_SCHEMA_VERSION));
        }

        let json = serde_json::to_vec_pretty(&value)
            .map_err(|e| StorageError::serialize(path.display().to_string(), e))?;

        atomic_write(path, &json)
    }

    /// Return the flat `Value` view the front-end adapter expects from
    /// `config_all`. Strips the format envelope.
    pub fn to_flat_value(&self) -> Value {
        serde_json::to_value(self).expect("AppConfig serializes infallibly")
    }

    /// Look up a single key by its front-end name. Returns `None` when
    /// the key is not recognized.
    pub fn get_key(&self, key: &str) -> Option<Value> {
        let v = self.to_flat_value();
        v.as_object().and_then(|obj| obj.get(key).cloned())
    }

    /// Apply a partial update. Unknown keys return an error so stray
    /// call sites don't silently no-op during migration.
    pub fn apply_partial(&mut self, patch: &Value) -> Result<(), StorageError> {
        let patch_obj = patch
            .as_object()
            .ok_or_else(|| StorageError::InvalidConfigValue {
                key: "<patch>".into(),
                reason: "expected a JSON object".into(),
            })?;

        let mut merged = self.to_flat_value();
        let merged_obj = merged
            .as_object_mut()
            .expect("AppConfig serializes to an object");

        for (k, v) in patch_obj {
            if !merged_obj.contains_key(k) {
                return Err(StorageError::UnknownConfigKey { key: k.clone() });
            }
            merged_obj.insert(k.clone(), v.clone());
        }

        let mut next: AppConfig =
            serde_json::from_value(merged).map_err(|e| StorageError::InvalidConfigValue {
                key: "<patch>".into(),
                reason: e.to_string(),
            })?;
        next.normalize();
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_normalizes_invalid_theme_to_system() {
        let path = std::env::temp_dir().join(format!(
            "switchhosts-config-test-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, r#"{ "theme": "sepia" }"#).unwrap();

        let cfg = AppConfig::load(&path);
        let _ = std::fs::remove_file(path);

        assert_eq!(cfg.theme, "system");
    }

    #[test]
    fn load_defaults_missing_launch_at_login_to_false() {
        let path = std::env::temp_dir().join(format!(
            "switchhosts-config-test-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, r#"{ "theme": "dark" }"#).unwrap();

        let cfg = AppConfig::load(&path);
        let _ = std::fs::remove_file(path);

        assert!(!cfg.launch_at_login);
    }

    #[test]
    fn apply_partial_accepts_launch_at_login() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "launch_at_login": true }))
            .unwrap();

        assert!(cfg.launch_at_login);
    }

    #[test]
    fn defaults_lightweight_mode_to_false() {
        let cfg = AppConfig::default();

        assert!(!cfg.lightweight_mode);
    }

    #[test]
    fn apply_partial_accepts_lightweight_mode() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "lightweight_mode": true }))
            .unwrap();

        assert!(cfg.lightweight_mode);
    }

    #[test]
    fn defaults_quit_on_close_to_false() {
        let cfg = AppConfig::default();

        assert!(!cfg.quit_on_close);
    }

    #[test]
    fn apply_partial_accepts_quit_on_close() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "quit_on_close": true }))
            .unwrap();

        assert!(cfg.quit_on_close);
    }

    #[test]
    fn defaults_http_api_port_and_normalizes_zero() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.http_api_port, crate::http_api::HTTP_API_PORT);

        let mut cfg = AppConfig::default();
        cfg.apply_partial(&json!({ "http_api_port": 0 })).unwrap();
        assert_eq!(cfg.http_api_port, crate::http_api::HTTP_API_PORT);

        cfg.apply_partial(&json!({ "http_api_port": 8080 })).unwrap();
        assert_eq!(cfg.http_api_port, 8080);
    }

    #[test]
    fn defaults_split_prefs_to_preview_left_and_sync_on() {
        let cfg = AppConfig::default();

        assert!(!cfg.md_split_edit_left);
        assert!(cfg.md_split_sync_scroll);
    }

    #[test]
    fn apply_partial_accepts_split_prefs() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({
            "md_split_edit_left": true,
            "md_split_sync_scroll": false,
        }))
        .unwrap();

        assert!(cfg.md_split_edit_left);
        assert!(!cfg.md_split_sync_scroll);
    }

    #[test]
    fn defaults_md_view_mode_to_preview() {
        let cfg = AppConfig::default();

        assert_eq!(cfg.md_view_mode, "preview");
    }

    #[test]
    fn apply_partial_accepts_md_view_mode() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "md_view_mode": "source" }))
            .unwrap();

        assert_eq!(cfg.md_view_mode, "source");
    }

    #[test]
    fn apply_partial_accepts_preview_edit_mode() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "md_view_mode": "preview-edit" }))
            .unwrap();

        assert_eq!(cfg.md_view_mode, "preview-edit");
    }

    #[test]
    fn md_view_mode_normalizes_unknown_values_to_preview() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "md_view_mode": "bogus" }))
            .unwrap();

        assert_eq!(cfg.md_view_mode, "preview");
    }

    #[test]
    fn defaults_list_scroll_on_click_to_false() {
        // 默认关闭 = 点击列表不自动滚动（保持列表位置不变）。
        let cfg = AppConfig::default();

        assert!(!cfg.list_scroll_on_click);
    }

    #[test]
    fn apply_partial_accepts_list_scroll_on_click() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "list_scroll_on_click": true }))
            .unwrap();

        assert!(cfg.list_scroll_on_click);
    }

    #[test]
    fn defaults_refresh_remote_hosts_on_startup_to_false() {
        let cfg = AppConfig::default();

        assert!(!cfg.refresh_remote_hosts_on_startup);
    }

    #[test]
    fn apply_partial_accepts_refresh_remote_hosts_on_startup() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "refresh_remote_hosts_on_startup": true }))
            .unwrap();

        assert!(cfg.refresh_remote_hosts_on_startup);
    }

    #[test]
    fn defaults_auto_check_update_to_true() {
        let cfg = AppConfig::default();

        assert!(cfg.auto_check_update);
    }

    #[test]
    fn load_ignores_legacy_auto_download_update() {
        let path = std::env::temp_dir().join(format!(
            "switchhosts-config-test-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            r#"{ "theme": "dark", "auto_download_update": false }"#,
        )
        .unwrap();

        let cfg = AppConfig::load(&path);
        let _ = std::fs::remove_file(path);

        assert_eq!(cfg.theme, "dark");
        assert!(cfg.auto_check_update);
    }

    #[test]
    fn apply_partial_accepts_auto_check_update() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "auto_check_update": false }))
            .unwrap();

        assert!(!cfg.auto_check_update);
    }

    #[test]
    fn apply_partial_normalizes_invalid_theme_to_system() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "theme": "sepia" })).unwrap();

        assert_eq!(cfg.theme, "system");
    }

    #[test]
    fn apply_partial_accepts_socks5_proxy_protocol() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "proxy_protocol": "socks5" }))
            .unwrap();

        assert_eq!(cfg.proxy_protocol, "socks5");
    }

    #[test]
    fn apply_partial_normalizes_invalid_proxy_protocol_to_http() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "proxy_protocol": "ftp" }))
            .unwrap();

        assert_eq!(cfg.proxy_protocol, "http");
    }

    #[test]
    fn apply_partial_clamps_proxy_port_to_valid_range() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "proxy_port": 99999 })).unwrap();

        assert_eq!(cfg.proxy_port, MAX_PROXY_PORT);
    }

    #[test]
    fn apply_partial_normalizes_find_result_column_widths() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "find_result_column_widths": [20, 80, 40] }))
            .unwrap();

        assert_eq!(cfg.find_result_column_widths, vec![60, 80, 60]);
    }

    #[test]
    fn apply_partial_clears_malformed_find_result_column_widths() {
        let mut cfg = AppConfig::default();

        cfg.apply_partial(&json!({ "find_result_column_widths": [120, 80] }))
            .unwrap();

        assert!(cfg.find_result_column_widths.is_empty());
    }
}
