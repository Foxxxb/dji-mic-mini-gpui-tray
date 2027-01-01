# DJI Mic Mini GPUI Tray

在 Windows 任务栏上实时显示 DJI Mic Mini 发射器电量的桌面小工具，使用 Rust + [GPUI Kit](https://crates.io/crates/gpui-kit) 构建。

任务栏里的电量胶囊直接嵌入 `Shell_TrayWnd`（与 Argus 等任务栏监控相同的做法），不是桌面右下角的悬浮窗；同时提供一个可开合的精简电量面板。

## 功能

- **任务栏内嵌电量胶囊**：直接排在任务栏系统托盘左侧的空闲位置，显示电池图标与估算百分比，充电时显示绿色与闪电标记，低电量变红/琥珀；悬停高亮。
- **托盘图标**：托盘图标同样绘制电量数字徽章（充电绿 / ≤15% 红 / ≤35% 琥珀 / 其它蓝），并可被"提升"到任务栏直接显示。
- **精简面板**：左键点击任务栏电量胶囊（或托盘图标）弹出，仅显示关键信息：连接状态、发射器编号、电量条、固件档位 `x/7`、估算百分比 `~xx%`、充电状态和更新时间。`Esc` 或右上角关闭按钮收起，再次点击重新打开。
- **右键菜单**：显示面板 / 图标上显示电量数字（切换托盘图标样式）/ 设置… / 退出。
- **设置**：面板右上角「设置」或托盘右键菜单「设置…」打开设置窗口，可开关**开机自启**（写入当前用户 `Run` 注册表项，立即生效）。
- **单实例**：重复启动会直接退出。
- **断线重连**：接收器拔出或发射器关机后自动重连，状态实时刷新。

## 电量档位与估算

DJI Mic Mini 接收器通过 USB 厂商接口 `MI_06` 推送的 v2 状态帧里，每个发射器的电量只占 3 个 bit，即固件物理上只有 **7 档**：

| 档位 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|
| 参考百分比 | 100% | 85% | 70% | 55% | 40% | 20% | 5% |

因此界面上同时显示：

- **固件档位**（如 `2/7`）——设备真实上报的数据；
- **估算百分比**（如 `~85%`）——在 7 档边界之间按充放电时间做平滑插值得到 1% 分辨率的估算值，带 `~` 前缀并明确标注为估算，不是设备真实百分比。

接收器**自身**的电量不在当前固件的 v2 状态帧里（已知的 v1 心跳帧同样没有该字段），所以无法读取，界面也不显示。

## 环境要求

- Windows 10 / 11 x64
- DJI Mic Mini 接收器（一发一收 / 两发一收均可），USB 连接电脑
- 接收器的厂商接口 `VID_2CA3 & PID_4011` 的 `MI_06` 需要绑定 **WinUSB** 驱动（Windows 默认没有该接口驱动；可用 Zadig 或原项目 `driver/` 目录下的脚本绑定）。音频与 HID 接口不受影响。
- 构建需要 Rust 工具链（stable，edition 2024）；若依赖编译需要 CMake，请确保 `cmake` 在 `PATH` 中。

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
# {"unit":1,"gauge":2,"percent_estimate":85,"charging":false}
```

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
| `src/state.rs` | 共享状态快照、7 档到百分比的充放电时间插值估算（含单元测试） |
| `src/icon.rs` | 64×64 托盘图标绘制（SDF 超采样，数字徽章 / 电池图形两种样式） |
| `src/tray.rs` | 托盘图标与右键菜单（`tray-icon`）、托盘图标提升 |
| `src/taskbar.rs` | 任务栏内嵌电量组件：`Shell_TrayWnd` 分层子窗口、GDI 文字与 SDF 图标、UI Automation 避让任务栏已有元素、鼠标交互 |
| `src/panel.rs` | GPUI Kit 精简面板：渲染、锚定在任务栏组件上方、显示/隐藏与聚焦 |
| `src/main.rs` | 单实例、启动流程、GPUI 窗口与事件循环 |

## 协议与致谢

协议细节（USB 复合设备接口、状态帧长度与字段偏移、CRC16 参数、7 档电量语义等）参考自 dji-mic-mini-monitor 项目及其 `docs/PROTOCOL.md`；本项目的 Rust 实现（WinUSB 访问、状态帧解析、任务栏组件、GPUI 面板）为独立编写，并已在本机设备上校验与 Python 基准读数一致。

任务栏内嵌组件的实现思路参考了 Argus 的做法：将分层子窗口挂到 `Shell_TrayWnd` 下，结合任务栏子窗口与 UI Automation 计算可用空隙并右对齐放置。
