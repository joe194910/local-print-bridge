use crate::pdf::{PdfEngine, RenderedPage};
use anyhow::{anyhow, Result};
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::null;
use std::sync::Arc;
use windows_sys::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, GetDeviceCaps, SetStretchBltMode, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, HORZRES, SRCCOPY, VERTRES,
};
use windows_sys::Win32::Storage::Xps::{AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW};

#[derive(Clone, Debug)]
pub struct PrintOutcome {
    pub page_count: usize,
    pub windows_job_id: i32,
}

#[derive(Clone)]
pub struct PrintCoordinator {
    engine: Option<PdfEngine>,
    engine_error: Option<String>,
    printer_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    limiter: Arc<PrintLimiter>,
}

impl PrintCoordinator {
    pub fn new(max_parallel: usize) -> Self {
        let (engine, engine_error) = match PdfEngine::load() {
            Ok(engine) => (Some(engine), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self {
            engine,
            engine_error,
            printer_locks: Arc::new(Mutex::new(HashMap::new())),
            limiter: Arc::new(PrintLimiter::new(max_parallel)),
        }
    }

    pub fn engine_status(&self) -> Result<()> {
        if let Some(message) = &self.engine_error {
            Err(anyhow!(message.clone()))
        } else {
            Ok(())
        }
    }

    pub fn print_pdf(&self, path: &Path, printer_name: &str, dpi: u32) -> Result<PrintOutcome> {
        let _global_permit = self.limiter.acquire();
        let lock = {
            let mut locks = self.printer_locks.lock();
            locks
                .entry(printer_name.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _printer_guard = lock.lock();
        let engine = self
            .engine
            .as_ref()
            .ok_or_else(|| anyhow!(self.engine_error.clone().unwrap_or_default()))?;
        let page_count = engine.page_count(path)?;

        let mut dc = PrinterDc::open(printer_name)?;
        let job_id = dc.start_document("本地打印服务 PDF 任务")?;
        let result = engine.render_pages(path, dpi, |_, page| dc.print_page(page));
        match result {
            Ok(rendered_count) => {
                if rendered_count != page_count {
                    dc.abort();
                    return Err(anyhow!("PDF 页面渲染数量不一致"));
                }
                dc.end_document()?;
                Ok(PrintOutcome {
                    page_count,
                    windows_job_id: job_id,
                })
            }
            Err(error) => {
                dc.abort();
                Err(error)
            }
        }
    }
}

struct PrintLimiter {
    max: usize,
    active: Mutex<usize>,
    available: Condvar,
}

impl PrintLimiter {
    fn new(max: usize) -> Self {
        Self {
            max: max.max(1),
            active: Mutex::new(0),
            available: Condvar::new(),
        }
    }

    fn acquire(&self) -> PrintPermit<'_> {
        let mut active = self.active.lock();
        while *active >= self.max {
            self.available.wait(&mut active);
        }
        *active += 1;
        PrintPermit { limiter: self }
    }
}

struct PrintPermit<'a> {
    limiter: &'a PrintLimiter,
}

impl Drop for PrintPermit<'_> {
    fn drop(&mut self) {
        let mut active = self.limiter.active.lock();
        *active = active.saturating_sub(1);
        self.limiter.available.notify_one();
    }
}

struct PrinterDc {
    hdc: isize,
    document_started: bool,
}

impl PrinterDc {
    fn open(printer_name: &str) -> Result<Self> {
        let driver = to_wide("WINSPOOL");
        let printer = to_wide(printer_name);
        let hdc = unsafe { CreateDCW(driver.as_ptr(), printer.as_ptr(), null(), null()) };
        if hdc == 0 {
            return Err(anyhow!("创建 Windows 打印设备上下文失败"));
        }
        unsafe {
            SetStretchBltMode(hdc, HALFTONE);
        }
        Ok(Self {
            hdc,
            document_started: false,
        })
    }

    fn start_document(&mut self, document_name: &str) -> Result<i32> {
        let name = to_wide(document_name);
        let info = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: name.as_ptr(),
            lpszOutput: null(),
            lpszDatatype: null(),
            fwType: 0,
        };
        let job_id = unsafe { StartDocW(self.hdc, &info) };
        if job_id <= 0 {
            return Err(anyhow!("打印任务提交到 Windows 队列失败（StartDocW）"));
        }
        self.document_started = true;
        Ok(job_id)
    }

    fn print_page(&mut self, page: &RenderedPage<'_>) -> Result<()> {
        if unsafe { StartPage(self.hdc) } <= 0 {
            return Err(anyhow!("开始打印页面失败"));
        }

        let printable_width = unsafe { GetDeviceCaps(self.hdc, HORZRES as i32) };
        let printable_height = unsafe { GetDeviceCaps(self.hdc, VERTRES as i32) };
        if printable_width <= 0 || printable_height <= 0 {
            unsafe {
                EndPage(self.hdc);
            }
            return Err(anyhow!("打印机返回的可打印区域无效"));
        }

        let scale = (printable_width as f64 / page.width as f64)
            .min(printable_height as f64 / page.height as f64);
        let dest_width = (page.width as f64 * scale).round().max(1.0) as i32;
        let dest_height = (page.height as f64 * scale).round().max(1.0) as i32;
        let dest_x = (printable_width - dest_width) / 2;
        let dest_y = (printable_height - dest_height) / 2;

        let mut bitmap_info: BITMAPINFO = unsafe { zeroed() };
        bitmap_info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: page.width,
            biHeight: -page.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: (page.stride as u32).saturating_mul(page.height as u32),
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let copied = unsafe {
            StretchDIBits(
                self.hdc,
                dest_x,
                dest_y,
                dest_width,
                dest_height,
                0,
                0,
                page.width,
                page.height,
                page.bgra.as_ptr() as *const c_void,
                &bitmap_info,
                DIB_RGB_COLORS,
                SRCCOPY,
            )
        };
        let end_result = unsafe { EndPage(self.hdc) };
        if copied == 0 || copied == -1 {
            return Err(anyhow!("把 PDF 页面发送到打印机失败"));
        }
        if end_result <= 0 {
            return Err(anyhow!("结束打印页面失败"));
        }
        Ok(())
    }

    fn end_document(&mut self) -> Result<()> {
        let result = unsafe { EndDoc(self.hdc) };
        self.document_started = false;
        if result <= 0 {
            Err(anyhow!("打印任务提交到 Windows 队列失败（EndDoc）"))
        } else {
            Ok(())
        }
    }

    fn abort(&mut self) {
        if self.document_started {
            unsafe {
                AbortDoc(self.hdc);
            }
            self.document_started = false;
        }
    }
}

impl Drop for PrinterDc {
    fn drop(&mut self) {
        self.abort();
        if self.hdc != 0 {
            unsafe {
                DeleteDC(self.hdc);
            }
        }
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
