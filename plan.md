# Flowtime — Wayland 无边框玻璃悬浮计时器实现计划

> 工程约束、技术栈铁律与 Wayland 底层不变量见 [AGENT.md](./AGENT.md)。本计划聚焦产品规格、模块接口契约、分阶段实施路径与验证方案。

---

## 1. 概述与目标

**Flowtime** 是一款面向 Linux Wayland 用户的轻量级、高颜值无边框玻璃悬浮计时器（单二进制 `flowtime`）。

核心设计目标：
1. **最顶层不被遮挡 & 跨工作区 & 可拖动**：主力基于 `wlr-layer-shell`（`Layer::Overlay`、`exclusive_zone = -1`），在 Hyprland / Sway / Niri / River / KDE Plasma 6 上原生跨工作区置顶并支持单屏丝滑拖动（含边缘磁吸与托盘/CLI 一键切屏）；在 GNOME (Mutter) 下平滑降级为无边框 `xdg_toplevel` 并提醒手动置顶。
2. **无边框高颜值玻璃卡片**：零外框描边，支持实时切换 **高斯模糊背景** 与 **透明背景**，内置 4 套主题，支持 `config.toml` 热重载与 HiDPI 小数缩放锐利渲染。
3. **不打扰又随时可控**：无独立 GUI 设置窗口，仅保留悬浮玻璃卡片 + 系统托盘图标 + 完整 CLI；平时极简呈现，悬停 180ms 淡入控制按钮；支持一键开启 **Ghost 点击穿透模式**。
4. **work / study 全场景覆盖**：内置 Flowtime（正向专注 + 按比例自动算休息）、纯秒表、倒计时、番茄钟四合一引擎，支持可选标签、JSONL 会话日志与统计导出。

---

## 2. 产品规格与用户交互

### 2.1 四合一计时模式

| 模式 | CLI 触发 | 行为说明 | 休息/阶段衔接 |
| :--- | :--- | :--- | :--- |
| **Flowtime** | `flowtime flow [-t tag]` | 正向记录专注时长；点击“进入休息”或执行 `next`/`break` 时按 `elapsed * flowtime_break_ratio`（默认 `0.2`）自动生成休息倒计时 | 专注由用户主动结束；休息倒计时归零触发提醒 |
| **Stopwatch** | `flowtime stopwatch [-t tag]` | 纯正向秒表计时，结束时记入会话日志 | 无休息阶段，停止即回到 `Idle` |
| **Countdown** | `flowtime countdown <dur> [-t tag]`（别名 `start`） | 指定时长倒计时（支持 `25m`、`1h30m`、`90s`、`45`） | 归零触发三重提醒，进入 `WaitingNext` |
| **Pomodoro** | `flowtime pomo [-t tag]` | 标准 4 轮周期：专注（默认 25m）→ 短休（5m）→ … → 第 4 轮后长休（15m） | 阶段归零后等待手动确认下一阶段（可配 `auto_advance = true`） |

### 2.2 卡片视觉布局与交互

默认逻辑尺寸 `240 × 78 px`（可通过 `appearance.scale` 等比缩放），严格无外框描边，18px 圆角：

```text
  ╭──────────────────────────────────────────────╮  ← 18px 圆角, 零描边, 纵向微光玻璃渐变
  │  ●  Flowtime · 写Rust              [⏸] [⏹]  │  ← 左: 状态呼吸点+模式/标签; 右: 悬停淡入按钮
  │     24:38                                    │  ← 主体: 28pt 等宽防抖数字 (tnum)
  │     ━━━━━━━━━━━━━━━━━━───────────            │  ← 底部: 3px 圆头进度条 (正向时呈微光流动)
  ╰──────────────────────────────────────────────╯
```

交互规则：
- **悬停显控**：鼠标移入卡片，180ms cubic ease-out 平滑淡入右上角控制按钮（主操作：暂停/继续或进入下一阶段；次操作：停止；可选跳过/切换）；移出后平滑淡出。
- **任意空白区拖动**：左键按住非按钮区域即进入帧同步拖动；松手时若距屏幕边缘 `< 18px` 且启用 `snap_to_edge` 则自动吸附至 `edge_padding`（默认 `14px`）。
- **Ghost 点击穿透**：通过托盘、CLI 或合成器快捷键执行 `flowtime ghost toggle`，卡片平滑淡化至 `ghost_opacity`（默认 `0.30`）并清空 `input_region`，所有鼠标点击与滚轮直接穿透至下方窗口。
- **完成提醒**：倒计时/阶段归零时触发三重克制提醒——玻璃卡片柔和呼吸脉冲、D-Bus 桌面通知（可关闭）、`rodio` 合成双音柔和钟声（可静音或配置自定义音频）。

### 2.3 内置 4 套玻璃主题

| 主题名 | 风格定位 | 卡片底色基调 | 主文字色 | 状态强调色（专注 / 休息 / 完成脉冲） |
| :--- | :--- | :--- | :--- | :--- |
| `obsidian`（默认） | 深曜石微暖透黑玻璃 | `#12141A` | `#F4F6FB` | 极光青 `#5EEAD4` / 柔蓝 `#7DD3FC` / 暖珊瑚 `#FB7185` |
| `frost` | 冷调浅雾白玻璃 | `#F5F7FA` | `#1E2430` | 钴蓝 `#2563EB` / 翠绿 `#059669` / 柔橙 `#EA580C` |
| `catppuccin` | Catppuccin Mocha 玻璃 | `#1E1E2E` | `#CDD6F4` | 薰衣草 `#B4BEFE` / 薄荷 `#A6E3A1` / 桃粉 `#FAB387` |
| `nord` | Nord 极地蓝灰玻璃 | `#2E3440` | `#ECEFF4` | 冰青 `#88C0D0` / 苔绿 `#A3BE8C` / 琥珀 `#EBCB8B` |

---

## 3. 系统架构与状态机

### 3.1 线程与数据流架构

```mermaid
flowchart LR
    CLI["CLI Client\n(flowtime start/stats/...)"] <-->|Unix Socket NDJSON\n$XDG_RUNTIME_DIR/flowtime.sock| IPC
    Tray["System Tray Thread\n(ksni blocking / SNI)"] -->|calloop::channel| Loop
    Watcher["Config Watcher\n(notify / parent dir)"] -->|calloop::channel| Loop

    subgraph Daemon["Flowtime Daemon (Single Binary)"]
        IPC["IPC Server"] --> Loop["calloop Event Loop"]
        Loop --> Engine["Timer Engine\n(Instant monotonic)"]
        Engine --> Storage["JSONL Store\n(sessions.jsonl)"]
        Engine --> Alerts["Alerts Worker\n(notify-rust + rodio)"]
        Engine --> Renderer["Glass Renderer\n(tiny-skia + cosmic-text)"]
        Renderer --> Wayland["Wayland Backend (SCTK)\nLayer-Shell / xdg_toplevel fallback\nBlur + FractionalScale + InputRegion"]
    end
```

### 3.2 计时器状态机

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running : start / flow / stopwatch / pomo
    Running --> Paused : pause / toggle
    Paused --> Running : resume / toggle
    Running --> WaitingNext : countdown or pomo reaches 0\n(log session + pulse + notify + chime)
    Running --> Idle : stop\n(log if elapsed >= min_log_secs)
    Paused --> Idle : stop / reset
    WaitingNext --> Running : next / break / auto_advance
    WaitingNext --> Idle : stop / reset
```

---

## 4. 核心数据结构、依赖与接口契约

### 4.1 `Cargo.toml` 依赖规划

| 类别 | Crate | 版本与关键 Features | 用途 |
| :--- | :--- | :--- | :--- |
| Wayland / 循环 | `smithay-client-toolkit` | `"0.21"` | Layer-Shell / XDG / SHM / Seat / Output |
| Wayland 协议 | `wayland-client` | `"0.31"` | 底层连接与对象代理 |
| 协议扩展 | `wayland-protocols` | `"0.32"`, `["client", "staging"]` | `ext_background_effect_manager_v1`、`wp_fractional_scale_v1` |
| KDE 模糊 | `wayland-protocols-plasma` | `"0.3"`, `["client", "blur"]` | `org_kde_kwin_blur_manager` 兼容 |
| 事件循环 | `calloop` | `"0.14"`（与 SCTK 0.21 对齐） | 统一调度 Wayland、IPC、Tick、Channel |
| 2D 矢量 | `tiny-skia` | `"0.12"` | 预乘 ARGB8888 无边框玻璃、渐变与图标 |
| 文字排版 | `cosmic-text` | `"0.19"` | `tnum` 等宽数字、中文与 Emoji 渲染 |
| 系统托盘 | `ksni` | `"0.3"`, `features = ["blocking"]` | StatusNotifierItem 托盘图标与菜单 |
| 桌面通知 | `notify-rust` | `"4"` | D-Bus `org.freedesktop.Notifications` |
| 轻柔音效 | `rodio` | `"0.23"`, `default-features = false`, `["playback", "wav", "vorbis", "mp3"]` | 合成钟声与自定义音频播放 |
| CLI 与配置 | `clap` / `serde` / `serde_json` / `toml` | `clap 4` (`derive`), `serde 1` (`derive`) | 子命令、IPC、配置与 JSONL |
| 时间与路径 | `chrono` / `directories` / `notify` | `chrono 0.4` (`serde`), `directories 6`, `notify 8` | 时间戳、XDG 目录、配置热重载 |
| 错误与日志 | `thiserror` / `anyhow` / `tracing` / `tracing-subscriber` | `thiserror 2`, `anyhow 1`, `tracing 0.1` | 错误建模与分级日志 |

### 4.2 项目目录树（16 个源文件）

```text
Cargo.toml
AGENT.md
plan.md
README.md
src/
├── main.rs              # CLI 解析、单实例检测、自动拉起 daemon 与 calloop 主循环编排
├── cli.rs               # clap 子命令定义与人类友好时长解析（25m / 1h20m / 90s / 45）
├── config.rs            # config.toml 加载、默认生成、范围校验与父目录监听热重载
├── state_file.rs        # state.json 读写（monitor_name, x, y, background, theme, opacity）
├── timer/
│   ├── mod.rs           # TimerEngine（Instant 防漂移 + 4 种模式 + TimerEvent 事件）
│   └── duration.rs      # 时长解析与 MM:SS / HH:MM:SS 格式化
├── storage.rs           # sessions.jsonl 追加写入、损坏行容错读取、stats/log 聚合与导出
├── ipc.rs               # Unix Socket NDJSON 服务端/客户端、Request/Response/StatusSnapshot
├── alerts.rs            # D-Bus 桌面通知与 rodio 独立音频线程（合成双音钟声/自定义音频）
├── tray.rs              # ksni StatusNotifierItem 动态 22x22 矢量图标与完整右键菜单
├── ui/
│   ├── mod.rs           # 布局度量、动画状态（hover/ghost/pulse/progress）、按钮命中检测
│   ├── theme.rs         # 4 套玻璃主题调色板与颜色辅助函数
│   └── renderer.rs      # tiny-skia + cosmic-text 无边框玻璃卡片 HiDPI 渲染器
└── wayland/
    ├── mod.rs           # SCTK 应用状态、输出设备跟踪、与 calloop 事件循环桥接
    ├── surface.rs       # wlr-layer-shell Overlay 主力层 + GNOME xdg_toplevel 降级 + Ghost
    ├── blur.rs          # ext_background_effect_v1 / org_kde_kwin_blur / 圆角 wl_region
    └── drag.rs          # 帧同步零抖动拖动、显示器边界夹紧与边缘磁吸计算
```

### 4.3 默认 `config.toml`、`state.json` 与 `sessions.jsonl`

**`$XDG_CONFIG_HOME/flowtime/config.toml`**：
```toml
[appearance]
theme = "obsidian"             # obsidian | frost | catppuccin | nord
background = "blur"            # blur | transparent
opacity = 0.72                 # 0.15..=0.95
ghost_opacity = 0.30           # Ghost 点击穿透模式透明度
scale = 1.0                    # 卡片尺寸缩放 (0.75..=1.6)
corner_radius = 18.0
snap_to_edge = true
edge_padding = 14

[timer]
flowtime_break_ratio = 0.2     # Flowtime 休息时长比例 (默认 1/5)
pomodoro_focus_mins = 25
pomodoro_short_break_mins = 5
pomodoro_long_break_mins = 15
pomodoro_cycles = 4
auto_advance = false           # 默认阶段结束等待手动确认
min_log_secs = 60              # 少于该秒数的手动中断不记入日志

[alerts]
desktop_notification = true
sound_enabled = true
sound_volume = 0.55
custom_sound_path = ""         # 留空则使用内置合成柔和钟声
pulse_on_finish = true
```

**`$XDG_STATE_HOME/flowtime/state.json`**：
```json
{
  "monitor_name": "eDP-1",
  "x": 1346,
  "y": 14,
  "background": "blur",
  "theme": "obsidian",
  "opacity": 0.72
}
```

**`$XDG_DATA_HOME/flowtime/sessions.jsonl`**（每条记录一行 JSON）：
```json
{"id":"01J...","mode":"flowtime","phase":"focus","tag":"写Rust","started_at":"2026-12-07T12:00:00Z","ended_at":"2026-12-07T12:35:00Z","duration_secs":2100,"completed":true}
```

### 4.4 CLI 子命令与 IPC 接口

- **守护与计时**：
  - `flowtime` / `flowtime daemon`
  - `flowtime flow [-t <tag>]`
  - `flowtime stopwatch [-t <tag>]`
  - `flowtime countdown <duration> [-t <tag>]`（别名 `start`）
  - `flowtime pomo [-t <tag>]`
  - `flowtime pause` | `resume` | `toggle` | `next`（别名 `break` / `skip`）| `stop` | `reset`
  - `flowtime tag <text>`（传入空字符串清除标签）
- **浮窗与外观**：
  - `flowtime show` | `hide` | `toggle-visibility`
  - `flowtime ghost [on|off|toggle]`
  - `flowtime bg <blur|transparent|toggle>`
  - `flowtime theme <obsidian|frost|catppuccin|nord>`
  - `flowtime opacity <0.15..0.95>`
  - `flowtime monitor <name|next|list>`
- **查询、统计与诊断**：
  - `flowtime status [--json]`（输出 `StatusSnapshot`：`state`, `mode`, `phase`, `tag`, `display_time`, `elapsed_secs`, `remaining_secs`, `progress`, `ghost`, `background`, `theme`, `monitor`，可直接供 Waybar / Quickshell 消费）
  - `flowtime log [-n 20] [--tag <tag>] [--json]`
  - `flowtime stats [--today|--week|--month|--all] [--json|--csv]`
  - `flowtime doctor`（检测当前合成器、`wlr-layer-shell`、`ext_background_effect_manager_v1`、`org_kde_kwin_blur_manager`、`wp_fractional_scale_manager_v1` 支持情况，并打印对应的模糊规则配置）
  - `flowtime quit`

### 4.5 系统托盘菜单结构（`ksni`）

- 只读状态行：`Flowtime · 24:38`（或 `空闲 · Ready`）
- 主控制：`暂停 / 继续` | `进入休息 / 下一阶段` | `停止`
- 分隔线
- `快速开始` 子菜单：`Flowtime 正向专注`、`番茄钟 25/5`、`倒计时 15m`、`倒计时 30m`、`倒计时 45m`、`纯秒表`
- `外观设置` 子菜单：`背景：高斯模糊 / 透明`、`主题（4 套单选）`、`透明度（50% / 70% / 85%）`
- `悬浮窗控制` 子菜单：`显示 / 隐藏`、`Ghost 点击穿透开关`、`切换显示器（动态列出已连接屏幕）`
- `提醒开关`：`桌面通知`、`提示音静音`
- 分隔线
- `打开配置文件 (xdg-open)` | `退出 Flowtime`

### 4.6 主流合成器模糊配置参考（`flowtime doctor` 与 `README.md` 输出）

- **Hyprland 0.53 – 0.57+**：
  ```ini
  layerrule = blur on, ignore_alpha 0.2, match:namespace flowtime-blur
  ```
- **Hyprland < 0.53**：
  ```ini
  layerrule = blur, flowtime-blur
  layerrule = ignorealpha 0.2, flowtime-blur
  ```
- **SwayFX**：
  ```ini
  layer_effects "flowtime-blur" blur enable; blur_xray disable; shadows disable
  ```
- **KDE Plasma 6**：自动绑定 `ext_background_effect_manager_v1` / `org_kde_kwin_blur_manager`，零配置开箱即用。
- **GNOME (Mutter)**：自动降级为无边框 `xdg_toplevel`，托盘与桌面通知提示用户手动启用「总在最前 / Always on Top」与「总在可见工作区」。

---

## 5. 分阶段实施任务拆解（Phase 1 – Phase 7）

### Phase 1：项目初始化与核心计时引擎
- **文件**：`Cargo.toml`、`src/cli.rs`、`src/timer/duration.rs`、`src/timer/mod.rs`
- **接口与要点**：
  - 定义 `parse_duration(input: &str) -> Result<u64, DurationError>` 与 `format_clock(secs: u64) -> String`（`< 1h` 输出 `MM:SS`，`>= 1h` 输出 `HH:MM:SS`）。
  - 实现 `TimerEngine`（`start_flow`, `start_stopwatch`, `start_countdown`, `start_pomo`, `pause`, `resume`, `toggle`, `next_phase`, `stop`, `reset`, `set_tag`, `tick(now: Instant) -> Vec<TimerEvent>`, `snapshot(now: Instant)`）。
- **验证**：`cargo test timer::`

### Phase 2：配置管理、运行态与 JSONL 存储
- **文件**：`src/config.rs`、`src/state_file.rs`、`src/storage.rs`
- **接口与要点**：
  - 实现 `Config::load_or_create()`、范围夹紧校验与 `spawn_config_watcher()`（监听配置目录防抖 150ms 热重载）。
  - 实现 `UiState::load_or_default()` / `save_atomic()`（临时文件写入后 `rename` 避免损坏）。
  - 实现 `SessionStore`：`append(&SessionRecord)`、`query(filter)`、`compute_stats(range)`、`format_table` / `to_json` / `to_csv`。
- **验证**：`cargo test config:: state_file:: storage::`

### Phase 3：Unix Socket IPC 与自动拉起逻辑
- **文件**：`src/ipc.rs`
- **接口与要点**：
  - 定义 `IpcRequest` / `IpcResponse` / `StatusSnapshot`（serde JSON）。
  - 实现 `IpcServer`（非阻塞监听注册至 `calloop`，解析单行 NDJSON 请求并回传响应）与 `IpcClient::send_or_autostart()`（连接失败时后台 spawn 当前可执行文件 `daemon` 子命令，轮询等待 socket 就绪最长 2s 后重试）。
- **验证**：`cargo test ipc::`（使用临时目录 Socket 跑端到端收发测试）

### Phase 4：无边框玻璃卡片渲染与动画状态机
- **文件**：`src/ui/theme.rs`、`src/ui/mod.rs`、`src/ui/renderer.rs`
- **接口与要点**：
  - 实现 4 套 `ThemePalette`（背景色、渐变高光、主副文字色、各阶段强调色、进度条底色）。
  - 实现 `CardViewState`（`hover_progress`, `ghost_progress`, `pulse_phase`, `progress_smooth`, `hovered_button`），提供 `advance_animations(dt_secs: f32) -> bool`（返回是否仍需下一帧重绘）及 `hit_test(x: f64, y: f64) -> HitZone`（`ButtonPrimary` / `ButtonStop` / `ButtonNext` / `DragArea`）。
  - 实现 `GlassRenderer::render(&self, snapshot, view, theme, bg_mode, opacity, scale) -> RenderedPixmap`：零描边 18px 圆角路径、光学渐变、状态呼吸光点、`cosmic-text` 排版（主时间开启 `tnum`）、悬停按钮 SVG 级矢量绘制（暂停/播放/停止/下一阶段）、底部圆头进度条。
- **验证**：`cargo test ui::`（离屏渲染 1.0x 与 1.5x `Pixmap`，断言尺寸、圆角外侧像素 alpha == 0、不同状态输出有效非空像素）

### Phase 5：Wayland 悬浮层、模糊协议、防抖动拖动与 GNOME 降级
- **文件**：`src/wayland/drag.rs`、`src/wayland/blur.rs`、`src/wayland/surface.rs`、`src/wayland/mod.rs`
- **接口与要点**：
  - `drag.rs`：实现纯逻辑 `DragController`（`begin_drag`, `update_motion`, `take_frame_commit`, `end_drag` 含边界夹紧与 `snap_to_edge`）。
  - `blur.rs`：实现 `BlurBackend` 探测（`ext_background_effect_manager_v1` / `org_kde_kwin_blur_manager`）与水平条带圆角 `wl_region` 生成器。
  - `surface.rs`：封装 `OverlaySurface`（优先 `LayerSurface` Overlay，缺失时自动切换无边框 `XdgToplevel`）、`set_ghost(bool)`（空 `wl_region`）、`set_background_mode()`（Hyprland/SwayFX 下保留原 `(output, x, y)` 重建 `LayerSurface` 切换 namespace）、`wp_fractional_scale_v1` + `wp_viewporter` 缩放同步。
  - `mod.rs`：集成 SCTK `Connection` + `WaylandSource` 到 `calloop`，处理鼠标 `Enter`/`Leave`/`Motion`/`Press`/`Release` 与 `frame` 回调。
- **验证**：`cargo test wayland::drag::` + `cargo check`

### Phase 6：系统托盘与完成提醒
- **文件**：`src/tray.rs`、`src/alerts.rs`
- **接口与要点**：
  - `tray.rs`：实现 `FlowtimeTray`（`ksni::Tray`），用 `tiny-skia` 动态绘制 22×22 ARGB32 圆环状态图标，构建动态菜单并通过 `calloop::channel::Sender<TrayAction>` 向主循环发送控制命令；提供 `TrayHandle::update(snapshot, monitors)` 触发 D-Bus 属性刷新。
  - `alerts.rs`：实现 `AlertService`，在独立工作线程发送 `notify-rust` 通知，并在独立音频线程用 `rodio` 播放纯 Rust 合成的双音正弦指数衰减钟声（523.25Hz + 783.99Hz）或用户自定义音频；设备不可用时仅打 warn 日志。
- **验证**：`cargo test alerts:: tray::`

### Phase 7：主程序总装、`flowtime doctor` 与文档
- **文件**：`src/main.rs`、`README.md`
- **接口与要点**：
  - 在 `main.rs` 中将 `WaylandApp`、`IpcServer`、`TimerEngine`、`SessionStore`、`TrayHandle`、`AlertService` 与 `ConfigWatcher` 全部接入 `calloop::EventLoop`，实现单实例 PID/Socket 保护、信号优雅退出（`SIGINT`/`SIGTERM` 时保存 `UiState` 并清理 socket）、以及 `flowtime doctor` 环境诊断输出。
  - 编写简洁中文/英文 `README.md`（安装、快捷键绑定建议、Hyprland/SwayFX 模糊一行配置、Waybar `custom/flowtime` 集成示例）。
- **验证**：完整运行 `cargo test` 与 `cargo clippy --all-targets -- -D warnings`，并在当前 Hyprland 0.57.2 环境启动实测。

---

## 6. 验证计划与重点审查清单（Review Focus）

### 6.1 自动化测试门禁
```bash
cargo test
cargo clippy --all-targets -- -D warnings
```
必须覆盖：
1. 计时器状态机（Flowtime 比例算休息、倒计时归零、番茄 4 轮短/长休循环、暂停无漂移、`min_log_secs` 过滤）
2. 时长解析与时钟格式化
3. JSONL 写入/损坏行跳过/今日本周过滤与 JSON/CSV 导出
4. `config.toml` 默认值生成与非法值校验
5. 拖动边界夹紧、边缘磁吸与逻辑坐标换算
6. 临时 Unix Socket IPC 端到端收发
7. 1.0x / 1.5x 缩放离屏玻璃卡片渲染烟雾测试

### 6.2 重点审查清单（5 大高风险边界）
1. **拖动回弹抖动**：检查 `wl_pointer::Motion` 是否严格覆写 `pending_delta` 并等待 `wl_surface::frame` 后才累加一次坐标并 `set_margin`。
2. **模糊黑边 / 直角毛边**：检查离屏渲染圆角外侧像素 alpha 是否严格为 `0`（预乘格式），以及 `blur.rs` 是否传入与圆角匹配的 `wl_region`。
3. **GNOME 兼容崩溃**：检查无 `zwlr_layer_shell_v1` 时是否正确走 `xdg_toplevel` 分支且不调用 layer-shell 空指针或 unwrap。
4. **无声卡/无通知守护进程环境**：检查 `rodio` 初始化失败与 `notify-rust` D-Bus 超时/缺失是否被安全吞掉并降级，不阻塞或搞崩主线程。
5. **编辑器原子保存配置**：检查 `notify` 是否监听 `$XDG_CONFIG_HOME/flowtime/` 目录而非仅单个文件 inode，确保 Vim/Neovim `:wq` 后热重载稳定触发。

### 6.3 本机 Hyprland 0.57.2 实测验收清单
- [ ] `hyprctl layers` 确认位于 `layer level 3 (overlay)`，切换工作区与全屏窗口时不遮挡。
- [ ] 无边框玻璃卡片圆角平滑、中文标签与等宽秒数防抖清晰；`flowtime bg transparent` / `blur` 与 4 套主题切换流畅。
- [ ] 鼠标左键拖动丝滑无回弹，靠边松手磁吸生效，重启记住显示器与位置。
- [ ] 平时无按钮、悬停淡入 3 个按钮可点击；`flowtime ghost toggle` 后鼠标可穿透操作下方窗口。
- [ ] 系统托盘菜单与 CLI（`flowtime flow -t "写Rust"`、`status --json`、`stats`）双向实时同步。
- [ ] 5 秒倒计时结束时触发呼吸脉冲 + 桌面通知 + 柔和钟声，`sessions.jsonl` 正确落盘。
- [ ] 稳定运行时检查 RSS 内存（目标 `< 25 MB`）与空闲 CPU（目标 `< 0.5%`）。
