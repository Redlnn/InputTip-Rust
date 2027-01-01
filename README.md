# InputTip

原生 Rust 编写的 Windows 10/11 光标旁输入法状态浮窗提示工具。在切入输入框或切换中/英/日/韩及大小写状态时，于文本光标旁即时弹出轻量浮窗，打字或超时后平滑淡出。

## 核心特性

- **极简双进程架构，极低常驻开销**
  - 后台守护进程 `input-tip.exe` 仅依赖纯 CPU SDF 抗锯齿渲染 + DirectWrite 文字栅格化 + Win32 API，不加载 WebView，不常驻 GPU/D3D 渲染上下文。
  - 图形化设置面板 `input-tip-settings.exe` 按需启动，关闭后彻底释放内存；通过共享 `AppUserModelID` 与守护进程在任务管理器中清晰归组。
- **精细输入状态区分（`中` / `a` / `A` / `EN` / `⇪` / `あ` / `가`）**
  - 明确区分「中文输入法内的英文 / 大写（`a` / `A`）」与「纯英文键盘布局 / 大写锁定（`EN` / `⇪` 箭头）」，同时支持日语平假名/片假名与韩语。
- **Windows TSF 输入法识别 + 内置特征表 + 自定义规则覆盖**
  - 基于 `ITfInputProcessorProfileMgr` 精准识别共享同一 `HKL (0x08040804)` 的多款中文输入法，隔离各自学习状态，内置 13 项常见输入法特征（微软拼音、微软五笔、微软繁体注音/仓颉/速成、小狼毫 Rime、微信输入法、搜狗、百度、QQ、手心、讯飞、冰凌/极点/谷歌拼音、日文 IME 与韩文 IME）。
  - 设置页内置**实时码值查看器**（实时展示焦点窗口进程、TSF CLSID / DLL、`open` 状态码、`conv` 转换码与判定来源），支持置顶观察、一键捕获规则与自定义表达式（单值、多值 `1/1025`、`odd`、`even`、位掩码 `&1`）。
- **多层级光标定位与鼠标跟随回退**
  - 按优先级采用 Win32 `GetGUIThreadInfo`、UI Automation（`TextPattern2` / `TextPattern` / `WpfCaret` / 单行搜索框估算）及 MSAA `OBJID_CARET`，兼容原生编辑器、Chromium/Electron、WPF、终端及 WinUI/XAML 应用。
  - 可选开启「无法获取光标时在鼠标旁显示」：在拿不到光标位置或关闭全屏自动静默时，改在鼠标指针旁弹出并 60fps 跟随鼠标；触控隐藏鼠标光标时自动暂停鼠标回退而不误判为游戏锁鼠。
- **只读反作弊避让与游戏保护**
  - 零注入、不打开游戏进程句柄（全程仅使用只读进程快照与内核驱动名列表）。
  - 检测到配置列表中的反作弊 `.exe` 或内核驱动 `.sys` 时，自动卸载全部全局钩子与 UIA 监听并暂停（或直接退出），关闭游戏后自动恢复；支持全屏静默与鼠标锁定静默。
- **多套视觉预设与系统原生材质**
  - 内置 **Fluent 胶囊**、**macOS 胶囊**、**Win8 经典**三套预设，支持 Windows 11 原生云母（Mica）/ Windows 10 亚克力（Acrylic）与纯色模式、系统深浅色自适应、交互式实时预览与自由定制配色、尺寸、宽高比、圆角与内边框。

## 使用说明

1. 将 `input-tip.exe` 与 `input-tip-settings.exe` 放在同一目录下。
2. 双击运行 `input-tip.exe`，程序会驻留在系统托盘（内置防多开互斥锁）。
3. 左键点击或右键托盘图标打开设置窗口；右键菜单也支持快速暂停/恢复与切换视觉预设。

### 配置文件与便携模式

- **便携模式（默认）**：放在 `Program Files` 之外的任意目录，或同级目录已存在 `config.toml` 时，配置与设置窗口位置状态均保存在程序同级目录下，不写入系统目录。
- **安装目录模式**：当程序安装于 `Program Files` / `Program Files (x86)` 且同级目录无 `config.toml` 时，配置与设置窗口位置状态自动保存至 `%APPDATA%\InputTipRs\`。
- 配置保存采用同目录临时文件 + `sync_all` + 原子替换；若手工编辑导致 TOML 格式损坏，原文件会自动备份为 `config.toml.bak` 而不会被静默覆盖。

### 关于 Windows 11 开始菜单 / 任务栏搜索的层级说明

在 Windows 11 上，开始菜单与任务栏搜索面板运行在高于普通 `HWND_TOPMOST` 的系统 `ZBID_IMMERSIVE_INACTIVEMOBODY` 层级，未签名的普通权限进程无法在其上方置顶显示（这是 Windows DWM 安全机制，并非管理员权限能解决）。

- **未签名默认运行**：程序会在运行时检查进程令牌（`TokenUIAccess`）；不具备 `uiAccess` 时会自动跳过任务栏搜索与开始菜单搜索框，避免浮窗被系统界面遮挡或产生无效探测（普通文件资源管理器窗口、地址栏与重命名不受影响）。
- **开启签名 + `uiAccess` 运行**：若希望浮窗在开始菜单与任务栏搜索框上方生效，可设置 `INPUTTIP_UIACCESS=1` 编译，使用受信任证书签名后放入 `C:\Program Files\` 目录运行，程序会自动识别 `TokenUIAccess` 并开启支持：

```powershell
$env:INPUTTIP_UIACCESS = "1"
cargo build --release
```

## 从源码构建

### 环境要求

- Windows 10 / 11 (x64)
- Rust 工具链（`edition = 2024`，推荐最新 stable，`x86_64-pc-windows-msvc` 或 `x86_64-pc-windows-gnullvm`）

### 构建与测试

```powershell
# 编译 Release 版本（产物位于 target/release/input-tip.exe 和 input-tip-settings.exe）
cargo build --release

# 运行核心库、守护进程与设置界面单元测试
cargo test --lib
cargo test --bin input-tip
cargo test --bin input-tip-settings -- --test-threads=1

# 静态检查
cargo clippy --all-targets -- -D warnings
```

## 开源协议

本项目基于 [AGPL-3.0-only](LICENSE) 协议开源。
