use crate::config::app_data_dir;
use anyhow::{anyhow, Context, Result};
use crossbeam_channel::Sender;
use serde::Deserialize;
use std::cmp::Ordering;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};

pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/joe194910/local-print-bridge/releases/latest";
const MAX_UPDATE_BYTES: u64 = 200 * 1024 * 1024;
const UPDATE_USER_AGENT: &str = "LocalPrintBridge-Updater";

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub enum CheckResult {
    Current { latest_version: String },
    Available(ReleaseInfo),
}

#[derive(Clone, Debug)]
pub enum UpdateEvent {
    Checked(Result<CheckResult, String>),
    DownloadProgress { downloaded: u64, total: Option<u64> },
    Downloaded(Result<PathBuf, String>),
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

pub fn check_for_updates(sender: Sender<UpdateEvent>) {
    thread::spawn(move || {
        let result = fetch_latest_release()
            .and_then(|release| compare_release(release, env!("CARGO_PKG_VERSION")))
            .map_err(|error| error.to_string());
        let _ = sender.send(UpdateEvent::Checked(result));
    });
}

pub fn download_update(release: ReleaseInfo, sender: Sender<UpdateEvent>) {
    thread::spawn(move || {
        let result = download_release(&release, &sender).map_err(|error| error.to_string());
        let _ = sender.send(UpdateEvent::Downloaded(result));
    });
}

pub fn launch_update_helper(downloaded: &Path) -> Result<()> {
    let current = std::env::current_exe().context("无法获取当前程序路径")?;
    let process_id = std::process::id().to_string();
    Command::new(downloaded)
        .arg("--apply-update")
        .arg(&current)
        .arg(process_id)
        .spawn()
        .context("无法启动更新程序")?;
    Ok(())
}

pub fn apply_update_if_requested() -> Result<bool> {
    let args: Vec<_> = std::env::args_os().collect();
    let Some(index) = args.iter().position(|arg| arg == "--apply-update") else {
        return Ok(false);
    };
    if args.len() <= index + 2 {
        return Err(anyhow!("更新参数不完整"));
    }

    let target = PathBuf::from(&args[index + 1]);
    let old_process_id = args[index + 2]
        .to_string_lossy()
        .parse::<u32>()
        .context("更新进程编号无效")?;
    if !target.is_absolute() || target.extension().and_then(|value| value.to_str()) != Some("exe") {
        return Err(anyhow!("更新目标路径无效"));
    }

    wait_for_process_exit(old_process_id, Duration::from_secs(45))?;
    install_current_executable(&target)?;
    Command::new(&target)
        .spawn()
        .context("新版本已安装，但重新启动失败")?;
    Ok(true)
}

pub fn schedule_cache_cleanup() {
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(4));
        let _ = fs::remove_dir_all(updates_dir());
    });
}

fn fetch_latest_release() -> Result<GithubRelease> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(12))
        .redirects(3)
        .build();
    let response = agent
        .get(RELEASES_API_URL)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", UPDATE_USER_AGENT)
        .call()
        .map_err(|error| anyhow!("检查更新失败：{error}"))?;
    let body = response.into_string().context("无法读取更新信息")?;
    let release: GithubRelease = serde_json::from_str(&body).context("更新信息格式不正确")?;
    if release.draft || release.prerelease {
        return Err(anyhow!("最新发布版本不可用于自动更新"));
    }
    Ok(release)
}

fn compare_release(release: GithubRelease, current: &str) -> Result<CheckResult> {
    let latest_version = release.tag_name.trim_start_matches(['v', 'V']).to_owned();
    if compare_versions(&latest_version, current)? != Ordering::Greater {
        return Ok(CheckResult::Current { latest_version });
    }

    let asset = release
        .assets
        .into_iter()
        .filter(|asset| asset.name.to_ascii_lowercase().ends_with(".exe"))
        .max_by_key(|asset| {
            let name = asset.name.to_ascii_lowercase();
            usize::from(name.contains("localprintbridge")) * 2
                + usize::from(name.contains("local-print-bridge"))
        })
        .ok_or_else(|| anyhow!("新版本没有可下载的 Windows EXE"))?;
    if asset.size == 0 || asset.size > MAX_UPDATE_BYTES {
        return Err(anyhow!("新版本文件大小异常"));
    }
    if !asset
        .browser_download_url
        .starts_with("https://github.com/joe194910/local-print-bridge/")
    {
        return Err(anyhow!("新版本下载地址不是官方发布地址"));
    }

    Ok(CheckResult::Available(ReleaseInfo {
        version: latest_version,
        tag: release.tag_name,
        asset_name: asset.name,
        download_url: asset.browser_download_url,
        size: asset.size,
    }))
}

fn compare_versions(left: &str, right: &str) -> Result<Ordering> {
    let left = version_parts(left)?;
    let right = version_parts(right)?;
    let count = left.len().max(right.len());
    for index in 0..count {
        match left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0))
        {
            Ordering::Equal => {}
            ordering => return Ok(ordering),
        }
    }
    Ok(Ordering::Equal)
}

fn version_parts(value: &str) -> Result<Vec<u64>> {
    let core = value
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or_default();
    let parts = core
        .split('.')
        .map(|part| part.parse::<u64>().context("版本号格式不正确"))
        .collect::<Result<Vec<_>>>()?;
    if parts.is_empty() {
        return Err(anyhow!("版本号不能为空"));
    }
    Ok(parts)
}

fn download_release(release: &ReleaseInfo, sender: &Sender<UpdateEvent>) -> Result<PathBuf> {
    fs::create_dir_all(updates_dir()).context("无法创建更新目录")?;
    let file_name = Path::new(&release.asset_name)
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| value.to_ascii_lowercase().ends_with(".exe"))
        .ok_or_else(|| anyhow!("更新文件名无效"))?;
    let final_path = updates_dir().join(file_name);
    let partial_path = final_path.with_extension("exe.download");
    let _ = fs::remove_file(&partial_path);
    let _ = fs::remove_file(&final_path);

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(30))
        .redirects(5)
        .build();
    let response = agent
        .get(&release.download_url)
        .set("Accept", "application/octet-stream")
        .set("User-Agent", UPDATE_USER_AGENT)
        .call()
        .map_err(|error| anyhow!("下载新版本失败：{error}"))?;
    let response_length = response
        .header("Content-Length")
        .and_then(|value| value.parse::<u64>().ok());
    let expected = (release.size > 0)
        .then_some(release.size)
        .or(response_length);
    if expected.is_some_and(|size| size > MAX_UPDATE_BYTES) {
        return Err(anyhow!("新版本文件超过大小限制"));
    }

    let mut input = response.into_reader();
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&partial_path)
        .context("无法创建更新临时文件")?;
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();
    loop {
        let count = input.read(&mut buffer).context("读取更新文件失败")?;
        if count == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(count as u64);
        if downloaded > MAX_UPDATE_BYTES {
            let _ = fs::remove_file(&partial_path);
            return Err(anyhow!("新版本文件超过大小限制"));
        }
        output
            .write_all(&buffer[..count])
            .context("写入更新文件失败")?;
        if last_report.elapsed() >= Duration::from_millis(120) {
            let _ = sender.send(UpdateEvent::DownloadProgress {
                downloaded,
                total: expected,
            });
            last_report = Instant::now();
        }
    }
    output.flush().ok();
    drop(output);

    if downloaded == 0 || expected.is_some_and(|size| downloaded != size) {
        let _ = fs::remove_file(&partial_path);
        return Err(anyhow!("新版本下载不完整"));
    }
    let header = fs::read(&partial_path)
        .context("无法校验更新文件")?
        .into_iter()
        .take(2)
        .collect::<Vec<_>>();
    if header.as_slice() != b"MZ" {
        let _ = fs::remove_file(&partial_path);
        return Err(anyhow!("下载内容不是有效的 Windows 程序"));
    }
    fs::rename(&partial_path, &final_path).context("无法保存更新文件")?;
    let _ = sender.send(UpdateEvent::DownloadProgress {
        downloaded,
        total: Some(downloaded),
    });
    Ok(final_path)
}

fn updates_dir() -> PathBuf {
    app_data_dir().join("updates")
}

fn wait_for_process_exit(process_id: u32, timeout: Duration) -> Result<()> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, process_id) };
    if handle == 0 {
        return Ok(());
    }
    let wait_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    let result = unsafe { WaitForSingleObject(handle, wait_ms) };
    unsafe { CloseHandle(handle) };
    if result != WAIT_OBJECT_0 {
        return Err(anyhow!("旧版本未能在规定时间内退出"));
    }
    Ok(())
}

fn install_current_executable(target: &Path) -> Result<()> {
    let source = std::env::current_exe().context("无法获取更新程序路径")?;
    let parent = target.parent().ok_or_else(|| anyhow!("更新目标目录无效"))?;
    let backup = parent.join(".LocalPrintBridge.previous.exe");
    let _ = fs::remove_file(&backup);

    let started = Instant::now();
    loop {
        match fs::rename(target, &backup) {
            Ok(()) => break,
            Err(error) if started.elapsed() < Duration::from_secs(12) => {
                let _ = error;
                thread::sleep(Duration::from_millis(250));
            }
            Err(error) => return Err(error).context("无法替换正在运行的旧版本"),
        }
    }

    if let Err(error) = fs::copy(source, target) {
        let _ = fs::rename(&backup, target);
        return Err(error).context("复制新版本失败，已恢复旧版本");
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{compare_versions, version_parts};
    use std::cmp::Ordering;

    #[test]
    fn version_comparison_handles_v_prefix_and_missing_segments() {
        assert_eq!(
            compare_versions("v2.0.2", "2.0.1").unwrap(),
            Ordering::Greater
        );
        assert_eq!(compare_versions("2.0", "2.0.0").unwrap(), Ordering::Equal);
        assert_eq!(compare_versions("1.9.9", "2.0.0").unwrap(), Ordering::Less);
    }

    #[test]
    fn version_parser_ignores_release_suffix() {
        assert_eq!(version_parts("v2.1.0-beta.1").unwrap(), vec![2, 1, 0]);
    }
}
