use crate::config::ConfigStore;
use crate::http_server::{bind_server, run_server, HttpContext};
use crate::logging::EventLogger;
use crate::model::{AppState, ServiceStatus};
use crate::printers::enumerate_printers;
use crate::printing::PrintCoordinator;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_http::Server;

#[derive(Clone, Copy)]
pub enum RuntimeCommand {
    RefreshPrinters,
    Shutdown,
}

pub struct AppRuntime {
    pub state: Arc<AppState>,
    pub config: ConfigStore,
    pub logger: EventLogger,
    pub printing: PrintCoordinator,
    command_tx: Sender<RuntimeCommand>,
    server: Option<Arc<Server>>,
    handles: Vec<JoinHandle<()>>,
}

impl AppRuntime {
    pub fn start() -> anyhow::Result<Self> {
        let state = Arc::new(AppState::default());
        let config = ConfigStore::load()?;
        let current_config = config.get();
        let logger = EventLogger::new(state.clone(), current_config.log_retention_days);
        let printing = PrintCoordinator::new(current_config.max_parallel_printers);
        let (command_tx, command_rx) = unbounded();
        let mut handles = Vec::new();

        logger.info(
            "APP",
            format!(
                "{} v{} 正在启动",
                crate::model::APP_NAME,
                env!("CARGO_PKG_VERSION")
            ),
        );
        if let Err(error) = printing.engine_status() {
            logger.error("PDF", error.to_string(), None);
        } else {
            logger.success("PDF", "PDFium 渲染引擎已加载", None);
        }

        handles.push(spawn_printer_monitor(
            state.clone(),
            logger.clone(),
            command_rx,
        ));

        let server = match bind_server() {
            Ok(server) => {
                state.set_service_status(ServiceStatus::Running, None);
                let context = HttpContext {
                    state: state.clone(),
                    config: config.clone(),
                    logger: logger.clone(),
                    printing: printing.clone(),
                };
                let worker_server = server.clone();
                handles.push(
                    thread::Builder::new()
                        .name("http-server".to_owned())
                        .spawn(move || run_server(worker_server, context))?,
                );
                Some(server)
            }
            Err(message) => {
                state.set_service_status(ServiceStatus::PortConflict, Some(message.clone()));
                logger.error("HTTP", message, None);
                None
            }
        };

        Ok(Self {
            state,
            config,
            logger,
            printing,
            command_tx,
            server,
            handles,
        })
    }

    pub fn command_sender(&self) -> Sender<RuntimeCommand> {
        self.command_tx.clone()
    }

    pub fn shutdown(&mut self) {
        if self.state.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        self.logger.info("APP", "正在退出，关闭本地打印端口");
        let _ = self.command_tx.send(RuntimeCommand::Shutdown);
        if let Some(server) = &self.server {
            server.unblock();
        }
        while let Some(handle) = self.handles.pop() {
            let _ = handle.join();
        }
        self.server.take();
        wait_for_port_release();
        self.state.set_service_status(ServiceStatus::Stopped, None);
    }
}

impl Drop for AppRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_printer_monitor(
    state: Arc<AppState>,
    logger: EventLogger,
    commands: Receiver<RuntimeCommand>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("printer-monitor".to_owned())
        .spawn(move || {
            refresh_snapshot(&state, &logger);
            while !state.is_shutting_down() {
                match commands.recv_timeout(Duration::from_secs(8)) {
                    Ok(RuntimeCommand::RefreshPrinters)
                    | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        refresh_snapshot(&state, &logger);
                    }
                    Ok(RuntimeCommand::Shutdown) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("create printer monitor")
}

fn refresh_snapshot(state: &AppState, logger: &EventLogger) {
    state.begin_printer_refresh();
    match enumerate_printers() {
        Ok(printers) => {
            let count = state.complete_printer_refresh(printers);
            logger.info("PRINTER", format!("已刷新打印机列表，共 {count} 台"));
        }
        Err(error) => {
            let message = format!("{error:#}");
            state.fail_printer_refresh(message.clone());
            logger.error("PRINTER", format!("刷新打印机失败：{message}"), None);
        }
    }
}

fn wait_for_port_release() {
    use std::net::{SocketAddr, TcpStream};

    let address: SocketAddr = "127.0.0.1:19528".parse().expect("fixed service address");
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&address, Duration::from_millis(40)).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::AppRuntime;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    #[test]
    fn service_uses_fixed_port_and_releases_it_on_shutdown() {
        let temp = tempfile::tempdir().expect("temporary appdata");
        let previous = std::env::var_os("APPDATA");
        std::env::set_var("APPDATA", temp.path());

        let mut runtime = AppRuntime::start().expect("start runtime");
        let address: SocketAddr = "127.0.0.1:19528".parse().unwrap();
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
            .expect("service must bind fixed port");
        stream
            .write_all(
                b"GET /api/printers HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("application/json"));
        drop(stream);

        runtime.shutdown();
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_err());

        if let Some(value) = previous {
            std::env::set_var("APPDATA", value);
        } else {
            std::env::remove_var("APPDATA");
        }
    }
}
