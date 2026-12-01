use anyhow::{anyhow, Context, Result};
use libloading::Library;
use parking_lot::Mutex;
use std::env;
use std::ffi::{c_char, c_int, c_ulong, c_void, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::slice;
use std::sync::Arc;

type FpdfDocument = *mut c_void;
type FpdfPage = *mut c_void;
type FpdfBitmap = *mut c_void;

type InitLibrary = unsafe extern "C" fn();
type DestroyLibrary = unsafe extern "C" fn();
type LoadDocument = unsafe extern "C" fn(*const c_char, *const c_char) -> FpdfDocument;
type CloseDocument = unsafe extern "C" fn(FpdfDocument);
type GetPageCount = unsafe extern "C" fn(FpdfDocument) -> c_int;
type LoadPage = unsafe extern "C" fn(FpdfDocument, c_int) -> FpdfPage;
type ClosePage = unsafe extern "C" fn(FpdfPage);
type GetPageWidthF = unsafe extern "C" fn(FpdfPage) -> f32;
type GetPageHeightF = unsafe extern "C" fn(FpdfPage) -> f32;
type BitmapCreateEx = unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> FpdfBitmap;
type BitmapDestroy = unsafe extern "C" fn(FpdfBitmap);
type BitmapGetBuffer = unsafe extern "C" fn(FpdfBitmap) -> *mut c_void;
type BitmapGetStride = unsafe extern "C" fn(FpdfBitmap) -> c_int;
type BitmapFillRect = unsafe extern "C" fn(FpdfBitmap, c_int, c_int, c_int, c_int, c_ulong);
type RenderPageBitmap =
    unsafe extern "C" fn(FpdfBitmap, FpdfPage, c_int, c_int, c_int, c_int, c_int, c_int);
type GetLastError = unsafe extern "C" fn() -> c_ulong;

const FPDF_BITMAP_BGRA: i32 = 4;
const FPDF_ANNOT: i32 = 0x01;
const FPDF_LCD_TEXT: i32 = 0x02;
const FPDF_PRINTING: i32 = 0x800;
const FPDF_ERR_PASSWORD: u32 = 4;
const EMBEDDED_PDFIUM: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/vendor/pdfium/bin/pdfium.dll"
));
const EMBEDDED_PDFIUM_FILE: &str = "pdfium-109.0.5406-4959744.dll";

struct Pdfium {
    _library: Library,
    destroy_library: DestroyLibrary,
    load_document: LoadDocument,
    close_document: CloseDocument,
    get_page_count: GetPageCount,
    load_page: LoadPage,
    close_page: ClosePage,
    get_page_width: GetPageWidthF,
    get_page_height: GetPageHeightF,
    bitmap_create: BitmapCreateEx,
    bitmap_destroy: BitmapDestroy,
    bitmap_get_buffer: BitmapGetBuffer,
    bitmap_get_stride: BitmapGetStride,
    bitmap_fill_rect: BitmapFillRect,
    render_page_bitmap: RenderPageBitmap,
    get_last_error: GetLastError,
}

impl Pdfium {
    fn load() -> Result<Self> {
        let mut failures = Vec::new();
        let mut candidates = pdfium_candidates();
        match extract_embedded_pdfium() {
            Ok(path) => candidates.insert(0, path),
            Err(error) => failures.push(format!("释放内置 PDFium 失败: {error:#}")),
        }
        for candidate in candidates {
            let library = match unsafe { Library::new(&candidate) } {
                Ok(value) => value,
                Err(error) => {
                    failures.push(format!("{}: {error}", candidate.display()));
                    continue;
                }
            };
            return unsafe { Self::from_library(library) }
                .with_context(|| format!("加载 {} 中的 PDFium API 失败", candidate.display()));
        }
        Err(anyhow!(
            "内置 PDFium 无法释放或加载。尝试结果：{}",
            failures.join("；")
        ))
    }

    unsafe fn from_library(library: Library) -> Result<Self> {
        let init_library: InitLibrary = load_symbol(&library, b"FPDF_InitLibrary\0")?;
        let value = Self {
            destroy_library: load_symbol(&library, b"FPDF_DestroyLibrary\0")?,
            load_document: load_symbol(&library, b"FPDF_LoadDocument\0")?,
            close_document: load_symbol(&library, b"FPDF_CloseDocument\0")?,
            get_page_count: load_symbol(&library, b"FPDF_GetPageCount\0")?,
            load_page: load_symbol(&library, b"FPDF_LoadPage\0")?,
            close_page: load_symbol(&library, b"FPDF_ClosePage\0")?,
            get_page_width: load_symbol(&library, b"FPDF_GetPageWidthF\0")?,
            get_page_height: load_symbol(&library, b"FPDF_GetPageHeightF\0")?,
            bitmap_create: load_symbol(&library, b"FPDFBitmap_CreateEx\0")?,
            bitmap_destroy: load_symbol(&library, b"FPDFBitmap_Destroy\0")?,
            bitmap_get_buffer: load_symbol(&library, b"FPDFBitmap_GetBuffer\0")?,
            bitmap_get_stride: load_symbol(&library, b"FPDFBitmap_GetStride\0")?,
            bitmap_fill_rect: load_symbol(&library, b"FPDFBitmap_FillRect\0")?,
            render_page_bitmap: load_symbol(&library, b"FPDF_RenderPageBitmap\0")?,
            get_last_error: load_symbol(&library, b"FPDF_GetLastError\0")?,
            _library: library,
        };
        init_library();
        Ok(value)
    }

    fn open_document(&self, path: &Path) -> Result<PdfDocument<'_>> {
        validate_pdf_header(path)?;
        let encoded = path.to_string_lossy();
        let c_path = CString::new(encoded.as_bytes()).context("PDF 路径包含非法字符")?;
        let document = unsafe { (self.load_document)(c_path.as_ptr(), std::ptr::null()) };
        if document.is_null() {
            let code = unsafe { (self.get_last_error)() } as u32;
            return if code == FPDF_ERR_PASSWORD {
                Err(anyhow!("打印文件已加密，无法打印"))
            } else {
                Err(anyhow!("打印文件不是有效的 PDF（PDFium 错误码 {code}）"))
            };
        }
        Ok(PdfDocument {
            engine: self,
            raw: document,
        })
    }
}

impl Drop for Pdfium {
    fn drop(&mut self) {
        unsafe { (self.destroy_library)() };
    }
}

unsafe fn load_symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T> {
    Ok(*library.get::<T>(name)?)
}

struct PdfDocument<'a> {
    engine: &'a Pdfium,
    raw: FpdfDocument,
}

impl PdfDocument<'_> {
    fn page_count(&self) -> Result<usize> {
        let count = unsafe { (self.engine.get_page_count)(self.raw) };
        if count <= 0 {
            Err(anyhow!("打印文件没有可打印页面"))
        } else {
            Ok(count as usize)
        }
    }
}

impl Drop for PdfDocument<'_> {
    fn drop(&mut self) {
        unsafe { (self.engine.close_document)(self.raw) };
    }
}

pub struct RenderedPage<'a> {
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub bgra: &'a [u8],
}

#[derive(Clone)]
pub struct PdfEngine {
    inner: Arc<Mutex<Pdfium>>,
}

impl PdfEngine {
    pub fn load() -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Mutex::new(Pdfium::load()?)),
        })
    }

    pub fn page_count(&self, path: &Path) -> Result<usize> {
        let engine = self.inner.lock();
        let result = engine.open_document(path)?.page_count();
        result
    }

    pub fn render_pages<F>(&self, path: &Path, dpi: u32, mut callback: F) -> Result<usize>
    where
        F: FnMut(usize, &RenderedPage<'_>) -> Result<()>,
    {
        let engine = self.inner.lock();
        let document = engine.open_document(path)?;
        let count = document.page_count()?;

        for index in 0..count {
            let page = unsafe { (engine.load_page)(document.raw, index as i32) };
            if page.is_null() {
                return Err(anyhow!("无法打开 PDF 第 {} 页", index + 1));
            }
            let page_guard = PageGuard {
                engine: &engine,
                raw: page,
            };
            let width_points = unsafe { (engine.get_page_width)(page_guard.raw) };
            let height_points = unsafe { (engine.get_page_height)(page_guard.raw) };
            if width_points <= 0.0 || height_points <= 0.0 {
                return Err(anyhow!("PDF 第 {} 页尺寸无效", index + 1));
            }
            let (width, height) = render_dimensions(width_points, height_points, dpi);
            let bitmap =
                unsafe { (engine.bitmap_create)(width, height, FPDF_BITMAP_BGRA, null_mut(), 0) };
            if bitmap.is_null() {
                return Err(anyhow!("创建 PDF 第 {} 页渲染缓冲区失败", index + 1));
            }
            let bitmap_guard = BitmapGuard {
                engine: &engine,
                raw: bitmap,
            };
            unsafe {
                (engine.bitmap_fill_rect)(bitmap_guard.raw, 0, 0, width, height, 0xFFFF_FFFF);
                (engine.render_page_bitmap)(
                    bitmap_guard.raw,
                    page_guard.raw,
                    0,
                    0,
                    width,
                    height,
                    0,
                    FPDF_ANNOT | FPDF_LCD_TEXT | FPDF_PRINTING,
                );
            }
            let stride = unsafe { (engine.bitmap_get_stride)(bitmap_guard.raw) };
            let buffer = unsafe { (engine.bitmap_get_buffer)(bitmap_guard.raw) } as *const u8;
            if buffer.is_null() || stride <= 0 {
                return Err(anyhow!("读取 PDF 第 {} 页渲染结果失败", index + 1));
            }
            let length = stride as usize * height as usize;
            let rendered = RenderedPage {
                width,
                height,
                stride,
                bgra: unsafe { slice::from_raw_parts(buffer, length) },
            };
            callback(index, &rendered)?;
        }
        Ok(count)
    }
}

struct PageGuard<'a> {
    engine: &'a Pdfium,
    raw: FpdfPage,
}

impl Drop for PageGuard<'_> {
    fn drop(&mut self) {
        unsafe { (self.engine.close_page)(self.raw) };
    }
}

struct BitmapGuard<'a> {
    engine: &'a Pdfium,
    raw: FpdfBitmap,
}

impl Drop for BitmapGuard<'_> {
    fn drop(&mut self) {
        unsafe { (self.engine.bitmap_destroy)(self.raw) };
    }
}

fn validate_pdf_header(path: &Path) -> Result<()> {
    let mut file = File::open(path).context("打开打印文件失败")?;
    let mut header = [0u8; 5];
    file.read_exact(&mut header)
        .context("打印文件为空或内容不完整")?;
    if &header != b"%PDF-" {
        return Err(anyhow!("打印文件不是有效的 PDF"));
    }
    Ok(())
}

fn render_dimensions(width_points: f32, height_points: f32, dpi: u32) -> (i32, i32) {
    let mut width = (width_points / 72.0 * dpi as f32).ceil().max(1.0);
    let mut height = (height_points / 72.0 * dpi as f32).ceil().max(1.0);
    const MAX_DIMENSION: f32 = 8_000.0;
    const MAX_PIXELS: f32 = 40_000_000.0;
    let dimension_scale = (MAX_DIMENSION / width.max(height)).min(1.0);
    width *= dimension_scale;
    height *= dimension_scale;
    let pixel_scale = (MAX_PIXELS / (width * height)).sqrt().min(1.0);
    width *= pixel_scale;
    height *= pixel_scale;
    (width.round() as i32, height.round() as i32)
}

fn extract_embedded_pdfium() -> Result<PathBuf> {
    let mut directories = Vec::new();
    if let Some(path) = env::var_os("LOCAL_PRINTER_SERVICE_RUNTIME_DIR") {
        directories.push(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("LOCALAPPDATA") {
        directories.push(
            PathBuf::from(path)
                .join("LocalPrinterService")
                .join("runtime"),
        );
    }
    if let Some(path) = env::var_os("APPDATA") {
        directories.push(
            PathBuf::from(path)
                .join("LocalPrinterService")
                .join("runtime"),
        );
    }
    directories.push(env::temp_dir().join("LocalPrinterService").join("runtime"));
    directories.dedup();

    let mut failures = Vec::new();
    for directory in directories {
        match extract_embedded_pdfium_to(&directory) {
            Ok(path) => return Ok(path),
            Err(error) => failures.push(format!("{}: {error:#}", directory.display())),
        }
    }
    Err(anyhow!(failures.join("；")))
}

fn extract_embedded_pdfium_to(directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory).context("创建 PDFium 运行目录失败")?;
    let target = directory.join(EMBEDDED_PDFIUM_FILE);
    if pdfium_file_is_current(&target) {
        return Ok(target);
    }

    let temporary = directory.join(format!(
        "{}.{}.tmp",
        EMBEDDED_PDFIUM_FILE,
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)
        .context("创建 PDFium 临时文件失败")?;
    file.write_all(EMBEDDED_PDFIUM)
        .context("写入内置 PDFium 失败")?;
    file.sync_all().context("保存内置 PDFium 失败")?;
    drop(file);

    if target.exists() {
        fs::remove_file(&target).context("替换旧 PDFium 失败")?;
    }
    if let Err(error) = fs::rename(&temporary, &target) {
        if pdfium_file_is_current(&target) {
            let _ = fs::remove_file(&temporary);
            return Ok(target);
        }
        let _ = fs::remove_file(&temporary);
        return Err(error).context("安装内置 PDFium 失败");
    }
    Ok(target)
}

fn pdfium_file_is_current(path: &Path) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.len() == EMBEDDED_PDFIUM.len() as u64)
        .unwrap_or(false)
}

fn pdfium_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = env::var_os("PDFIUM_DLL") {
        candidates.push(PathBuf::from(path));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("pdfium.dll"));
            candidates.push(dir.join("resources").join("pdfium.dll"));
        }
    }
    if let Ok(current) = env::current_dir() {
        candidates.push(
            current
                .join("vendor")
                .join("pdfium")
                .join("bin")
                .join("pdfium.dll"),
        );
    }
    candidates.push(PathBuf::from("pdfium.dll"));
    candidates
}

#[cfg(test)]
mod tests {
    use super::{render_dimensions, PdfEngine};

    #[test]
    fn bundled_pdfium_loads() {
        PdfEngine::load().expect("bundled PDFium must load");
    }

    #[test]
    fn render_dimensions_preserve_orientation_and_bound_memory() {
        let (portrait_w, portrait_h) = render_dimensions(595.0, 842.0, 300);
        assert!(portrait_h > portrait_w);
        assert!((portrait_w as i64 * portrait_h as i64) <= 40_000_000);

        let (landscape_w, landscape_h) = render_dimensions(842.0, 595.0, 300);
        assert!(landscape_w > landscape_h);
        assert!((landscape_w as i64 * landscape_h as i64) <= 40_000_000);
    }
}
