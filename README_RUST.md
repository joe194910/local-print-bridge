# 本地打印服务 2.0（Rust）

新版程序保留原 Java 项目、旧 JAR 和旧源码作为回滚基线，在同一目录新增 Rust 实现。现有网页端不需要修改端口、路径、HTTP 方法或 JSON 字段。

## 固定兼容契约

- 仅监听 `127.0.0.1:19528`
- `GET /api/printers`：直接返回打印机名称字符串数组
- `POST /api/print`：接收 `printerName`、`filePathOrUrl`
- 每次打印请求只提交 1 份
- 打印成功返回非空 JSON；成功表示任务已进入 Windows 打印队列
- 支持 `OPTIONS` 预检，以及 `Authorization`、`Content-Type`、`X-Menu-Id`、`X-Page-Path`

新增但不影响旧接口：`GET /api/health`。

## 桌面应用能力

- egui 管理界面：服务状态、打印机、任务、请求日志、设置和诊断
- wgpu 渲染；Windows 10/11 优先 DX12，Windows 7 自动限制为 OpenGL 后端
- 系统托盘、单实例、开机登录启动
- 日志按天保存到 `%APPDATA%\LocalPrinterService\logs`
- `localhost`、`*.localhost`、`127.x.x.x`、`[::1]` 本机网页来源自动通过，无需授权
- 非本机网页来源仍可在“服务设置”中加入兼容白名单
- 点击最小化或右上角 X 会隐藏到托盘；右键托盘选择“退出并关闭打印服务”才会停止服务并释放 19528 端口

## 打印实现

程序使用 Windows 打印机 API 获取当前用户可见的本地和网络打印队列。PDF 使用内嵌在 EXE 中的 PDFium 109.0.5406 渲染为 BGRA 页面，再通过 Windows GDI 按可打印区域等比例缩放并提交队列，不依赖 Adobe Reader、浏览器或 Office。首次运行时程序会自动将运行库释放到当前用户的应用数据目录，不需要手动复制或配置。

下载支持 HTTP/HTTPS、跳转、中文 URL、签名查询参数、大小限制、18 秒总下载预算和有限重试。日志会移除 URL 查询参数，不记录签名密钥。

## 构建

构建机需要：

1. Windows x64
2. MSVC C++ Build Tools 与 Windows SDK
3. Rustup

运行：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

脚本会固定安装/使用 Rust 1.77.2、下载并校验 PDFium、运行测试，并在项目根目录生成可直接分发的单文件：

`一键打印获取打印机.exe`

## 运行与配置

只需将 `一键打印获取打印机.exe` 复制到目标电脑并双击运行。PDFium 已内嵌，默认配置会在首次运行时自动生成，接收方不需要准备 DLL 或配置文件。

从 `localhost`、`127.x.x.x` 或 `[::1]` 打开的业务网页可直接访问服务，不会再出现授权提示。只有从非本机域名打开的旧页面才需要加入兼容白名单。

配置保存到：

`%APPDATA%\LocalPrinterService\config.toml`

## Windows 7 说明

- Rust 固定为 1.77.2，避免 Rust 1.78 及之后普通 Windows 目标提高最低系统要求。
- PDFium 固定为 Chromium 109 / Build 5406，属于 Chrome 仍支持 Windows 7 的版本线。
- 默认仍使用 wgpu 的 OpenGL 后端；目标电脑显卡驱动需要提供可用的 OpenGL 实现。
- 如果极老显卡无法初始化 wgpu，可运行发布包中的 `Start-Win7-Compat.cmd`，使用 egui 的 Glow 兼容渲染器；HTTP 和打印功能不变。

必须在真实 Win7 电脑和实际打印机驱动上完成上线前回归。构建通过不能替代物理打印输出、驱动状态和纸张尺寸测试。

## 已自动验证

- Rust 1.77.2 完整编译
- 本机回环网页 Origin 自动通过；非本机来源精确匹配，拒绝 `*` 通配符
- URL 签名参数不进入日志
- PDF 页面渲染尺寸保持横/纵方向并限制内存
- 随包 PDFium 可被动态加载
- 服务绑定固定端口、`GET /api/printers` 返回 JSON、关闭后端口不可连接

