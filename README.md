<div align="center">

# InputTip

**落笔之前，一眼看清当前输入法。**

Windows 10/11 光标旁输入法状态浮窗 — 轻量、跟手、零打扰。

<p align="center">
  <a href="https://github.com/Redlnn/InputTip-Rust/releases"><img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4?logo=windows11&logoColor=white" alt="Windows 10/11 x64" /></a>&nbsp;
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Built%20with-Rust-DEA584?logo=rust&logoColor=white" alt="Built with Rust" /></a>&nbsp;
  <a href="https://github.com/Redlnn/InputTip-Rust/actions/workflows/ci.yml"><img src="https://github.com/Redlnn/InputTip-Rust/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>&nbsp;
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue" alt="AGPL-3.0" /></a>
</p>

<img src="assets/hero-preview.webp" alt="InputTip 预览" width="840" />

</div>

---

## ✨ 为什么选择 InputTip

- **⚡ 轻到感觉不到存在**：后台常驻几乎不占内存与电量，平时安静待在系统托盘；设置窗口随用随开，关掉即释放。
- **🎯 走到哪，跟到哪**：浏览器、聊天软件、办公文档、编辑器还是命令行，切入输入框或切换中英日韩与大小写瞬间弹出，一打字就平滑消失；实在拿不到光标时也能切到鼠标旁跟随。
- **🧠 真正懂常见输入法**：明确区分「中文输入法里的英文 / 大写」和「纯英文键盘 / 大写锁定」，开箱适配微软拼音与五笔、小狼毫、微信、搜狗、百度、QQ、手心、讯飞及日韩输入法；遇到小众输入法还能在设置里一键捕获规则。
- **🛡️ 打游戏零打扰**：全屏与锁鼠场景自动静默；检测到常见游戏反作弊时自动暂停避让，退出游戏后自动恢复，放心常驻后台。
- **🎨 颜值在线，所见即所得**：内置 **macOS 胶囊**、**Fluent**、**Win8 经典**三套预设，自适应系统深浅色，配色、大小、圆角和偏移都能实时预览微调。

---

## 🚀 快速开始

前往 [Releases](https://github.com/Redlnn/InputTip-Rust/releases) 下载对应版本，无需安装任何运行库：

| 版本 | 文件 | 特点 | 配置存放位置 |
| --- | --- | --- | --- |
| **安装版**（推荐） | `InputTip-Setup-windows-x64.exe` | 开箱即用、默认免管理员弹窗，升级与卸载自动停服 | `%APPDATA%\InputTipRs\config.toml` |
| **便携版**（绿色） | `InputTip-portable-windows-x64.zip` | 解压即用，配置随文件夹一起备份/迁移 | 程序同目录 `config.toml` |

- **首次启动**会自动弹出设置窗口方便快速挑选样式；日常与开机自启仅静默驻留托盘。
- **调出设置**只需左键点击托盘图标，或再次点击开始菜单 / 桌面 **InputTip** 图标；右键托盘可一键暂停或切换风格。

<details>
<summary><b>更多说明：便携模式规则、命令行参数与 Win11 开始菜单说明</b></summary>

- **便携 / 安装自动识别**：同目录存在 `.portable` / `portable` / `portable.txt` 或 `config.toml` 时走便携模式；安装器安装的目录自动使用 `%APPDATA%\InputTipRs\`，可在设置「关于」页查看当前模式。
- **命令行参数**：`input-tip.exe` 支持 `--settings`（打开设置）、`--silent` / `--autostart`（禁用首次弹窗）、`--exit`（优雅退出运行中的守护与设置进程）、`--debug-log <path>`（输出调试日志）。
- **Win11 开始菜单 / 任务栏搜索**：系统默认阻止未签名普通进程覆盖在开始菜单搜索框上方，InputTip 会自动避让避免被遮挡；若需覆盖显示，可用 `$env:INPUTTIP_UIACCESS = "1"` 编译并完成受信任代码签名后安装至 `C:\Program Files\`。

</details>

---

## 🛠️ 从源码构建

需要 Windows 10/11 (x64) 与最新 stable Rust 工具链：

```powershell
# 编译 Release
cargo build --release

# 一键编译并打包安装包 + 便携版 ZIP（输出至 dist/，需 Inno Setup 6/7）
.\installer\build.ps1

# 运行检查与测试
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --lib
cargo test --locked --bin input-tip
cargo test --locked --bin input-tip-settings -- --test-threads=1
```

---

## 📄 开源协议

基于 [AGPL-3.0-only](LICENSE) 协议开源。
