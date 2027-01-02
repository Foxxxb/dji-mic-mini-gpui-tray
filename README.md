# DJI Mic Mini GPUI Tray

[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](LICENSE)

在 Windows 任务栏上实时显示 DJI Mic Mini 发射器电量的桌面小工具，使用 Rust + [GPUI Kit](https://crates.io/crates/gpui-kit) 构建。

任务栏里的电量胶囊直接嵌入 `Shell_TrayWnd`（与 Argus 等任务栏监控相同的做法），不是桌面右下角的悬浮窗；同时提供一个可开合的精简电量面板。

## 截图

任务栏电量胶囊（6 个圆点表示剩余格数，图中为 4/6）：

![任务栏电量胶囊](docs/screenshots/taskbar.png)

在任务栏中的实际位置（右侧为其他任务栏组件）：

![任务栏中的电量胶囊](docs/screenshots/taskbar-wide.png)

| 电量面板 | 设置 |
|---|---|
| ![电量面板](docs/screenshots/panel.png) | ![设置](docs/screenshots/settings.png) |

## 功能

- **任务栏内嵌电量胶囊**：直接排在任务栏系统托盘左侧的空闲位置，用 6 个圆点表示剩余电量格数（满电 6 个点，1 格时只剩 1 个点，空电 0 个点并转暗红），充电时变绿、低电变红、中电变琥珀；悬停高亮。
- **托盘图标**：默认显示剩余格数徽章（如 `5/6`，充电绿 / 1 格及以下红 / 2 格琥珀 / 其它蓝），也可切换为按格数填充的电池图形，并可被"提升"到任务栏直接显示。
- **精简面板**：左键点击任务栏电量胶囊（或托盘图标）弹出，仅显示关键信息：连接状态、发射器编号、6 个圆点表示剩余格数、`x/6`、充电状态和更新时间。`Esc` 或右上角关闭按钮收起，再次点击重新打开。
- **右键菜单**：显示面板 / 图标上显示电量数字（切换托盘图标样式）/ 设置… / 退出。
- **设置**：面板右上角「设置」或托盘右键菜单「设置…」打开设置窗口，可开关**开机自启**（写入当前用户 `Run` 注册表项，立即生效）。
- **单实例**：重复启动会直接退出。
- **断线重连**：接收器拔出或发射器关机后自动重连，状态实时刷新。

## 使用说明

- 左键点击任务栏上的电量胶囊或托盘图标：开合电量面板（面板锚定在任务栏组件上方）。
- 面板内按 `Esc` 或点右上角 `✕`：收起面板；点「设置」打开设置窗口。
- 右键任务栏电量胶囊或托盘图标：弹出菜单（显示面板 / 图标上显示电量数字 / 设置… / 退出）。
- 设置窗口：开关「开机自启」，立即写入或删除 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的 `DjiMicMiniGpuiTray` 项。

## 电量档位

DJI Mic Mini 接收器通过 USB 厂商接口 `MI_06` 推送的 v2 状态帧里，每个发射器的电量字段只有 3 个 bit（`(byte >> 2) & 0x07`），有效读数为 1–7（0 未出现过，视为不可达）：

| 固件读数 | 含义 | 界面剩余格数 | 圆点 |
|---|---|---|---|
| 1 | 满电 | 6/6 | 6 个全亮 |
| 2 | 偏满 | 5/6 | 亮 5 个 |
| 3 | 中等偏上 | 4/6 | 亮 4 个 |
| 4 | 中等 | 3/6 | 亮 3 个 |
| 5 | 中等偏低 | 2/6 | 亮 2 个（琥珀） |
| 6 | 低电（官方 App 低电警告对应此档） | 1/6 | 亮 1 个（红） |
| 7 | 空电，即将关机前的最终读数 | 0/6 | 全灭并转暗红 |

也就是说固件有 7 个有效读数，其中 7 表示"空/即将关机"，真正表示剩余电量的档位是 **6 档**，界面统一按 `x/6` 和 6 个圆点展示，**不做百分比估算**。充电位与档位相互独立（可能同时为"空电 + 充电中"）。接收器自身电量不在 v2 状态帧里（已知的 v1 心跳帧同样没有该字段），无法读取，界面也不显示。

## 首次使用：绑定 WinUSB 驱动（只需一次）

接收器的 `MI_06` 厂商接口在 Windows 下没有内置驱动，必须先用本仓库/安装目录里的 `driver/` 脚本把它绑定到系统自带的 `winusb.sys`，否则程序读不到设备（`--probe` 会报 `打开设备失败`）。

1. 确认 DJI Mic Mini 接收器已通过 USB 插在电脑上。
2. 打开 `driver` 目录（源码仓库里的 `driver/`，或安装目录 `G:\GoogleDownload\DJIMicMiniGPUITray\driver\`）。
3. **右键 `install_winusb.bat` → 以管理员身份运行**。脚本会：生成本地自签名证书并信任 → 用 `djimic_winusb.inf` 把 `USB\VID_2CA3&PID_4011&MI_06` 绑定到 `winusb.sys` → 检查设备状态 → 尝试运行 `dji-mic-gpui-tray.exe --probe` 验证能读到电量。
4. 之后直接双击桌面快捷方式即可运行。需要撤销绑定时，右键 `uninstall_winusb.bat` → 以管理员身份运行。

说明：

- 如果之前已经运行过原 Python 版 `DJIMicMiniTray-v1.0.0-win64\driver\install_winusb.bat`，驱动已经绑定，**不需要重复运行**，直接运行本程序即可。
- 该驱动脚本只把接口重定向到微软自带的 `winusb.sys`，不会修改接收器固件，也不会改变设备上报的帧格式或电量字段。
- `driver/` 下的脚本来自原项目 [dji-mic-mini-monitor](https://github.com/hogancv)（MIT License，见 `driver/LICENSE`），仅将安装后的验证步骤改为调用本项目的 `--probe`；本项目其余代码仍按 MITNC-1.1 授权。

## 在 Smooth 任务栏中显示（可选）

如果使用 [Smooth](https://github.com/fursonek/smooth) 替代 Windows 任务栏，Explorer 的任务栏会被隐藏，本程序内嵌在任务栏里的 6 点胶囊不会显示。此时程序会把电量状态同步写到一个本地 JSON 文件：

```
%LOCALAPPDATA%\DjiMicMiniGpuiTray\smooth.json
```

可用 `dji-mic-gpui-tray.exe --smooth-path` 打印完整路径。文件内容形如：

```json
{"name":"DJI Mic Mini","maker":"DJI Mic","windows":[{"label":"TX1","used":2,"of":6}]}
```

`used` 是已消耗的格数（`6 - 剩余格数`），`of` 是 6；Smooth 的 `count = "left"` 模式会显示剩余百分比。

在 Smooth 中启用：

1. 打开 *Settings → AI limits → Something else*，填入上面的 `smooth.json` 路径（或编辑 `%LOCALAPPDATA%\Smooth\config.toml` 的 `[ai] sources`，加入该路径字符串）；
2. 确认栏上有 `ai` 岛（`config.toml` 的 `[bar] right` 列表包含 `"ai"`）；
3. `[ai] detail = "names"` 时栏上显示圆环 + `DJI Mic Mini 67%`（剩余电量百分比），`detail = "rings"` 时只显示圆环。

Smooth 会监听该文件，电量变化后立即刷新。注意这是 Smooth 的 AI limits 岛，显示形式固定为圆环和百分比，不是 6 个圆点；如需完全原生样式需要修改 Smooth 源码。

## 环境要求

- Windows 10 / 11 x64
- DJI Mic Mini 接收器（一发一收 / 两发一收均可），USB 连接电脑
- 接收器的厂商接口 `VID_2CA3 & PID_4011` 的 `MI_06` 需要绑定 **WinUSB** 驱动（Windows 默认没有该接口驱动；仓库和安装目录的 `driver/` 已附带一键绑定/卸载脚本，见下一节）。音频与 HID 接口不受影响。
- 构建需要 Rust 工具链（stable，edition 2024）；若依赖编译需要 CMake，请确保 `cmake` 在 `PATH` 中。

## 下载

前往 [Releases](https://github.com/Foxxxb/dji-mic-mini-gpui-tray/releases) 下载最新预编译包（如 `DJIMicMiniGPUITray-v0.1.1-win64.zip`），解压后按包内 `使用说明.txt` 运行；也可以按下面的步骤自行构建。

## 构建与运行

```powershell
cargo build --release
.\target\release\dji-mic-gpui-tray.exe
```

本机已安装到 `G:\GoogleDownload\DJIMicMiniGPUITray\`（`dji-mic-gpui-tray.exe` + `icon.ico`），桌面快捷方式 **DJI Mic Mini 电量** 指向该目录下的 exe，双击即可运行；也可以直接运行任意目录下的 release 版 exe。

调试构建：

```powershell
cargo build
.\target\debug\dji-mic-gpui-tray.exe
```

只读取一次设备快照并输出 JSON（便于排查）：

```powershell
cargo run -- --probe
# {"unit":1,"gauge":2,"level":5,"charging":false}
```

其中 `gauge` 是固件原始读数（1–7），`level` 是换算后的剩余格数（0–6）。

需要观察充放电时的档位变化（例如排查充电前后读数变化）时，先退出正在运行的程序，再运行：

```powershell
.\dji-mic-gpui-tray.exe --trace
```

每当 `gauge` 或充电位变化时会打印一行 `时间 unit gauge level charging`，直到按 `Ctrl+C` 结束。

运行测试：

```powershell
cargo test
```

## 托盘图标显示在任务栏

首次运行时程序会检查 `HKCU\Control Panel\NotifyIconSettings` 中对应项的 `IsPromoted` 值，若缺失则写入 `1`，让托盘图标像手动拖进任务栏一样直接显示在任务栏上。该设置由 explorer 在启动时读取，**首次设置后需要重启 explorer（或重新登录）才会生效**。

## 项目结构

| 文件 | 说明 |
|---|---|
| `src/winusb.rs` | 通过 WinUSB 直接访问接收器 `MI_06`，枚举设备、异步读写、CRC16 校验与帧解析 |
| `src/reader.rs` | 后台读取线程，断线自动重连与帧重同步 |
| `src/state.rs` | 共享状态快照（在线状态、固件读数、充电位、更新时间） |
| `src/icon.rs` | 64×64 托盘图标绘制（SDF 超采样，剩余格数徽章 `x/6` / 按格数填充的电池图形两种样式） |
| `src/tray.rs` | 托盘图标与右键菜单（`tray-icon`）、托盘图标提升 |
| `src/taskbar.rs` | 任务栏内嵌电量组件：`Shell_TrayWnd` 分层子窗口、6 个圆点表示剩余格数与状态配色、UI Automation 避让任务栏已有元素、鼠标交互 |
| `src/panel.rs` | GPUI Kit 精简面板：渲染、锚定在任务栏组件上方、显示/隐藏与聚焦 |
| `src/settings.rs` | GPUI Kit 设置窗口：开机自启开关 |
| `src/autostart.rs` | 开机自启的注册表读写（当前用户 `Run` 项） |
| `src/smooth.rs` | 把电量写入 Smooth 可读取的 `smooth.json`（AI limits 自定义数据源） |
| `src/main.rs` | 单实例、启动流程、GPUI 窗口与事件循环 |
| `driver/` | 一键绑定/卸载 MI_06 的 WinUSB 驱动脚本（MIT，来自原项目） |

## 协议与致谢

协议细节（USB 复合设备接口、状态帧长度与字段偏移、CRC16 参数、电量字段语义等）参考自 [dji-mic-mini-monitor](https://github.com/hogancv) 项目及其 `docs/PROTOCOL.md`；本项目的 Rust 实现（WinUSB 访问、状态帧解析、任务栏组件、GPUI 面板）为独立编写，并已在本机设备上校验与 Python 基准读数一致。

任务栏内嵌组件的实现思路参考了 Argus 的做法：将分层子窗口挂到 `Shell_TrayWnd` 下，结合任务栏子窗口与 UI Automation 计算可用空隙并右对齐放置。

## License

本项目采用 **MIT + No Capture License（MITNC-1.1）**，见 [LICENSE](LICENSE)。它是 source-available 许可证，不是 OSI 认证的开源许可证：在 MIT 式授权基础上，按行为排除以公开知识训练模型却限制公众研究、或对前沿模型做 VIP 门控的 AI 实验室（整改 30 天后权利恢复），并保留文本与数据挖掘权利（EU 2019/790 Art. 4(3)）。许可证文本来自 https://github.com/the-shop/mitnc 。

例外：`driver/` 目录下的 WinUSB 绑定脚本来自原项目 dji-mic-mini-monitor，按 MIT License 授权（见 `driver/LICENSE`），不适用 MITNC-1.1。
