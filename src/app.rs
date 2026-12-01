use crate::config::{diagnostic_summary, logs_dir, set_autostart, AppConfig, ConfigStore};
use crate::logging::EventLogger;
use crate::model::{
    AppState, JobRecord, JobStatus, LogLevel, ServiceStatus, APP_NAME, SERVICE_ADDR,
};
use crate::runtime::RuntimeCommand;
use crate::single_instance::SingleInstance;
use crate::updater::{self, CheckResult, ReleaseInfo, UpdateEvent};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{
    self, Align, Color32, FontData, FontDefinitions, FontFamily, Frame, Layout, Margin, RichText,
    Rounding, Stroke, TextStyle, Vec2,
};
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, SetForegroundWindow, ShowWindowAsync,
    SW_RESTORE, SW_SHOW,
};

const BG: Color32 = Color32::from_rgb(246, 248, 251);
const PANEL: Color32 = Color32::from_rgb(255, 255, 255);
const SURFACE_ALT: Color32 = Color32::from_rgb(249, 250, 251);
const SIDEBAR: Color32 = Color32::from_rgb(16, 24, 40);
const SIDEBAR_ACTIVE: Color32 = Color32::from_rgb(29, 41, 57);
const PRIMARY: Color32 = Color32::from_rgb(21, 94, 239);
const GREEN: Color32 = Color32::from_rgb(6, 118, 71);
const ORANGE: Color32 = Color32::from_rgb(181, 71, 8);
const RED: Color32 = Color32::from_rgb(180, 35, 24);
const TEXT: Color32 = Color32::from_rgb(16, 24, 40);
const MUTED: Color32 = Color32::from_rgb(102, 112, 133);
const BORDER: Color32 = Color32::from_rgb(228, 231, 236);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Printers,
    Jobs,
    Logs,
    Settings,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Overview => "运行概览",
            Self::Printers => "打印机",
            Self::Jobs => "打印任务",
            Self::Logs => "请求日志",
            Self::Settings => "服务设置",
            Self::About => "关于与诊断",
        }
    }
}

struct TrayState {
    _icon: TrayIcon,
    show_id: MenuId,
    exit_id: MenuId,
}

#[derive(Clone, Debug)]
enum UpdateUiState {
    Checking,
    Current {
        latest_version: String,
    },
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Installing {
        version: String,
    },
    Failed(String),
}

pub struct PrinterApp {
    state: Arc<AppState>,
    config_store: ConfigStore,
    logger: EventLogger,
    command_tx: Sender<RuntimeCommand>,
    page: Page,
    settings: AppConfig,
    origins_text: String,
    settings_message: Option<(bool, String)>,
    log_search: String,
    log_level: Option<LogLevel>,
    tray: Option<TrayState>,
    brand_icon: egui::TextureHandle,
    allow_exit: Arc<AtomicBool>,
    show_window_requested: Arc<AtomicBool>,
    restore_guard_frames: u8,
    center_on_first_frame: bool,
    update_message: Option<(Instant, String)>,
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,
    update_state: UpdateUiState,
    update_details: bool,
    printer_refresh_requested: bool,
    last_printer_refresh_revision: u64,
}

impl PrinterApp {
    pub fn new(
        creation: &eframe::CreationContext<'_>,
        state: Arc<AppState>,
        config_store: ConfigStore,
        logger: EventLogger,
        command_tx: Sender<RuntimeCommand>,
        instance: SingleInstance,
    ) -> Self {
        configure_fonts(&creation.egui_ctx);
        configure_style(&creation.egui_ctx);
        let brand_icon = creation.egui_ctx.load_texture(
            "app-logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [64, 64],
                include_bytes!("../assets/app-icon-64.rgba"),
            ),
            egui::TextureOptions::LINEAR,
        );
        let settings = config_store.get();
        let origins_text = settings.allowed_origins.join("\n");
        let tray = create_tray_icon()
            .map_err(|error| {
                logger.warn("TRAY", format!("创建系统托盘失败：{error}"), None);
                error
            })
            .ok();
        let allow_exit = Arc::new(AtomicBool::new(false));
        let show_window_requested = Arc::new(AtomicBool::new(false));
        start_instance_listener(
            creation.egui_ctx.clone(),
            instance,
            allow_exit.clone(),
            show_window_requested.clone(),
        );
        if let Some(tray_state) = &tray {
            start_tray_event_listener(
                creation.egui_ctx.clone(),
                tray_state.show_id.clone(),
                tray_state.exit_id.clone(),
                allow_exit.clone(),
                show_window_requested.clone(),
            );
        }
        let last_printer_refresh_revision = state
            .printer_refresh_status
            .read()
            .map(|value| value.revision)
            .unwrap_or_default();
        let (update_tx, update_rx) = crossbeam_channel::unbounded();
        updater::check_for_updates(update_tx.clone());
        Self {
            state,
            config_store,
            logger,
            command_tx,
            page: Page::Overview,
            settings,
            origins_text,
            settings_message: None,
            log_search: String::new(),
            log_level: None,
            tray,
            brand_icon,
            allow_exit,
            show_window_requested,
            restore_guard_frames: 0,
            center_on_first_frame: true,
            update_message: None,
            update_tx,
            update_rx,
            update_state: UpdateUiState::Checking,
            update_details: false,
            printer_refresh_requested: false,
            last_printer_refresh_revision,
        }
    }

    fn center_window_once(&mut self, ctx: &egui::Context) {
        if !self.center_on_first_frame {
            return;
        }
        let geometry = ctx.input(|input| {
            let viewport = input.viewport();
            Some((viewport.monitor_size?, viewport.outer_rect?))
        });
        if let Some((monitor_size, outer_rect)) = geometry {
            let position = egui::pos2(
                ((monitor_size.x - outer_rect.width()) * 0.5).max(0.0),
                ((monitor_size.y - outer_rect.height()) * 0.5).max(0.0),
            );
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
            self.center_on_first_frame = false;
        }
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width(216.0)
            .resizable(false)
            .frame(
                Frame::none()
                    .fill(SIDEBAR)
                    .inner_margin(Margin::symmetric(16.0, 20.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.image((self.brand_icon.id(), Vec2::splat(42.0)));
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("本地打印")
                                .size(18.0)
                                .strong()
                                .color(Color32::WHITE),
                        );
                        ui.label(
                            RichText::new("SERVICE 2.0")
                                .size(10.0)
                                .color(Color32::from_rgb(152, 162, 179)),
                        );
                    });
                });
                ui.add_space(26.0);

                self.nav_button(ui, Page::Overview, "概览");
                self.nav_button(ui, Page::Printers, "打印机");
                self.nav_button(ui, Page::Jobs, "打印任务");
                self.nav_button(ui, Page::Logs, "请求日志");
                self.nav_button(ui, Page::Settings, "服务设置");
                self.nav_button(ui, Page::About, "关于与诊断");

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("v{}  •  端口 19528", env!("CARGO_PKG_VERSION")))
                            .size(11.0)
                            .color(Color32::from_gray(125)),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("隐藏到系统托盘").color(Color32::from_gray(190)),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    }
                });
            });
    }

    fn nav_button(&mut self, ui: &mut egui::Ui, page: Page, text: &str) {
        let selected = self.page == page;
        let button = egui::Button::new(RichText::new(text).size(14.0).color(if selected {
            Color32::WHITE
        } else {
            Color32::from_gray(175)
        }))
        .min_size(Vec2::new(184.0, 40.0))
        .fill(if selected {
            SIDEBAR_ACTIVE
        } else {
            Color32::TRANSPARENT
        })
        .stroke(Stroke::NONE)
        .rounding(9.0);
        if ui.add(button).clicked() {
            self.page = page;
        }
        ui.add_space(4.0);
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(76.0)
            .frame(
                Frame::none()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(26.0, 16.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(self.page.title())
                                .size(21.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new(format!("本机服务  http://{SERVICE_ADDR}"))
                                .size(11.0)
                                .color(MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status = self
                            .state
                            .service_status
                            .read()
                            .map(|value| *value)
                            .unwrap_or(ServiceStatus::Error);
                        let color = match status {
                            ServiceStatus::Running => GREEN,
                            ServiceStatus::Starting => ORANGE,
                            _ => RED,
                        };
                        Frame::none()
                            .fill(color.gamma_multiply(0.12))
                            .rounding(20.0)
                            .inner_margin(Margin::symmetric(13.0, 7.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (dot, _) = ui.allocate_exact_size(
                                        Vec2::splat(8.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dot.center(), 4.0, color);
                                    ui.label(RichText::new(status.label()).strong().color(color));
                                });
                            });
                        ui.add_space(12.0);
                        let (label, fill, foreground, border, enabled, hover) =
                            match &self.update_state {
                                UpdateUiState::Checking => (
                                    None,
                                    SURFACE_ALT,
                                    MUTED.gamma_multiply(0.65),
                                    BORDER,
                                    false,
                                    "正在检查新版本".to_owned(),
                                ),
                                UpdateUiState::Current { latest_version } => (
                                    None,
                                    PANEL,
                                    MUTED,
                                    BORDER,
                                    true,
                                    format!("当前已是最新版 v{latest_version}，点击重新检查"),
                                ),
                                UpdateUiState::Available(release) => (
                                    Some("更新".to_owned()),
                                    TEXT,
                                    Color32::WHITE,
                                    Color32::TRANSPARENT,
                                    true,
                                    format!("下载并安装 v{}", release.version),
                                ),
                                UpdateUiState::Downloading {
                                    downloaded, total, ..
                                } => {
                                    let progress = total
                                        .filter(|value| *value > 0)
                                        .map(|value| downloaded.saturating_mul(100) / value)
                                        .unwrap_or(0)
                                        .min(100);
                                    (
                                        Some(format!("{progress}%")),
                                        TEXT,
                                        Color32::WHITE,
                                        Color32::TRANSPARENT,
                                        false,
                                        "正在下载新版本".to_owned(),
                                    )
                                }
                                UpdateUiState::Installing { .. } => (
                                    Some("安装中".to_owned()),
                                    TEXT,
                                    Color32::WHITE,
                                    Color32::TRANSPARENT,
                                    false,
                                    "正在安装并重新启动".to_owned(),
                                ),
                                UpdateUiState::Failed(message) => (
                                    None,
                                    PANEL,
                                    RED,
                                    RED.gamma_multiply(0.35),
                                    true,
                                    format!("检查更新失败：{message}。点击重试"),
                                ),
                            };
                        let update = download_update_button(
                            ui,
                            label.as_deref(),
                            fill,
                            foreground,
                            border,
                            enabled,
                        )
                        .on_hover_text(hover);
                        if update.clicked() {
                            self.handle_update_button();
                        }
                    });
                });
            });
    }

    fn overview(&mut self, ui: &mut egui::Ui) {
        let printer_count = self
            .state
            .printers
            .read()
            .map(|value| value.len())
            .unwrap_or(0);
        let requests = self.state.request_count.load(Ordering::Relaxed);
        let success = self.state.successful_jobs.load(Ordering::Relaxed);
        let failed = self.state.failed_jobs.load(Ordering::Relaxed);
        let service_status = self
            .state
            .service_status
            .read()
            .map(|value| value.label().to_owned())
            .unwrap_or_else(|_| "未知".to_owned());
        let metrics = [
            ("服务状态", service_status, PRIMARY),
            ("已发现打印机", printer_count.to_string(), GREEN),
            (
                "接口请求",
                requests.to_string(),
                Color32::from_rgb(118, 79, 211),
            ),
            (
                "成功 / 失败",
                format!("{success} / {failed}"),
                if failed == 0 { GREEN } else { ORANGE },
            ),
        ];
        let available_width = ui.available_width();
        let columns = if available_width >= 900.0 {
            4
        } else if available_width >= 430.0 {
            2
        } else {
            1
        };
        let spacing = 10.0;
        let card_width =
            ((available_width - spacing * (columns - 1) as f32) / columns as f32).max(150.0);
        egui::Grid::new("overview_metrics")
            .num_columns(columns)
            .spacing([spacing, spacing])
            .show(ui, |ui| {
                for (index, (label, value, color)) in metrics.iter().enumerate() {
                    metric_card(ui, label, value, *color, card_width);
                    if (index + 1) % columns == 0 {
                        ui.end_row();
                    }
                }
            });
        ui.add_space(16.0);

        let pending_origins = self
            .state
            .pending_origins
            .read()
            .map(|value| value.len())
            .unwrap_or(0);
        if pending_origins > 0 {
            notice(
                ui,
                ORANGE,
                &format!("有 {pending_origins} 个非本机网页来源等待确认；localhost 和 127.x 已自动放行。"),
            );
            ui.add_space(14.0);
        }
        if let Ok(Some(error)) = self.state.service_error.read().map(|value| value.clone()) {
            notice(ui, RED, &error);
            ui.add_space(14.0);
        }

        let jobs = self
            .state
            .jobs
            .read()
            .map(|value| value.iter().take(6).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        if ui.available_width() >= 760.0 {
            ui.columns(2, |columns| {
                recent_jobs_section(&mut columns[0], &jobs);
                api_contract_section(&mut columns[1]);
            });
        } else {
            recent_jobs_section(ui, &jobs);
            ui.add_space(12.0);
            api_contract_section(ui);
        }
    }

    fn printers(&mut self, ui: &mut egui::Ui) {
        let refresh_status = self
            .state
            .printer_refresh_status
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        if refresh_status.revision != self.last_printer_refresh_revision {
            self.last_printer_refresh_revision = refresh_status.revision;
            self.printer_refresh_requested = false;
        }
        let refreshing = self.printer_refresh_requested
            || self
                .state
                .printer_refreshes_in_flight
                .load(Ordering::SeqCst)
                > 0;

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Windows 打印队列")
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new("直接读取 Windows Print Spooler，不读取应用内缓存")
                        .size(12.0)
                        .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if refreshing {
                    "正在获取…"
                } else {
                    "刷新打印机"
                };
                let response = ui.add_enabled(
                    !refreshing,
                    egui::Button::new(
                        RichText::new(label)
                            .size(13.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .min_size(Vec2::new(118.0, 40.0))
                    .fill(PRIMARY)
                    .stroke(Stroke::NONE)
                    .rounding(9.0),
                );
                if response.clicked() {
                    self.printer_refresh_requested = true;
                    if self
                        .command_tx
                        .send(RuntimeCommand::RefreshPrinters)
                        .is_err()
                    {
                        self.printer_refresh_requested = false;
                        self.state
                            .fail_printer_refresh("刷新线程不可用，请重启服务".to_owned());
                    }
                }
            });
        });
        ui.add_space(14.0);

        Frame::none()
            .fill(SURFACE_ALT)
            .rounding(10.0)
            .stroke(Stroke::new(1.0, BORDER))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if refreshing {
                        ui.spinner();
                        ui.label(
                            RichText::new("正在从 Windows 系统实时获取打印队列…")
                                .size(12.0)
                                .strong()
                                .color(PRIMARY),
                        );
                    } else if let Some(error) = refresh_status.last_error.as_deref() {
                        let checked = refresh_status
                            .last_checked_at
                            .map(|value| value.format("%H:%M:%S").to_string())
                            .unwrap_or_else(|| "未知时间".to_owned());
                        ui.label(
                            RichText::new(format!(
                                "{checked} 获取失败；当前显示上一次成功结果（{} 台）：{error}",
                                refresh_status.last_success_count
                            ))
                            .size(12.0)
                            .strong()
                            .color(RED),
                        );
                    } else if let Some(success_at) = refresh_status.last_success_at {
                        ui.label(
                            RichText::new(format!(
                                "本次系统获取成功 · {} · 共 {} 台",
                                success_at.format("%H:%M:%S"),
                                refresh_status.last_success_count
                            ))
                            .size(12.0)
                            .strong()
                            .color(GREEN),
                        );
                    } else {
                        ui.label(
                            RichText::new("等待首次读取 Windows 打印队列")
                                .size(12.0)
                                .color(MUTED),
                        );
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "范围：本机已安装队列 + Windows 已连接队列。设备断电或断网后，队列仍可能保留在系统中。",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
            });
        ui.add_space(14.0);
        let printers = self
            .state
            .printers
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        if printers.is_empty() {
            section(ui, "未发现打印机", |ui| {
                empty_state(ui, "请检查 Windows 打印机设置或驱动")
            });
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for printer in printers {
                Frame::none()
                    .fill(PANEL)
                    .rounding(12.0)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::same(18.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(&printer.name)
                                            .size(15.0)
                                            .strong()
                                            .color(TEXT),
                                    );
                                    if printer.is_default {
                                        badge(ui, "默认", PRIMARY);
                                    }
                                    badge(
                                        ui,
                                        &printer.status,
                                        match printer.status.as_str() {
                                            "就绪" | "打印中" | "处理中" => GREEN,
                                            "离线" | "错误" | "卡纸" | "缺纸" => RED,
                                            _ => ORANGE,
                                        },
                                    );
                                });
                                ui.add_space(5.0);
                                ui.label(
                                    RichText::new(format!(
                                        "端口：{}    驱动：{}",
                                        value_or_dash(&printer.port),
                                        value_or_dash(&printer.driver)
                                    ))
                                    .size(12.0)
                                    .color(MUTED),
                                );
                                if !printer.location.is_empty() {
                                    ui.label(
                                        RichText::new(format!("位置：{}", printer.location))
                                            .size(12.0)
                                            .color(MUTED),
                                    );
                                }
                            });
                        });
                    });
                ui.add_space(10.0);
            }
        });
    }

    fn jobs(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("任务会在成功进入 Windows 打印队列后标记为“已提交”。")
                .size(12.0)
                .color(MUTED),
        );
        ui.add_space(12.0);
        let jobs = self
            .state
            .jobs
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        if jobs.is_empty() {
            section(ui, "打印任务", |ui| {
                empty_state(ui, "等待网页端提交打印请求")
            });
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for job in jobs {
                Frame::none()
                    .fill(PANEL)
                    .rounding(10.0)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(228, 233, 241)))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, job.status.label(), job_color(job.status));
                            ui.label(RichText::new(&job.printer_name).strong().color(TEXT));
                            ui.label(
                                RichText::new(
                                    job.received_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                                )
                                .size(11.0)
                                .color(MUTED),
                            );
                        });
                        ui.add_space(7.0);
                        ui.label(RichText::new(&job.message).size(12.0).color(TEXT));
                        ui.label(
                            RichText::new(format!(
                                "来源：{}    页数：{}    Windows Job：{}    耗时：{}",
                                job.source,
                                option_usize(job.page_count),
                                option_i32(job.windows_job_id),
                                option_ms(job.elapsed_ms)
                            ))
                            .size(11.0)
                            .color(MUTED),
                        );
                        ui.label(
                            RichText::new(format!("任务 ID：{}", job.id))
                                .size(10.0)
                                .color(Color32::from_gray(145)),
                        );
                    });
                ui.add_space(9.0);
            }
        });
    }

    fn logs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.log_search)
                    .hint_text("搜索日志、打印机或任务 ID")
                    .desired_width(ui.available_width().clamp(180.0, 280.0)),
            );
            egui::ComboBox::from_id_source("log_level")
                .selected_text(self.log_level.map(|v| v.label()).unwrap_or("全部级别"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.log_level, None, "全部级别");
                    ui.selectable_value(&mut self.log_level, Some(LogLevel::Info), "INFO");
                    ui.selectable_value(&mut self.log_level, Some(LogLevel::Success), "OK");
                    ui.selectable_value(&mut self.log_level, Some(LogLevel::Warn), "WARN");
                    ui.selectable_value(&mut self.log_level, Some(LogLevel::Error), "ERROR");
                });
            if ui.button("打开日志目录").clicked() {
                open_path(logs_dir());
            }
            if ui.button("清空界面").clicked() {
                if let Ok(mut logs) = self.state.logs.write() {
                    logs.clear();
                }
            }
        });
        ui.add_space(10.0);
        let search = self.log_search.to_lowercase();
        let logs = self
            .state
            .logs
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        Frame::none()
            .fill(Color32::from_rgb(13, 20, 32))
            .rounding(10.0)
            .inner_margin(Margin::same(12.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(false)
                    .show(ui, |ui| {
                        for entry in logs.iter().filter(|entry| {
                            let level_ok = self
                                .log_level
                                .map(|level| level == entry.level)
                                .unwrap_or(true);
                            let search_ok = search.is_empty()
                                || entry.message.to_lowercase().contains(&search)
                                || entry.target.to_lowercase().contains(&search)
                                || entry
                                    .job_id
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_lowercase()
                                    .contains(&search);
                            level_ok && search_ok
                        }) {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(entry.time.format("%H:%M:%S%.3f").to_string())
                                        .monospace()
                                        .size(11.0)
                                        .color(Color32::from_gray(115)),
                                );
                                ui.label(
                                    RichText::new(entry.level.label())
                                        .monospace()
                                        .size(11.0)
                                        .color(log_color(entry.level)),
                                );
                                ui.label(
                                    RichText::new(format!("[{}]", entry.target))
                                        .monospace()
                                        .size(11.0)
                                        .color(Color32::from_rgb(110, 162, 245)),
                                );
                                if let Some(job_id) = &entry.job_id {
                                    ui.label(
                                        RichText::new(format!("[{job_id}]"))
                                            .monospace()
                                            .size(10.0)
                                            .color(Color32::from_gray(135)),
                                    );
                                }
                                ui.label(
                                    RichText::new(&entry.message)
                                        .monospace()
                                        .size(11.0)
                                        .color(Color32::from_gray(220)),
                                );
                            });
                            ui.add_space(3.0);
                        }
                    });
            });
    }

    fn settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let pending = self
            .state
            .pending_origins
            .read()
            .map(|value| value.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        section(ui, "本机访问与安全", |ui| {
            ui.label(
                RichText::new(
                    "通过 localhost、*.localhost、127.x.x.x 或 [::1] 打开的本机网页会自动通过，不再需要手动授权。",
                )
                .size(12.0)
                .color(MUTED),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("安全边界：局域网中的其他电脑无法直接连接此服务。")
                    .size(12.0)
                    .color(GREEN),
            );
        });
        ui.add_space(14.0);
        if !pending.is_empty() {
            section(ui, "非本机网页来源", |ui| {
                ui.label(
                    RichText::new("以下来源不是本机地址。如确实需要，可单独加入兼容白名单。")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(8.0);
                for origin in &pending {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(origin).monospace().color(TEXT));
                        if ui.button("加入白名单").clicked() {
                            let mut config = self.config_store.get();
                            if !config.allowed_origins.contains(origin) {
                                config.allowed_origins.push(origin.clone());
                            }
                            match self.config_store.replace(config.clone()) {
                                Ok(()) => {
                                    self.settings = config;
                                    self.origins_text = self.settings.allowed_origins.join("\n");
                                    if let Ok(mut values) = self.state.pending_origins.write() {
                                        values.remove(origin);
                                    }
                                    self.logger.success(
                                        "CORS",
                                        format!("已加入非本机来源白名单：{origin}"),
                                        None,
                                    );
                                }
                                Err(error) => {
                                    self.settings_message = Some((false, error.to_string()))
                                }
                            }
                        }
                    });
                }
            });
            ui.add_space(14.0);
        }
        section(ui, "非本机来源兼容白名单（可选）", |ui| {
            ui.label(
                RichText::new("本机网页无需填写。每行一个精确 Origin，仅供旧业务页面兼容。")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add(
                egui::TextEdit::multiline(&mut self.origins_text)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
        });
        ui.add_space(14.0);
        section(ui, "下载与打印", |ui| {
            egui::Grid::new("settings_grid")
                .num_columns(2)
                .spacing([42.0, 13.0])
                .show(ui, |ui| {
                    settings_label(ui, "最大 PDF 大小（MB）");
                    ui.add_sized(
                        [120.0, 34.0],
                        egui::DragValue::new(&mut self.settings.max_download_mb)
                            .clamp_range(1..=500),
                    );
                    ui.end_row();
                    settings_label(ui, "下载超时（秒）");
                    ui.add_sized(
                        [120.0, 34.0],
                        egui::DragValue::new(&mut self.settings.download_timeout_secs)
                            .clamp_range(5..=24),
                    );
                    ui.end_row();
                    settings_label(ui, "下载重试次数");
                    ui.add_sized(
                        [120.0, 34.0],
                        egui::DragValue::new(&mut self.settings.download_retries)
                            .clamp_range(1..=5),
                    );
                    ui.end_row();
                    settings_label(ui, "PDF 渲染 DPI");
                    ui.add_sized(
                        [120.0, 34.0],
                        egui::DragValue::new(&mut self.settings.render_dpi).clamp_range(96..=600),
                    );
                    ui.end_row();
                    settings_label(ui, "日志保留天数");
                    ui.add_sized(
                        [120.0, 34.0],
                        egui::DragValue::new(&mut self.settings.log_retention_days)
                            .clamp_range(1..=90),
                    );
                    ui.end_row();
                });
            ui.add_space(8.0);
            ui.checkbox(
                &mut self.settings.start_with_windows,
                "登录 Windows 后自动启动",
            );
            ui.add_enabled_ui(self.settings.start_with_windows, |ui| {
                ui.checkbox(&mut self.settings.start_minimized, "自动启动时隐藏到托盘");
            });
        });
        ui.add_space(14.0);

        section(ui, "自动更新", |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("保持应用为最新版本")
                            .size(13.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new(
                            "应用启动时自动检查官方发布版本，不会上传打印文件或本机数据。",
                        )
                        .size(12.0)
                        .color(MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match &self.update_state {
                        UpdateUiState::Checking => badge(ui, "检查中", ORANGE),
                        UpdateUiState::Current { .. } => badge(ui, "已是最新", GREEN),
                        UpdateUiState::Available(release) => {
                            badge(ui, &format!("可更新 v{}", release.version), PRIMARY)
                        }
                        UpdateUiState::Downloading { .. } => badge(ui, "下载中", PRIMARY),
                        UpdateUiState::Installing { .. } => badge(ui, "安装中", PRIMARY),
                        UpdateUiState::Failed(_) => badge(ui, "检查失败", RED),
                    }
                });
            });
        });
        ui.add_space(14.0);

        Frame::none()
            .fill(PANEL)
            .rounding(12.0)
            .stroke(Stroke::new(1.0, BORDER))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("保存当前配置")
                                .size(13.0)
                                .strong()
                                .color(TEXT),
                        );
                        if let Some((ok, message)) = &self.settings_message {
                            ui.label(RichText::new(message).size(12.0).color(if *ok {
                                GREEN
                            } else {
                                RED
                            }));
                        } else {
                            ui.label(
                                RichText::new("保存后，下载、打印和访问控制设置立即生效。")
                                    .size(12.0)
                                    .color(MUTED),
                            );
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("保存设置")
                                        .size(13.0)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .min_size(Vec2::new(116.0, 40.0))
                                .fill(PRIMARY)
                                .stroke(Stroke::NONE)
                                .rounding(9.0),
                            )
                            .clicked()
                        {
                            self.settings.allowed_origins = self
                                .origins_text
                                .lines()
                                .map(str::trim)
                                .filter(|value| !value.is_empty() && *value != "*")
                                .map(str::to_owned)
                                .collect();
                            let result =
                                self.config_store
                                    .replace(self.settings.clone())
                                    .and_then(|_| {
                                        set_autostart(
                                            self.settings.start_with_windows,
                                            self.settings.start_minimized,
                                        )
                                    });
                            match result {
                                Ok(()) => {
                                    self.settings = self.config_store.get();
                                    self.origins_text = self.settings.allowed_origins.join("\n");
                                    self.settings_message =
                                        Some((true, "设置已保存并立即生效。".to_owned()));
                                    self.logger.success("CONFIG", "设置已保存", None);
                                }
                                Err(error) => {
                                    self.settings_message = Some((false, error.to_string()))
                                }
                            }
                        }
                    });
                });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn about(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        section(ui, APP_NAME, |ui| {
            ui.label(
                RichText::new(format!("版本 {}", env!("CARGO_PKG_VERSION")))
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            ui.label(RichText::new("Rust + egui 桌面控制台，Windows 10/11 使用 wgpu；Windows 7 提供 OpenGL 兼容启动方式。").size(12.0).color(MUTED));
            ui.add_space(8.0);
            ui.label(
                RichText::new("旧接口保持不变：127.0.0.1:19528 /api/printers /api/print")
                    .monospace()
                    .size(12.0)
                    .color(TEXT),
            );
        });
        ui.add_space(14.0);
        section(ui, "诊断工具", |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("复制诊断信息").clicked() {
                    let status = self
                        .state
                        .service_status
                        .read()
                        .map(|value| value.label())
                        .unwrap_or("未知");
                    let printer_count = self
                        .state
                        .printers
                        .read()
                        .map(|value| value.len())
                        .unwrap_or(0);
                    ctx.copy_text(diagnostic_summary(
                        &self.config_store.get(),
                        printer_count,
                        status,
                    ));
                }
                if ui.button("打开日志目录").clicked() {
                    open_path(logs_dir());
                }
                if ui.button("打开配置目录").clicked() {
                    if let Some(parent) = self.config_store.path().parent() {
                        open_path(parent.to_path_buf());
                    }
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("点击最小化或右上角 X 只会隐藏到系统托盘，服务继续运行。请右键托盘图标并选择“退出并关闭打印服务”才会真正退出并释放 19528 端口。").size(12.0).color(MUTED));
        });
    }

    fn update_notice(&mut self, ctx: &egui::Context) {
        let Some((shown_at, message)) = self
            .update_message
            .as_ref()
            .map(|(shown_at, message)| (*shown_at, message.clone()))
        else {
            return;
        };
        if shown_at.elapsed() >= Duration::from_secs(5) {
            self.update_message = None;
            return;
        }

        egui::Area::new(egui::Id::new("update_notice"))
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(108.0, 86.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::none()
                    .fill(TEXT)
                    .rounding(10.0)
                    .inner_margin(Margin::symmetric(18.0, 11.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(message)
                                .size(13.0)
                                .strong()
                                .color(Color32::WHITE),
                        );
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn handle_update_button(&mut self) {
        match self.update_state.clone() {
            UpdateUiState::Available(release) => {
                self.update_details = false;
                self.update_state = UpdateUiState::Downloading {
                    release: release.clone(),
                    downloaded: 0,
                    total: Some(release.size),
                };
                updater::download_update(release, self.update_tx.clone());
            }
            UpdateUiState::Current { .. } | UpdateUiState::Failed(_) => {
                self.update_state = UpdateUiState::Checking;
                updater::check_for_updates(self.update_tx.clone());
            }
            _ => {}
        }
    }

    fn poll_update_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.update_rx.try_recv() {
            match event {
                UpdateEvent::Checked(Ok(CheckResult::Current { latest_version })) => {
                    self.update_state = UpdateUiState::Current { latest_version };
                }
                UpdateEvent::Checked(Ok(CheckResult::Available(release))) => {
                    self.update_message = Some((
                        Instant::now(),
                        format!("发现新版本 v{}，点击顶部更新按钮即可安装", release.version),
                    ));
                    self.update_state = UpdateUiState::Available(release);
                }
                UpdateEvent::Checked(Err(message)) => {
                    self.update_state = UpdateUiState::Failed(message);
                }
                UpdateEvent::DownloadProgress { downloaded, total } => {
                    if let UpdateUiState::Downloading {
                        downloaded: current,
                        total: current_total,
                        ..
                    } = &mut self.update_state
                    {
                        *current = downloaded;
                        *current_total = total.or(*current_total);
                    }
                }
                UpdateEvent::Downloaded(Ok(path)) => {
                    let version = match &self.update_state {
                        UpdateUiState::Downloading { release, .. } => release.version.clone(),
                        _ => "新版".to_owned(),
                    };
                    match updater::launch_update_helper(&path) {
                        Ok(()) => {
                            self.update_state = UpdateUiState::Installing { version };
                            let _ = self.command_tx.send(RuntimeCommand::Shutdown);
                            self.allow_exit.store(true, Ordering::SeqCst);
                        }
                        Err(error) => {
                            let message = error.to_string();
                            self.update_message = Some((Instant::now(), message.clone()));
                            self.update_state = UpdateUiState::Failed(message);
                        }
                    }
                }
                UpdateEvent::Downloaded(Err(message)) => {
                    self.update_message = Some((Instant::now(), message.clone()));
                    self.update_state = UpdateUiState::Failed(message);
                }
            }
            ctx.request_repaint();
        }
    }

    fn update_progress_window(&mut self, ctx: &egui::Context) {
        let state = self.update_state.clone();
        match state {
            UpdateUiState::Downloading {
                release,
                downloaded,
                total,
            } => {
                let total = total.unwrap_or(release.size).max(1);
                let progress = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
                egui::Window::new("软件更新")
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .fixed_size(Vec2::new(520.0, 230.0))
                    .collapsible(false)
                    .resizable(false)
                    .title_bar(true)
                    .show(ctx, |ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("正在下载新版本")
                                .size(18.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new(format!(
                                "LocalPrintBridge v{} 正在准备安装，请稍候。",
                                release.version
                            ))
                            .size(13.0)
                            .color(MUTED),
                        );
                        ui.add_space(18.0);
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .desired_width(ui.available_width())
                                .show_percentage(),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} / {}",
                                    format_bytes(downloaded),
                                    format_bytes(total)
                                ))
                                .size(12.0)
                                .color(MUTED),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button(if self.update_details {
                                        "隐藏详情"
                                    } else {
                                        "显示详情"
                                    })
                                    .clicked()
                                {
                                    self.update_details = !self.update_details;
                                }
                            });
                        });
                        if self.update_details {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!(
                                    "版本：{}    文件：{}",
                                    release.tag, release.asset_name
                                ))
                                .size(11.0)
                                .color(MUTED),
                            );
                        }
                    });
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            UpdateUiState::Installing { version } => {
                egui::Window::new("软件更新")
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .fixed_size(Vec2::new(460.0, 150.0))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(format!("正在安装 v{version}"))
                                .size(18.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new("应用即将关闭并自动重新启动，请稍候。")
                                .size(13.0)
                                .color(MUTED),
                        );
                        ui.add_space(16.0);
                        ui.add(egui::ProgressBar::new(1.0).desired_width(ui.available_width()));
                    });
            }
            _ => {}
        }
    }
}

impl eframe::App for PrinterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_update_events(ctx);
        if self.allow_exit.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.center_window_once(ctx);
        if self.tray.is_some() && !self.allow_exit.load(Ordering::SeqCst) {
            if self.show_window_requested.swap(false, Ordering::SeqCst) {
                self.restore_guard_frames = 12;
                show_main_window(ctx);
            }

            let close_requested = ctx.input(|input| input.viewport().close_requested());
            if close_requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            let minimized = ctx.input(|input| input.viewport().minimized == Some(true));

            if self.restore_guard_frames > 0 {
                // Windows reports minimize/close state asynchronously. Force the viewport visible
                // for several fast frames so a stale minimize event cannot hide it again.
                show_main_window(ctx);
                self.restore_guard_frames -= 1;
                ctx.request_repaint_after(Duration::from_millis(50));
            } else if close_requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else if minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
        self.sidebar(ctx);
        self.top_bar(ctx);
        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG).inner_margin(Margin::same(24.0)))
            .show(ctx, |ui| match self.page {
                Page::Overview => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.overview(ui));
                }
                Page::Printers => self.printers(ui),
                Page::Jobs => self.jobs(ui),
                Page::Logs => self.logs(ui),
                Page::Settings => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.settings(ui, ctx));
                }
                Page::About => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.about(ui, ctx));
                }
            });
        self.update_notice(ctx);
        self.update_progress_window(ctx);
        ctx.request_repaint_after(Duration::from_millis(350));
    }
}

fn configure_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    let mut definitions = FontDefinitions::default();
    for path in candidates {
        if let Ok(bytes) = fs::read(path) {
            definitions
                .font_data
                .insert("system_chinese".to_owned(), FontData::from_owned(bytes));
            definitions
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "system_chinese".to_owned());
            definitions
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "system_chinese".to_owned());
            break;
        }
    }
    ctx.set_fonts(definitions);
}

fn configure_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::light();
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = PANEL;
    style.visuals.window_stroke = Stroke::new(1.0, BORDER);
    style.visuals.faint_bg_color = SURFACE_ALT;
    style.visuals.extreme_bg_color = PANEL;
    style.visuals.hyperlink_color = PRIMARY;
    style.visuals.selection.bg_fill = PRIMARY.gamma_multiply(0.18);
    style.visuals.selection.stroke = Stroke::new(1.0, PRIMARY);
    style.visuals.widgets.noninteractive.bg_fill = PANEL;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.inactive.bg_fill = PANEL;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    style.visuals.widgets.hovered.bg_fill = SURFACE_ALT;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(208, 213, 221));
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(239, 244, 255);
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, PRIMARY);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, PRIMARY);
    style.visuals.widgets.open.bg_fill = SURFACE_ALT;
    style.visuals.widgets.open.bg_stroke = Stroke::new(1.0, PRIMARY);
    style.visuals.widgets.inactive.rounding = Rounding::same(8.0);
    style.visuals.widgets.hovered.rounding = Rounding::same(8.0);
    style.visuals.widgets.active.rounding = Rounding::same(8.0);
    style.visuals.widgets.open.rounding = Rounding::same(8.0);
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    style.spacing.interact_size = Vec2::new(42.0, 36.0);
    style
        .text_styles
        .insert(TextStyle::Heading, egui::FontId::proportional(21.0));
    style
        .text_styles
        .insert(TextStyle::Body, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Button, egui::FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, egui::FontId::monospace(12.0));
    ctx.set_style(style);
}

fn show_main_window(ctx: &egui::Context) {
    if let Some(window) = find_main_window() {
        unsafe {
            ShowWindowAsync(window, SW_RESTORE);
            ShowWindowAsync(window, SW_SHOW);
            SetForegroundWindow(window);
        }
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

struct WindowSearch {
    process_id: u32,
    window: HWND,
}

unsafe extern "system" fn find_main_window_callback(window: HWND, data: LPARAM) -> BOOL {
    let search = &mut *(data as *mut WindowSearch);
    let mut process_id = 0;
    GetWindowThreadProcessId(window, &mut process_id);
    if process_id != search.process_id {
        return 1;
    }
    let mut title = [0u16; 128];
    let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
    if length > 0 {
        if search.window == 0 {
            search.window = window;
        }
        if String::from_utf16_lossy(&title[..length as usize]) == APP_NAME {
            search.window = window;
            return 0;
        }
    }
    1
}

fn find_main_window() -> Option<HWND> {
    let mut search = WindowSearch {
        process_id: unsafe { GetCurrentProcessId() },
        window: 0,
    };
    unsafe {
        EnumWindows(
            Some(find_main_window_callback),
            &mut search as *mut WindowSearch as LPARAM,
        );
    }
    (search.window != 0).then_some(search.window)
}

fn start_instance_listener(
    ctx: egui::Context,
    instance: SingleInstance,
    allow_exit: Arc<AtomicBool>,
    show_window_requested: Arc<AtomicBool>,
) {
    let instance = Arc::new(instance);
    let wake_instance = instance.clone();
    let wake_ctx = ctx.clone();
    std::thread::spawn(move || {
        while wake_instance.wait_for_wake_request() {
            show_window_requested.store(true, Ordering::SeqCst);
            show_main_window(&wake_ctx);
        }
    });
    std::thread::spawn(move || {
        if instance.wait_for_exit_request() {
            allow_exit.store(true, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(2500));
                std::process::exit(0);
            });
            // Keep the named mutex alive until the process has actually shut down.
            loop {
                std::thread::park();
            }
        }
    });
}

fn start_tray_event_listener(
    ctx: egui::Context,
    show_id: MenuId,
    exit_id: MenuId,
    allow_exit: Arc<AtomicBool>,
    show_window_requested: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        while let Ok(event) = MenuEvent::receiver().recv() {
            if event.id == show_id {
                show_window_requested.store(true, Ordering::SeqCst);
                show_main_window(&ctx);
            } else if event.id == exit_id {
                allow_exit.store(true, Ordering::SeqCst);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
                // Normal shutdown releases the HTTP port and joins worker threads. If a hidden
                // native window ignores the close command, guarantee that the user's explicit
                // tray exit still terminates the process and lets Windows release all handles.
                std::thread::sleep(Duration::from_millis(2500));
                std::process::exit(0);
            }
        }
    });
}

fn create_tray_icon() -> Result<TrayState, String> {
    let menu = Menu::new();
    let show = MenuItem::new("打开主界面", true, None);
    let separator = PredefinedMenuItem::separator();
    let exit = MenuItem::new("退出并关闭打印服务", true, None);
    menu.append(&show).map_err(|error| error.to_string())?;
    menu.append(&separator).map_err(|error| error.to_string())?;
    menu.append(&exit).map_err(|error| error.to_string())?;
    let icon = Icon::from_rgba(tray_rgba(), 32, 32).map_err(|error| error.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("本地打印服务 - 127.0.0.1:19528")
        .with_icon(icon)
        .build()
        .map_err(|error| error.to_string())?;
    Ok(TrayState {
        _icon: tray,
        show_id: show.id().clone(),
        exit_id: exit.id().clone(),
    })
}

fn tray_rgba() -> Vec<u8> {
    include_bytes!("../assets/app-icon-32.rgba").to_vec()
}

fn metric_card(ui: &mut egui::Ui, label: &str, value: &str, color: Color32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 88.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect(rect, Rounding::same(12.0), PANEL, Stroke::new(1.0, BORDER));
    painter.text(
        rect.left_top() + Vec2::new(17.0, 16.0),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(12.0),
        MUTED,
    );
    painter.text(
        rect.left_top() + Vec2::new(17.0, 43.0),
        egui::Align2::LEFT_TOP,
        value,
        egui::FontId::proportional(24.0),
        color,
    );
}

fn section(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    let content_width = (ui.available_width() - 36.0).max(1.0);
    Frame::none()
        .fill(PANEL)
        .rounding(12.0)
        .stroke(Stroke::new(1.0, BORDER))
        .inner_margin(Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_min_width(content_width);
            ui.label(RichText::new(title).size(15.0).strong().color(TEXT));
            ui.add_space(12.0);
            add_contents(ui);
        });
}

fn settings_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(TEXT));
}

fn recent_jobs_section(ui: &mut egui::Ui, jobs: &[JobRecord]) {
    section(ui, "最近打印任务", |ui| {
        if jobs.is_empty() {
            empty_state(ui, "暂时没有打印任务");
        } else {
            for job in jobs {
                ui.horizontal_wrapped(|ui| {
                    let color = job_color(job.status);
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.0, color);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&job.printer_name).strong().color(TEXT));
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                job.received_at.format("%H:%M:%S"),
                                job.status.label()
                            ))
                            .size(11.0)
                            .color(MUTED),
                        );
                    });
                });
                ui.add_space(8.0);
            }
        }
    });
}

fn api_contract_section(ui: &mut egui::Ui) {
    section(ui, "接口契约", |ui| {
        endpoint_row(ui, "GET", "/api/printers", "打印机名称数组");
        ui.add_space(10.0);
        endpoint_row(ui, "POST", "/api/print", "提交单份 PDF");
        ui.add_space(10.0);
        endpoint_row(ui, "GET", "/api/health", "健康检查");
        ui.add_space(16.0);
        ui.label(
            RichText::new("固定监听 127.0.0.1:19528，本机网页自动通过 CORS。")
                .size(12.0)
                .color(MUTED),
        );
    });
}

fn notice(ui: &mut egui::Ui, color: Color32, message: &str) {
    Frame::none()
        .fill(color.gamma_multiply(0.10))
        .rounding(9.0)
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.3)))
        .inner_margin(Margin::same(12.0))
        .show(ui, |ui| {
            ui.label(RichText::new(message).color(color).strong());
        });
}

fn endpoint_row(ui: &mut egui::Ui, method: &str, path: &str, description: &str) {
    ui.horizontal_wrapped(|ui| {
        badge(ui, method, if method == "GET" { GREEN } else { PRIMARY });
        ui.label(RichText::new(path).monospace().strong().color(TEXT));
        ui.label(RichText::new(description).size(11.0).color(MUTED));
    });
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    Frame::none()
        .fill(color.gamma_multiply(0.12))
        .rounding(10.0)
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.18)))
        .inner_margin(Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.0).strong().color(color));
        });
}

fn empty_state(ui: &mut egui::Ui, message: &str) {
    ui.add_space(18.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(message).size(13.0).color(MUTED));
    });
    ui.add_space(18.0);
}

fn job_color(status: JobStatus) -> Color32 {
    match status {
        JobStatus::Succeeded => GREEN,
        JobStatus::Failed => RED,
        JobStatus::Received
        | JobStatus::Downloading
        | JobStatus::Validating
        | JobStatus::Printing => ORANGE,
    }
}

fn log_color(level: LogLevel) -> Color32 {
    match level {
        LogLevel::Info => Color32::from_gray(180),
        LogLevel::Success => Color32::from_rgb(74, 213, 154),
        LogLevel::Warn => Color32::from_rgb(245, 174, 86),
        LogLevel::Error => Color32::from_rgb(255, 105, 113),
    }
}

fn value_or_dash(value: &str) -> &str {
    if value.is_empty() {
        "-"
    } else {
        value
    }
}

fn option_usize(value: Option<usize>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_owned())
}

fn option_i32(value: Option<i32>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_owned())
}

fn option_ms(value: Option<u128>) -> String {
    value
        .map(|v| format!("{v} ms"))
        .unwrap_or_else(|| "-".to_owned())
}

fn open_path(path: std::path::PathBuf) {
    let _ = Command::new("explorer.exe").arg(path).spawn();
}

fn format_bytes(value: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let value = value as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{} B", value as u64)
    }
}

fn download_update_button(
    ui: &mut egui::Ui,
    label: Option<&str>,
    fill: Color32,
    foreground: Color32,
    border: Color32,
    enabled: bool,
) -> egui::Response {
    let size = Vec2::new(if label.is_some() { 88.0 } else { 42.0 }, 38.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered_fill = if fill == TEXT {
        SIDEBAR_ACTIVE
    } else {
        SURFACE_ALT
    };
    ui.painter().rect(
        rect,
        Rounding::same(9.0),
        if response.hovered() && enabled {
            hovered_fill
        } else {
            fill
        },
        Stroke::new(1.0, border),
    );

    let icon_center = egui::pos2(
        if label.is_some() {
            rect.left() + 21.0
        } else {
            rect.center().x
        },
        rect.center().y - 1.0,
    );
    let stroke = Stroke::new(1.8, foreground);
    let painter = ui.painter();
    painter.line_segment(
        [
            icon_center + Vec2::new(0.0, -7.0),
            icon_center + Vec2::new(0.0, 3.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            icon_center + Vec2::new(-4.0, -1.0),
            icon_center + Vec2::new(0.0, 3.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            icon_center + Vec2::new(0.0, 3.0),
            icon_center + Vec2::new(4.0, -1.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            icon_center + Vec2::new(-6.5, 5.0),
            icon_center + Vec2::new(-6.5, 8.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            icon_center + Vec2::new(-6.5, 8.0),
            icon_center + Vec2::new(6.5, 8.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            icon_center + Vec2::new(6.5, 8.0),
            icon_center + Vec2::new(6.5, 5.0),
        ],
        stroke,
    );

    if let Some(label) = label {
        painter.text(
            egui::pos2(rect.left() + 39.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.0),
            foreground,
        );
    }
    response
}
