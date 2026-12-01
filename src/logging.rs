use crate::config::logs_dir;
use crate::model::{AppState, LogEntry, LogLevel};
use chrono::{Duration as ChronoDuration, Local, NaiveDate};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;

#[derive(Clone)]
pub struct EventLogger {
    state: Arc<AppState>,
    retention_days: i64,
}

impl EventLogger {
    pub fn new(state: Arc<AppState>, retention_days: i64) -> Self {
        let logger = Self {
            state,
            retention_days,
        };
        logger.cleanup_old_logs();
        logger
    }

    pub fn info(&self, target: &str, message: impl Into<String>) {
        self.push(LogLevel::Info, target, message.into(), None);
    }

    pub fn success(&self, target: &str, message: impl Into<String>, job_id: Option<&str>) {
        self.push(
            LogLevel::Success,
            target,
            message.into(),
            job_id.map(str::to_owned),
        );
    }

    pub fn warn(&self, target: &str, message: impl Into<String>, job_id: Option<&str>) {
        self.push(
            LogLevel::Warn,
            target,
            message.into(),
            job_id.map(str::to_owned),
        );
    }

    pub fn error(&self, target: &str, message: impl Into<String>, job_id: Option<&str>) {
        self.push(
            LogLevel::Error,
            target,
            message.into(),
            job_id.map(str::to_owned),
        );
    }

    fn push(&self, level: LogLevel, target: &str, message: String, job_id: Option<String>) {
        let entry = LogEntry {
            time: Local::now(),
            level,
            target: target.to_owned(),
            message,
            job_id,
        };

        if let Ok(mut logs) = self.state.logs.write() {
            if logs.len() >= 1000 {
                logs.pop_back();
            }
            logs.push_front(entry.clone());
        }

        let _ = self.write_file(&entry);
    }

    fn write_file(&self, entry: &LogEntry) -> std::io::Result<()> {
        let dir = logs_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.log", entry.time.format("%Y-%m-%d")));
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let job = entry
            .job_id
            .as_deref()
            .map(|value| format!(" [job={value}]"))
            .unwrap_or_default();
        writeln!(
            file,
            "{} {:<5} [{}]{} {}",
            entry.time.format("%Y-%m-%d %H:%M:%S%.3f"),
            entry.level.label(),
            entry.target,
            job,
            entry.message.replace(['\r', '\n'], " ")
        )
    }

    fn cleanup_old_logs(&self) {
        let dir = logs_dir();
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let cutoff = Local::now().date_naive() - ChronoDuration::days(self.retention_days);
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            if let Ok(date) = NaiveDate::parse_from_str(stem, "%Y-%m-%d") {
                if date < cutoff {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}
