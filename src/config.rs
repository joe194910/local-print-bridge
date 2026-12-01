use crate::model::APP_NAME;
use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub allowed_origins: Vec<String>,
    pub max_download_mb: u64,
    pub connect_timeout_secs: u64,
    pub download_timeout_secs: u64,
    pub download_retries: u32,
    pub retry_delay_ms: u64,
    pub max_parallel_printers: usize,
    pub log_retention_days: i64,
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub render_dpi: u32,
    pub update_manifest_url: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            allowed_origins: vec![
                "http://localhost:8080".to_owned(),
                "http://127.0.0.1:8080".to_owned(),
                "http://localhost:5173".to_owned(),
                "http://127.0.0.1:5173".to_owned(),
            ],
            max_download_mb: 100,
            connect_timeout_secs: 5,
            download_timeout_secs: 18,
            download_retries: 3,
            retry_delay_ms: 800,
            max_parallel_printers: 4,
            log_retention_days: 14,
            start_with_windows: false,
            start_minimized: false,
            render_dpi: 300,
            update_manifest_url: String::new(),
        }
    }
}

impl AppConfig {
    pub fn validate(&mut self) {
        self.max_download_mb = self.max_download_mb.clamp(1, 500);
        self.connect_timeout_secs = self.connect_timeout_secs.clamp(1, 15);
        self.download_timeout_secs = self.download_timeout_secs.clamp(5, 24);
        self.download_retries = self.download_retries.clamp(1, 5);
        self.retry_delay_ms = self.retry_delay_ms.clamp(200, 3000);
        self.max_parallel_printers = self.max_parallel_printers.clamp(1, 8);
        self.log_retention_days = self.log_retention_days.clamp(1, 90);
        self.render_dpi = self.render_dpi.clamp(96, 600);
        self.update_manifest_url = self.update_manifest_url.trim().to_owned();
        self.allowed_origins
            .retain(|item| !item.trim().is_empty() && item.trim() != "*");
        self.allowed_origins.sort();
        self.allowed_origins.dedup();
    }
}

#[derive(Clone)]
pub struct ConfigStore {
    path: PathBuf,
    value: Arc<RwLock<AppConfig>>,
}

impl ConfigStore {
    pub fn load() -> Result<Self> {
        let path = app_data_dir().join("config.toml");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("创建配置目录失败")?;
        }

        let mut config = if path.exists() {
            let text = fs::read_to_string(&path).context("读取配置文件失败")?;
            toml::from_str(&text).context("解析配置文件失败")?
        } else {
            AppConfig::default()
        };
        config.validate();

        let store = Self {
            path,
            value: Arc::new(RwLock::new(config)),
        };
        if !store.path.exists() {
            store.save()?;
        }
        Ok(store)
    }

    pub fn get(&self) -> AppConfig {
        self.value.read().clone()
    }

    pub fn replace(&self, mut value: AppConfig) -> Result<()> {
        value.validate();
        *self.value.write() = value;
        self.save()
    }

    pub fn save(&self) -> Result<()> {
        let text = toml::to_string_pretty(&*self.value.read()).context("序列化配置失败")?;
        fs::write(&self.path, text).context("保存配置文件失败")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::temp_dir());
    base.join("LocalPrinterService")
}

pub fn logs_dir() -> PathBuf {
    app_data_dir().join("logs")
}

pub fn temp_dir() -> PathBuf {
    env::temp_dir().join("LocalPrinterService")
}

pub fn set_autostart(enabled: bool, minimized: bool) -> Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key_path = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let (key, _) = hkcu
        .create_subkey_with_flags(key_path, KEY_READ | KEY_WRITE)
        .context("打开 Windows 启动项失败")?;
    let value_name = "LocalPrinterService";

    if enabled {
        let exe = env::current_exe().context("获取程序路径失败")?;
        let suffix = if minimized { " --minimized" } else { "" };
        let command = format!("\"{}\"{}", exe.display(), suffix);
        key.set_value(value_name, &command)
            .context("写入 Windows 启动项失败")?;
    } else {
        let _ = key.delete_value(value_name);
    }
    Ok(())
}

pub fn diagnostic_summary(config: &AppConfig, printer_count: usize, service: &str) -> String {
    format!(
        "{APP_NAME} v{}\n服务: {service}\n监听: 127.0.0.1:19528\n打印机: {printer_count}\n日志目录: {}\n配置文件: {}\n渲染 DPI: {}\n最大文件: {} MB\n",
        env!("CARGO_PKG_VERSION"),
        logs_dir().display(),
        app_data_dir().join("config.toml").display(),
        config.render_dpi,
        config.max_download_mb,
    )
}

#[cfg(test)]
mod tests {
    use super::AppConfig;

    #[test]
    fn config_rejects_wildcard_and_clamps_limits() {
        let mut config = AppConfig {
            allowed_origins: vec!["*".to_owned(), "https://erp.example.com".to_owned()],
            max_download_mb: 0,
            connect_timeout_secs: 99,
            download_timeout_secs: 1,
            download_retries: 99,
            retry_delay_ms: 1,
            max_parallel_printers: 99,
            log_retention_days: 0,
            start_with_windows: false,
            start_minimized: false,
            render_dpi: 10,
            update_manifest_url: String::new(),
        };
        config.validate();
        assert_eq!(config.allowed_origins, vec!["https://erp.example.com"]);
        assert_eq!(config.max_download_mb, 1);
        assert_eq!(config.connect_timeout_secs, 15);
        assert_eq!(config.download_timeout_secs, 5);
        assert_eq!(config.download_retries, 5);
        assert_eq!(config.render_dpi, 96);
    }
}
