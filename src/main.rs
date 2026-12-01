#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod download;
mod http_server;
mod logging;
mod model;
mod pdf;
mod printers;
mod printing;
mod runtime;
mod single_instance;
mod updater;

use app::PrinterApp;
use model::{APP_ID, APP_NAME, SERVICE_ADDR};
use runtime::AppRuntime;
use single_instance::{InstanceResult, SingleInstance};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const HEALTH_URL: &str = "http://127.0.0.1:19528/api/health";

fn main() -> anyhow::Result<()> {
    if updater::apply_update_if_requested()? {
        return Ok(());
    }
    let Some(instance) = acquire_startup_instance()? else {
        return Ok(());
    };
    updater::schedule_cache_cleanup();

    if std::env::var_os("WGPU_BACKEND").is_none() {
        // DX12 is preferred on Windows 10/11. Windows 7 must avoid loading the DX12 backend.
        std::env::set_var(
            "WGPU_BACKEND",
            if is_windows_7() { "gl" } else { "dx12,gl" },
        );
    }

    let minimized = std::env::args().any(|arg| arg == "--minimized");
    let force_glow = std::env::args().any(|arg| arg == "--renderer=glow");
    let renderer = if force_glow {
        eframe::Renderer::Glow
    } else {
        eframe::Renderer::Wgpu
    };

    let mut runtime = AppRuntime::start()?;
    let state = runtime.state.clone();
    let config = runtime.config.clone();
    let logger = runtime.logger.clone();
    let command_tx = runtime.command_sender();

    let options = eframe::NativeOptions {
        renderer,
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_icon(egui::IconData {
                rgba: include_bytes!("../assets/app-icon-64.rgba").to_vec(),
                width: 64,
                height: 64,
            })
            .with_inner_size([1060.0, 720.0])
            .with_min_inner_size([900.0, 620.0])
            .with_visible(!minimized),
        ..Default::default()
    };

    let result = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |creation| {
            Box::new(PrinterApp::new(
                creation, state, config, logger, command_tx, instance,
            ))
        }),
    );
    runtime.shutdown();
    result.map_err(|error| anyhow::anyhow!(error.to_string()))
}

fn acquire_startup_instance() -> anyhow::Result<Option<SingleInstance>> {
    match SingleInstance::acquire()? {
        InstanceResult::Primary(instance) => {
            if port_is_open() {
                let legacy_allowed = find_existing_app_process_id().is_some();
                if probe_existing_service_version(legacy_allowed).is_some() {
                    if !force_terminate_existing_service(true)? {
                        return Err(anyhow::anyhow!(
                            "检测到旧版本打印服务，但无法结束旧进程，请稍后重试"
                        ));
                    }
                    wait_for_port_release(Duration::from_secs(5))?;
                } else {
                    return Err(anyhow::anyhow!(
                        "端口 {SERVICE_ADDR} 已被其他程序占用，未结束任何进程"
                    ));
                }
            }
            Ok(Some(instance))
        }
        InstanceResult::AlreadyRunning(existing) => {
            let existing_version = probe_existing_service_version(true);
            if existing_version.as_deref() == Some(env!("CARGO_PKG_VERSION")) {
                existing.request_wake();
                return Ok(None);
            }

            existing.request_exit();
            drop(existing);

            if let Some(instance) = wait_for_primary(Duration::from_millis(1600))? {
                wait_for_port_release(Duration::from_secs(5))?;
                return Ok(Some(instance));
            }

            if !force_terminate_existing_service(existing_version.is_some())? {
                return Err(anyhow::anyhow!(
                    "旧版本打印服务没有响应，且无法确认可安全结束的旧进程"
                ));
            }

            let instance = wait_for_primary(Duration::from_secs(5))?.ok_or_else(|| {
                anyhow::anyhow!("旧版本打印服务已结束，但单实例锁尚未释放，请稍后重试")
            })?;
            wait_for_port_release(Duration::from_secs(5))?;
            Ok(Some(instance))
        }
    }
}

fn probe_existing_service_version(legacy_allowed: bool) -> Option<String> {
    let response = ureq::get(HEALTH_URL)
        .timeout(Duration::from_millis(900))
        .call()
        .ok()?;
    if response.status() != 200 {
        return None;
    }
    let body = response.into_string().ok()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    if value.get("code")?.as_u64()? != 200 {
        return None;
    }
    let data = value.get("data")?;
    if data.get("address")?.as_str()? != SERVICE_ADDR {
        return None;
    }
    match data.get("service").and_then(|value| value.as_str()) {
        Some(service) if service == APP_ID => {}
        Some(_) => return None,
        None if legacy_allowed => {}
        None => return None,
    }
    data.get("version")?.as_str().map(str::to_owned)
}

fn wait_for_primary(timeout: Duration) -> anyhow::Result<Option<SingleInstance>> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        match SingleInstance::acquire()? {
            InstanceResult::Primary(instance) => return Ok(Some(instance)),
            InstanceResult::AlreadyRunning(existing) => drop(existing),
        }
        thread::sleep(Duration::from_millis(80));
    }
    Ok(None)
}

fn wait_for_port_release(timeout: Duration) -> anyhow::Result<()> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if !port_is_open() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(80));
    }
    Err(anyhow::anyhow!(
        "旧版本已退出，但端口 {SERVICE_ADDR} 在等待时间内没有释放"
    ))
}

fn port_is_open() -> bool {
    let Ok(address) = SERVICE_ADDR.parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&address, Duration::from_millis(180)).is_ok()
}

fn force_terminate_existing_service(health_verified: bool) -> anyhow::Result<bool> {
    let window_pid = find_existing_app_process_id();
    let listener_pid = find_listener_process_id();
    let process_id = match (health_verified, window_pid, listener_pid) {
        (true, _, Some(pid)) => Some(pid),
        (_, Some(window), Some(listener)) if window == listener => Some(window),
        (_, Some(window), _) => Some(window),
        _ => None,
    };
    let Some(process_id) = process_id else {
        return Ok(false);
    };
    if process_id == unsafe { GetCurrentProcessId() } {
        return Ok(false);
    }

    let status = Command::new("taskkill")
        .args(["/PID", &process_id.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    Ok(status.success())
}

fn find_listener_process_id() -> Option<u32> {
    let output = Command::new("netstat")
        .args(["-ano", "-p", "tcp"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().find_map(|line| {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 5 || !columns[0].eq_ignore_ascii_case("TCP") {
            return None;
        }
        let local = columns[1];
        if local == SERVICE_ADDR || local.ends_with(":19528") {
            columns.last()?.parse::<u32>().ok()
        } else {
            None
        }
    })
}

struct WindowProcessSearch {
    process_id: u32,
}

unsafe extern "system" fn find_existing_app_window(window: HWND, data: LPARAM) -> BOOL {
    let search = &mut *(data as *mut WindowProcessSearch);
    let mut title = [0u16; 128];
    let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
    if length <= 0 || String::from_utf16_lossy(&title[..length as usize]) != APP_NAME {
        return 1;
    }
    let mut process_id = 0;
    GetWindowThreadProcessId(window, &mut process_id);
    if process_id != GetCurrentProcessId() {
        search.process_id = process_id;
        return 0;
    }
    1
}

fn find_existing_app_process_id() -> Option<u32> {
    let mut search = WindowProcessSearch { process_id: 0 };
    unsafe {
        EnumWindows(
            Some(find_existing_app_window),
            &mut search as *mut WindowProcessSearch as LPARAM,
        );
    }
    (search.process_id != 0).then_some(search.process_id)
}

fn is_windows_7() -> bool {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(key) = hklm.open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        KEY_READ | KEY_WOW64_64KEY,
    ) else {
        return false;
    };
    let version: String = key.get_value("CurrentVersion").unwrap_or_default();
    version == "6.1"
}
