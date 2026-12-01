use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub const SERVICE_ADDR: &str = "127.0.0.1:19528";
pub const APP_ID: &str = "local-printer-service";
pub const APP_NAME: &str = "本地打印服务";

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
    pub status: String,
    pub location: String,
    pub driver: String,
    pub port: String,
    pub status_flags: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PrinterRefreshStatus {
    pub revision: u64,
    pub last_checked_at: Option<DateTime<Local>>,
    pub last_success_at: Option<DateTime<Local>>,
    pub last_success_count: usize,
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceStatus {
    Starting,
    Running,
    PortConflict,
    Stopped,
    Error,
}

impl ServiceStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "启动中",
            Self::Running => "服务正常",
            Self::PortConflict => "端口被占用",
            Self::Stopped => "服务已停止",
            Self::Error => "服务异常",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Success => "OK",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub time: DateTime<Local>,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
    pub job_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Received,
    Downloading,
    Validating,
    Printing,
    Succeeded,
    Failed,
}

impl JobStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Received => "已接收",
            Self::Downloading => "下载中",
            Self::Validating => "校验中",
            Self::Printing => "提交中",
            Self::Succeeded => "已提交",
            Self::Failed => "失败",
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobRecord {
    pub id: String,
    pub received_at: DateTime<Local>,
    pub printer_name: String,
    pub source: String,
    pub status: JobStatus,
    pub page_count: Option<usize>,
    pub windows_job_id: Option<i32>,
    pub elapsed_ms: Option<u128>,
    pub message: String,
}

#[derive(Clone)]
pub struct AppState {
    pub service_status: Arc<RwLock<ServiceStatus>>,
    pub service_error: Arc<RwLock<Option<String>>>,
    pub printers: Arc<RwLock<Vec<PrinterInfo>>>,
    pub printer_refresh_status: Arc<RwLock<PrinterRefreshStatus>>,
    pub printer_refreshes_in_flight: Arc<AtomicU64>,
    pub logs: Arc<RwLock<VecDeque<LogEntry>>>,
    pub jobs: Arc<RwLock<VecDeque<JobRecord>>>,
    pub pending_origins: Arc<RwLock<HashSet<String>>>,
    pub shutdown: Arc<AtomicBool>,
    pub request_count: Arc<AtomicU64>,
    pub successful_jobs: Arc<AtomicU64>,
    pub failed_jobs: Arc<AtomicU64>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            service_status: Arc::new(RwLock::new(ServiceStatus::Starting)),
            service_error: Arc::new(RwLock::new(None)),
            printers: Arc::new(RwLock::new(Vec::new())),
            printer_refresh_status: Arc::new(RwLock::new(PrinterRefreshStatus::default())),
            printer_refreshes_in_flight: Arc::new(AtomicU64::new(0)),
            logs: Arc::new(RwLock::new(VecDeque::with_capacity(1000))),
            jobs: Arc::new(RwLock::new(VecDeque::with_capacity(300))),
            pending_origins: Arc::new(RwLock::new(HashSet::new())),
            shutdown: Arc::new(AtomicBool::new(false)),
            request_count: Arc::new(AtomicU64::new(0)),
            successful_jobs: Arc::new(AtomicU64::new(0)),
            failed_jobs: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl AppState {
    pub fn set_service_status(&self, status: ServiceStatus, error: Option<String>) {
        if let Ok(mut value) = self.service_status.write() {
            *value = status;
        }
        if let Ok(mut value) = self.service_error.write() {
            *value = error;
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    pub fn begin_printer_refresh(&self) {
        self.printer_refreshes_in_flight
            .fetch_add(1, Ordering::SeqCst);
    }

    pub fn complete_printer_refresh(&self, printers: Vec<PrinterInfo>) -> usize {
        let count = printers.len();
        if let Ok(mut snapshot) = self.printers.write() {
            *snapshot = printers;
        }
        if let Ok(mut status) = self.printer_refresh_status.write() {
            let now = Local::now();
            status.revision = status.revision.saturating_add(1);
            status.last_checked_at = Some(now);
            status.last_success_at = Some(now);
            status.last_success_count = count;
            status.last_error = None;
        }
        self.finish_printer_refresh();
        count
    }

    pub fn fail_printer_refresh(&self, error: String) {
        if let Ok(mut status) = self.printer_refresh_status.write() {
            status.revision = status.revision.saturating_add(1);
            status.last_checked_at = Some(Local::now());
            status.last_error = Some(error);
        }
        self.finish_printer_refresh();
    }

    fn finish_printer_refresh(&self) {
        let _ = self.printer_refreshes_in_flight.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |value| Some(value.saturating_sub(1)),
        );
    }

    pub fn push_job(&self, job: JobRecord) {
        if let Ok(mut jobs) = self.jobs.write() {
            if jobs.len() >= 300 {
                jobs.pop_back();
            }
            jobs.push_front(job);
        }
    }

    pub fn update_job<F>(&self, id: &str, update: F)
    where
        F: FnOnce(&mut JobRecord),
    {
        if let Ok(mut jobs) = self.jobs.write() {
            if let Some(job) = jobs.iter_mut().find(|item| item.id == id) {
                update(job);
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintRequest {
    pub printer_name: String,
    pub file_path_or_url: String,
}

#[derive(Debug, Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub code: i32,
    pub msg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintResponseData {
    pub job_id: String,
    pub windows_job_id: i32,
}
