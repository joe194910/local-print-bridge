use crate::config::{temp_dir, AppConfig};
use anyhow::{anyhow, Context, Result};
use percent_encoding::percent_decode_str;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;
use uuid::Uuid;

pub struct PdfSource {
    path: PathBuf,
    temporary: bool,
    pub download_ms: u128,
}

impl PdfSource {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PdfSource {
    fn drop(&mut self) {
        if self.temporary {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn acquire_pdf(source: &str, config: &AppConfig) -> Result<PdfSource> {
    let value = source.trim();
    if value.is_empty() {
        return Err(anyhow!("打印文件地址不能为空"));
    }

    if value.starts_with("http://") || value.starts_with("https://") {
        return download_pdf(value, config);
    }

    let path = PathBuf::from(value);
    validate_local_path(&path)?;
    if !path.is_file() {
        return Err(anyhow!("本地打印文件不存在"));
    }
    Ok(PdfSource {
        path,
        temporary: false,
        download_ms: 0,
    })
}

pub fn sanitize_source(source: &str) -> String {
    if let Ok(url) = Url::parse(source) {
        let name = url
            .path_segments()
            .and_then(|mut parts| parts.next_back())
            .filter(|value| !value.is_empty())
            .unwrap_or("file.pdf");
        let host = url.host_str().unwrap_or("unknown-host");
        let decoded_name = percent_decode_str(name).decode_utf8_lossy();
        return format!("{}://{host}/…/{decoded_name}", url.scheme());
    }
    let path = Path::new(source);
    path.file_name()
        .and_then(|value| value.to_str())
        .map(|name| format!("…\\{name}"))
        .unwrap_or_else(|| "本地文件".to_owned())
}

fn download_pdf(source: &str, config: &AppConfig) -> Result<PdfSource> {
    let url = Url::parse(source).context("打印文件 URL 格式不正确")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(anyhow!("仅支持 HTTP 或 HTTPS 文件地址"));
    }

    fs::create_dir_all(temp_dir()).context("创建打印临时目录失败")?;
    cleanup_stale_temp_files();

    let max_bytes = config.max_download_mb * 1024 * 1024;
    let started = Instant::now();
    let deadline = started + Duration::from_secs(18);
    let mut last_error = String::new();

    for attempt in 0..config.download_retries {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(500) {
            last_error = "下载总耗时已达到 18 秒上限".to_owned();
            break;
        }
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(config.connect_timeout_secs).min(remaining))
            .timeout_read(Duration::from_secs(config.download_timeout_secs).min(remaining))
            .timeout_write(Duration::from_secs(config.connect_timeout_secs).min(remaining))
            .redirects(5)
            .build();
        let temp_path = temp_dir().join(format!("{}.pdf", Uuid::new_v4()));
        match download_once(&agent, source, &temp_path, max_bytes) {
            Ok(()) => {
                return Ok(PdfSource {
                    path: temp_path,
                    temporary: true,
                    download_ms: started.elapsed().as_millis(),
                });
            }
            Err(error) => {
                last_error = error.to_string();
                let _ = fs::remove_file(&temp_path);
                if attempt + 1 < config.download_retries {
                    let delay = config.retry_delay_ms.saturating_mul((attempt + 1) as u64);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep(Duration::from_millis(delay).min(remaining));
                }
            }
        }
    }

    if last_error.contains("404") || last_error.contains("409") {
        Err(anyhow!("打印文件尚未准备完成：{last_error}"))
    } else {
        Err(anyhow!("打印文件下载失败：{last_error}"))
    }
}

fn download_once(agent: &ureq::Agent, url: &str, path: &Path, max_bytes: u64) -> Result<()> {
    let response = agent
        .get(url)
        .call()
        .map_err(|error| anyhow!(error.to_string()))?;
    if let Some(length) = response.header("Content-Length") {
        if let Ok(length) = length.parse::<u64>() {
            if length == 0 {
                return Err(anyhow!("远程文件长度为 0"));
            }
            if length > max_bytes {
                return Err(anyhow!("打印文件超过大小上限"));
            }
        }
    }

    let mut input = response.into_reader().take(max_bytes + 1);
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .context("创建打印临时文件失败")?;
    let copied = std::io::copy(&mut input, &mut output).context("写入打印临时文件失败")?;
    output.flush().ok();

    if copied == 0 {
        return Err(anyhow!("远程文件长度为 0"));
    }
    if copied > max_bytes {
        return Err(anyhow!("打印文件超过大小上限"));
    }
    Ok(())
}

fn validate_local_path(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(anyhow!("本地打印文件必须使用 Windows 绝对路径"));
    }
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(anyhow!("本地打印路径不能包含上级目录跳转"));
    }
    Ok(())
}

fn cleanup_stale_temp_files() {
    let Ok(entries) = fs::read_dir(temp_dir()) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(24 * 60 * 60))
        .unwrap_or(std::time::UNIX_EPOCH);
    for entry in entries.flatten() {
        let path = entry.path();
        let is_old = entry
            .metadata()
            .and_then(|value| value.modified())
            .map(|modified| modified < cutoff)
            .unwrap_or(false);
        if is_old {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_source;

    #[test]
    fn signed_url_is_redacted_in_logs() {
        let value = sanitize_source(
            "https://files.example.com/orders/送货单.pdf?accessKey=secret&signature=hidden",
        );
        assert!(value.contains("files.example.com"));
        assert!(value.contains("送货单.pdf"));
        assert!(!value.contains("secret"));
        assert!(!value.contains("signature"));
    }
}
