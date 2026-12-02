# LocalPrintBridge（本地打印桥）

LocalPrintBridge 是一个面向 Windows 的本地 PDF 打印桥接服务。它在业务网页与 Windows 打印队列之间提供稳定的 HTTP 接口，并附带桌面管理界面，用于查看服务状态、刷新打印机、追踪打印任务和调整运行配置。

当前版本：`2.0.2`

## 界面预览

### 运行概览

![LocalPrintBridge 运行概览](artifacts/app-overview.png)

### 打印机列表

![LocalPrintBridge 打印机列表](artifacts/app-printers.png)

### 服务设置

![LocalPrintBridge 服务设置](artifacts/app-settings.png)

> 界面会随版本持续优化，具体功能与显示内容以当前发行版本为准。

## 主要能力

- 仅监听本机回环地址 `127.0.0.1:19528`，不直接暴露到局域网或公网。
- 通过 Windows Print Spooler API 实时读取本地及已连接的打印队列。
- 接收本地 PDF 路径或 HTTP/HTTPS PDF 地址并提交到指定打印机。
- 使用 PDFium 渲染 PDF，通过 Windows GDI 按可打印区域等比例输出。
- 不依赖 Adobe Reader、浏览器、Office 或系统默认 PDF 查看器。
- 提供服务概览、打印机列表、打印任务、请求日志、设置和诊断页面。
- 支持系统托盘、单实例运行、开机启动和最小化到托盘。
- 启动时异步检查官方发布版本，发现新版后可在应用内下载安装并自动重启。
- 支持 Windows 10/11，并保留 Windows 7 兼容构建方案。
- 对下载地址日志进行脱敏，不记录 URL 查询参数中的签名信息。

## 工作流程

```text
业务网页
   │ HTTP 请求
   ▼
127.0.0.1:19528
   │
   ├─ 获取 Windows 打印队列
   ├─ 下载或读取 PDF
   ├─ PDFium 渲染页面
   └─ Windows GDI 提交打印任务
                  │
                  ▼
            Windows 打印队列
```

## 快速开始

### 直接运行

1. 下载发布包中的 `一键打印获取打印机.exe`。
2. 双击运行程序。
3. 确认界面显示“服务正常”。
4. 访问 `http://127.0.0.1:19528/api/health` 检查服务状态。

PDFium 已嵌入可执行文件。首次启动时程序会自动准备运行环境，并在以下位置生成用户配置：

```text
%APPDATA%\LocalPrinterService\config.toml
```

日志默认保存到：

```text
%APPDATA%\LocalPrinterService\logs
```

### 窗口与托盘行为

- 点击最小化或窗口右上角关闭按钮时，主界面隐藏到系统托盘，打印服务继续运行。
- 右键托盘图标选择“打开主界面”可恢复窗口。
- 选择“退出并关闭打印服务”才会退出进程并释放 `19528` 端口。
- 再次运行同版本程序会恢复已有主界面。
- 运行不同版本时，新版本会尝试退出旧实例、等待端口释放后再接管服务。

## HTTP API

基础地址：

```text
http://127.0.0.1:19528
```

### 健康检查

```http
GET /api/health
```

响应示例：

```json
{
  "code": 200,
  "msg": "服务正常",
  "data": {
    "service": "local-printer-service",
    "version": "2.0.2",
    "address": "127.0.0.1:19528",
    "printerCount": 3
  }
}
```

### 获取打印机列表

```http
GET /api/printers
```

接口会调用 Windows 打印 API 重新获取当前用户可见的打印队列，而不是读取应用内的历史缓存。

响应示例：

```json
[
  "Microsoft Print to PDF",
  "HP LaserJet Professional"
]
```

> Windows 可能保留已经安装但当前离线的打印队列。列表中存在某个名称并不等于对应物理设备一定在线。

### 提交打印任务

```http
POST /api/print
Content-Type: application/json
```

请求示例：

```json
{
  "printerName": "HP LaserJet Professional",
  "filePathOrUrl": "https://example.com/files/invoice.pdf"
}
```

`filePathOrUrl` 支持：

- 本机 PDF 绝对路径；
- HTTP/HTTPS 文件地址；
- 包含中文字符的 URL；
- 带临时签名查询参数的下载地址；
- HTTP 重定向。

成功响应示例：

```json
{
  "code": 200,
  "msg": "打印任务已提交",
  "data": {
    "jobId": "9c79965373844749a270dd81d8f5fd86",
    "windowsJobId": 42
  }
}
```

成功表示任务已经进入 Windows 打印队列，不代表纸张已经完成物理输出。

### CORS

以下本机网页来源自动允许，无需加入白名单：

- `localhost`；
- `*.localhost`；
- `127.x.x.x`；
- `[::1]`。

其他网页来源必须在服务设置或配置文件的 `allowed_origins` 中精确配置。程序拒绝使用 `*` 通配符。

支持 `OPTIONS` 预检及以下请求头：

- `Authorization`；
- `Content-Type`；
- `X-Menu-Id`；
- `X-Page-Path`。

## 配置说明

可以从 [`config.example.toml`](config.example.toml) 复制配置，或者直接在桌面应用的“服务设置”页面修改。

| 配置项 | 默认值 | 说明 |
| --- | ---: | --- |
| `allowed_origins` | 本地开发地址 | 非本机网页来源白名单 |
| `max_download_mb` | `100` | 单个 PDF 最大下载体积 |
| `connect_timeout_secs` | `5` | 建立网络连接的超时时间 |
| `download_timeout_secs` | `18` | 单次下载读取超时时间 |
| `download_retries` | `3` | 下载失败后的最大尝试次数 |
| `retry_delay_ms` | `800` | 下载重试间隔 |
| `max_parallel_printers` | `4` | 并发打印协调上限 |
| `log_retention_days` | `14` | 本地日志保留天数 |
| `start_with_windows` | `false` | 登录 Windows 后自动启动 |
| `start_minimized` | `false` | 自动启动时隐藏到托盘 |
| `render_dpi` | `300` | PDF 打印渲染 DPI |

软件更新地址固定在官方发布渠道，不需要用户配置，也不会在界面中展示代码托管平台信息。最新版仅显示下载图标；检测到新版后显示“更新”，点击即可查看下载进度并自动完成替换和重启。

## 构建项目

### 构建环境

- Windows x64；
- MSVC C++ Build Tools；
- Windows SDK；
- Rustup；
- Rust `1.77.2`。

项目通过 [`rust-toolchain.toml`](rust-toolchain.toml) 固定工具链，以保留 Windows 7 目标兼容性。

### 一键构建

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

构建脚本会准备 PDFium、运行测试并生成 release 可执行文件。

### 手动构建与测试

```powershell
cargo test --locked
cargo build --release --locked
```

## 项目结构

```text
assets/                 应用图标与 Windows 资源
scripts/                构建、PDFium 下载和兼容启动脚本
src/app.rs              egui 桌面界面与托盘交互
src/http_server.rs      本地 HTTP API
src/printers.rs         Windows 打印机枚举与状态判断
src/printing.rs         Windows 打印队列提交
src/pdf.rs              PDFium 加载与页面渲染
src/runtime.rs          服务生命周期与后台任务
src/single_instance.rs  单实例、窗口唤醒和版本接管
vendor/pdfium/          固定版本的 PDFium 运行库与头文件
```

仓库中还保留了早期 Java 实现，作为接口兼容和回滚参考；当前发布版本以 Rust 实现为准。

## Windows 7 兼容说明

- Rust 固定为 `1.77.2`，避免较新普通 Windows 目标提高最低系统版本要求。
- PDFium 固定在 Chromium 109 / Build 5406 版本线。
- Windows 7 默认使用 OpenGL 后端，显卡驱动必须提供可用的 OpenGL 实现。
- 如果旧显卡无法初始化默认渲染器，可运行发布目录中的 `Start-Win7-Compat.cmd`。
- Windows 7 支持必须在真实系统、实际打印机驱动及目标纸张规格上完成上线前回归。

## 安全设计

- HTTP 服务只绑定 `127.0.0.1`。
- 打印机名称必须与 Windows 中的队列名称精确匹配。
- 打印请求正文限制为 `64 KiB`。
- PDF 下载具有体积、连接时间、读取时间及重试次数限制。
- 日志记录下载来源时会移除 URL 查询参数，避免泄露临时签名和访问令牌。
- 非本机网页来源采用精确 Origin 白名单，不接受通配授权。
- 不要将真实业务密钥、签名 URL 或用户配置文件提交到仓库。

## 发布建议

源码提交到 Git 仓库；编译后的 EXE、安装程序和校验文件建议通过 GitHub Releases 发布，不直接提交到源码分支。

推荐的 Release 附件命名：

```text
LocalPrintBridge_<版本号>_x64-setup.exe
LocalPrintBridge_<版本号>_x64-setup.exe.sha256
```

## 常见问题

### 列表里有打印机，但打印失败

Windows 会保留已安装的离线打印队列。请先检查设备电源、网络、驱动状态和 Windows 打印队列中的错误信息。

### 网页无法访问接口

确认程序正在运行，并检查：

```text
http://127.0.0.1:19528/api/health
```

如果健康接口正常但业务网页请求被拒绝，请检查网页 Origin 是否属于本机来源，或将准确来源加入 `allowed_origins`。

### 端口被占用

程序固定使用 `127.0.0.1:19528`。请退出旧版本打印服务，或检查是否有其他应用正在监听该端口。程序不会结束无法确认身份的第三方进程。

### 最小化后找不到窗口

在 Windows 系统托盘中找到“本地打印服务”图标，右键选择“打开主界面”。再次双击同版本 EXE 也会唤醒已有窗口。

## 贡献

欢迎通过 Issue 报告问题。提交问题时建议附上：

- Windows 版本；
- 打印机型号及驱动版本；
- 应用版本；
- 问题发生时间；
- 已脱敏的日志片段；
- 可复现步骤。
