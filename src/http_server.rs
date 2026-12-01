use crate::config::ConfigStore;
use crate::download::{acquire_pdf, sanitize_source};
use crate::logging::EventLogger;
use crate::model::{
    ApiResponse, AppState, JobRecord, JobStatus, PrintRequest, PrintResponseData, APP_ID,
    SERVICE_ADDR,
};
use crate::printers::{enumerate_printers, find_printer_exact, printer_is_unavailable};
use crate::printing::PrintCoordinator;
use chrono::Local;
use serde::Serialize;
use serde_json::json;
use std::io::Read;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use url::{Host, Url};
use uuid::Uuid;

const MAX_REQUEST_BODY: usize = 64 * 1024;

#[derive(Clone)]
pub struct HttpContext {
    pub state: Arc<AppState>,
    pub config: ConfigStore,
    pub logger: EventLogger,
    pub printing: PrintCoordinator,
}

pub fn bind_server() -> Result<Arc<Server>, String> {
    Server::http(SERVICE_ADDR)
        .map(Arc::new)
        .map_err(|error| format!("本地打印端口 19528 已被占用或无法绑定：{error}"))
}

pub fn run_server(server: Arc<Server>, context: HttpContext) {
    context
        .logger
        .success("HTTP", format!("服务已监听 http://{SERVICE_ADDR}"), None);
    while !context.state.is_shutting_down() {
        match server.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(request)) => {
                let worker_context = context.clone();
                thread::spawn(move || handle_request(request, worker_context));
            }
            Ok(None) => {}
            Err(error) => {
                if !context.state.is_shutting_down() {
                    context
                        .logger
                        .error("HTTP", format!("接收请求失败：{error}"), None);
                }
            }
        }
    }
    context.logger.info("HTTP", "本地 HTTP 服务已停止");
}

fn handle_request(mut request: Request, context: HttpContext) {
    context.state.request_count.fetch_add(1, Ordering::Relaxed);
    let started = Instant::now();
    let method = request.method().clone();
    let path = request
        .url()
        .split('?')
        .next()
        .unwrap_or(request.url())
        .to_owned();
    let origin = header_value(&request, "Origin");
    let config = context.config.get();

    if !origin_allowed(origin.as_deref(), &config.allowed_origins) {
        if let Some(origin) = origin.as_deref() {
            if let Ok(mut pending) = context.state.pending_origins.write() {
                pending.insert(origin.to_owned());
            }
        }
        context.logger.warn(
            "CORS",
            format!(
                "已拒绝非白名单来源：{}",
                origin.as_deref().unwrap_or("<empty>")
            ),
            None,
        );
        respond_json(
            request,
            StatusCode(403),
            &ApiResponse::<()> {
                code: 403,
                msg: "当前网页来源未获得本地打印权限，请在本地打印服务中允许该来源".to_owned(),
                data: None,
            },
            None,
        );
        return;
    }

    if method == Method::Options {
        respond_empty(request, StatusCode(204), origin.as_deref());
        return;
    }

    match (method, path.as_str()) {
        (Method::Get, "/api/printers") => {
            context.state.begin_printer_refresh();
            let printers = match enumerate_printers() {
                Ok(printers) => {
                    context.state.complete_printer_refresh(printers.clone());
                    printers
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    context.state.fail_printer_refresh(message.clone());
                    context
                        .logger
                        .error("PRINTER", format!("获取打印机列表失败：{message}"), None);
                    Vec::new()
                }
            };
            let names: Vec<String> = printers.into_iter().map(|item| item.name).collect();
            context.logger.info(
                "HTTP",
                format!(
                    "GET /api/printers -> {} 台打印机（{} ms）",
                    names.len(),
                    started.elapsed().as_millis()
                ),
            );
            respond_json(request, StatusCode(200), &names, origin.as_deref());
        }
        (Method::Get, "/api/health") => {
            let count = context
                .state
                .printers
                .read()
                .map(|value| value.len())
                .unwrap_or(0);
            respond_json(
                request,
                StatusCode(200),
                &json!({
                    "code": 200,
                    "msg": "服务正常",
                    "data": {
                        "service": APP_ID,
                        "version": env!("CARGO_PKG_VERSION"),
                        "address": SERVICE_ADDR,
                        "printerCount": count
                    }
                }),
                origin.as_deref(),
            );
        }
        (Method::Post, "/api/print") => {
            if request.body_length().unwrap_or(0) > MAX_REQUEST_BODY {
                respond_business_error(request, "请求内容过大", origin.as_deref());
                return;
            }
            let mut body = Vec::new();
            if let Err(error) = request
                .as_reader()
                .take((MAX_REQUEST_BODY + 1) as u64)
                .read_to_end(&mut body)
            {
                context
                    .logger
                    .error("HTTP", format!("读取打印请求失败：{error}"), None);
                respond_business_error(request, "无法读取打印请求", origin.as_deref());
                return;
            }
            if body.len() > MAX_REQUEST_BODY {
                respond_business_error(request, "请求内容过大", origin.as_deref());
                return;
            }
            let print_request: PrintRequest = match serde_json::from_slice(&body) {
                Ok(value) => value,
                Err(error) => {
                    context
                        .logger
                        .warn("HTTP", format!("打印请求 JSON 无效：{error}"), None);
                    respond_business_error(request, "打印请求格式不正确", origin.as_deref());
                    return;
                }
            };

            match process_print(&context, print_request) {
                Ok(data) => respond_json(
                    request,
                    StatusCode(200),
                    &ApiResponse {
                        code: 200,
                        msg: "打印任务已提交".to_owned(),
                        data: Some(data),
                    },
                    origin.as_deref(),
                ),
                Err(message) => respond_business_error(request, &message, origin.as_deref()),
            }
        }
        _ => respond_json(
            request,
            StatusCode(404),
            &ApiResponse::<()> {
                code: 404,
                msg: "接口不存在".to_owned(),
                data: None,
            },
            origin.as_deref(),
        ),
    }
}

fn process_print(
    context: &HttpContext,
    request: PrintRequest,
) -> Result<PrintResponseData, String> {
    let printer_name = request.printer_name.trim();
    let source = request.file_path_or_url.trim();
    if printer_name.is_empty() {
        return Err("打印机名称不能为空".to_owned());
    }
    if printer_name.chars().count() > 512 {
        return Err("打印机名称过长".to_owned());
    }
    if source.is_empty() {
        return Err("打印文件地址不能为空".to_owned());
    }
    if source.chars().count() > 8192 {
        return Err("打印文件地址过长".to_owned());
    }

    let job_id = Uuid::new_v4().simple().to_string();
    let safe_source = sanitize_source(source);
    let started = Instant::now();
    context.state.push_job(JobRecord {
        id: job_id.clone(),
        received_at: Local::now(),
        printer_name: printer_name.to_owned(),
        source: safe_source.clone(),
        status: JobStatus::Received,
        page_count: None,
        windows_job_id: None,
        elapsed_ms: None,
        message: "等待处理".to_owned(),
    });
    context.logger.info(
        "PRINT",
        format!("收到打印请求：printer={printer_name}, source={safe_source}"),
    );

    let result = (|| {
        let printer = find_printer_exact(printer_name).map_err(|error| error.to_string())?;
        if printer_is_unavailable(printer.status_flags) {
            return Err(format!("指定打印机当前不可用：{}", printer.status));
        }

        context.state.update_job(&job_id, |job| {
            job.status = JobStatus::Downloading;
            job.message = "正在获取 PDF 文件".to_owned();
        });
        let config = context.config.get();
        let pdf = acquire_pdf(source, &config).map_err(|error| error.to_string())?;
        context.logger.info(
            "DOWNLOAD",
            format!("PDF 已就绪，耗时 {} ms", pdf.download_ms),
        );

        context.state.update_job(&job_id, |job| {
            job.status = JobStatus::Validating;
            job.message = "正在校验并渲染 PDF".to_owned();
        });
        context.state.update_job(&job_id, |job| {
            job.status = JobStatus::Printing;
            job.message = "正在提交 Windows 打印队列".to_owned();
        });
        context
            .printing
            .print_pdf(pdf.path(), printer_name, config.render_dpi)
            .map_err(|error| error.to_string())
    })();

    match result {
        Ok(outcome) => {
            let elapsed = started.elapsed().as_millis();
            context
                .state
                .successful_jobs
                .fetch_add(1, Ordering::Relaxed);
            context.state.update_job(&job_id, |job| {
                job.status = JobStatus::Succeeded;
                job.page_count = Some(outcome.page_count);
                job.windows_job_id = Some(outcome.windows_job_id);
                job.elapsed_ms = Some(elapsed);
                job.message = "已进入 Windows 打印队列".to_owned();
            });
            context.logger.success(
                "PRINT",
                format!(
                    "打印任务已提交：printer={printer_name}, pages={}, windows_job_id={}, elapsed={} ms",
                    outcome.page_count, outcome.windows_job_id, elapsed
                ),
                Some(&job_id),
            );
            Ok(PrintResponseData {
                job_id,
                windows_job_id: outcome.windows_job_id,
            })
        }
        Err(message) => {
            let elapsed = started.elapsed().as_millis();
            context.state.failed_jobs.fetch_add(1, Ordering::Relaxed);
            context.state.update_job(&job_id, |job| {
                job.status = JobStatus::Failed;
                job.elapsed_ms = Some(elapsed);
                job.message = message.clone();
            });
            context.logger.error(
                "PRINT",
                format!("打印任务失败：{message}，耗时 {elapsed} ms"),
                Some(&job_id),
            );
            Err(message)
        }
    }
}

fn origin_allowed(origin: Option<&str>, allowed: &[String]) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if allowed.iter().any(|item| item == origin) {
        return true;
    }
    let Ok(url) = Url::parse(origin) else {
        return false;
    };
    match url.host() {
        Some(Host::Domain(host)) => host == "localhost" || host.ends_with(".localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn header_value(request: &Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str().to_owned())
}

fn respond_business_error(request: Request, message: &str, origin: Option<&str>) {
    respond_json(
        request,
        StatusCode(200),
        &ApiResponse::<()> {
            code: 500,
            msg: message.to_owned(),
            data: None,
        },
        origin,
    );
}

fn respond_json<T: Serialize>(
    request: Request,
    status: StatusCode,
    value: &T,
    origin: Option<&str>,
) {
    let body = serde_json::to_vec(value)
        .unwrap_or_else(|_| b"{\"code\":500,\"msg\":\"response error\"}".to_vec());
    let mut response = Response::from_data(body).with_status_code(status);
    response.add_header(header("Content-Type", "application/json; charset=utf-8"));
    add_cors_headers(&mut response, origin);
    let _ = request.respond(response);
}

fn respond_empty(request: Request, status: StatusCode, origin: Option<&str>) {
    let mut response = Response::empty(status);
    add_cors_headers(&mut response, origin);
    let _ = request.respond(response);
}

fn add_cors_headers<R: Read>(response: &mut Response<R>, origin: Option<&str>) {
    if let Some(origin) = origin {
        response.add_header(header("Access-Control-Allow-Origin", origin));
        response.add_header(header("Vary", "Origin"));
        response.add_header(header("Access-Control-Allow-Credentials", "true"));
    }
    response.add_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"));
    response.add_header(header(
        "Access-Control-Allow-Headers",
        "Authorization, Content-Type, X-Menu-Id, X-Page-Path",
    ));
    response.add_header(header("Access-Control-Max-Age", "600"));
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static HTTP header")
}

#[cfg(test)]
mod tests {
    use super::origin_allowed;

    #[test]
    fn cors_auto_allows_loopback_and_requires_exact_external_origin() {
        let allowed = vec!["https://erp.example.com".to_owned()];
        assert!(origin_allowed(Some("https://erp.example.com"), &allowed));
        assert!(origin_allowed(Some("http://localhost"), &allowed));
        assert!(origin_allowed(Some("http://localhost:8080"), &allowed));
        assert!(origin_allowed(Some("http://app.localhost:5173"), &allowed));
        assert!(origin_allowed(Some("http://127.0.0.1:3000"), &allowed));
        assert!(origin_allowed(Some("http://127.22.3.4"), &allowed));
        assert!(origin_allowed(Some("http://[::1]:3000"), &allowed));
        assert!(!origin_allowed(Some("https://evil.example.com"), &allowed));
        assert!(!origin_allowed(
            Some("http://localhost.example.com"),
            &allowed
        ));
        assert!(origin_allowed(None, &allowed));
    }
}
