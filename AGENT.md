# AGENT.md — Flowtime 工程原则与架构约束

本文件定义 **Flowtime**（面向 Linux Wayland 用户的纯 Rust 无边框玻璃悬浮计时器）的核心开发原则、技术铁律与 Wayland 底层不变量。所有贡献者与 AI Agent 在修改或扩展代码时必须严格遵守。

---

## 1. 项目定位与核心边界

- **产品形态**：极简、高颜值的桌面无边框玻璃悬浮计时器，服务于日常 work / study 过程中的专注记录、倒计时与番茄钟使用。
- **无独立 GUI 设置窗口**：不构建任何设置窗口、偏好面板或弹窗 UI；所有日常交互仅通过 **悬浮玻璃卡片**、**系统托盘图标（`StatusNotifierItem`）** 与 **CLI 接口** 完成，配置修改通过编辑 `config.toml`（热重载）触发。
- **单二进制双角色**：可执行文件名为 `flowtime`。无子命令或 `flowtime daemon` 启动守护进程（带单实例锁）；执行控制类 CLI 子命令（如 `flowtime start 25m`）时，若守护进程未运行，应自动在后台拉起守护进程后再投递指令。

---

## 2. 技术栈与依赖铁律

- **核心渲染与事件栈**：
  - Wayland 客户端：`smithay-client-toolkit`（SCTK `0.21`）+ `wayland-client`（`0.31`）+ `wayland-protocols`（`0.32`，含 `staging`）+ `wayland-protocols-plasma`（`0.3`，含 `blur`）。
  - 2D 矢量与排版：`tiny-skia`（`0.12`）+ `cosmic-text`（`0.19`）。
  - 事件循环：`calloop` 单事件循环统一驱动 Wayland、Unix Domain Socket IPC、计时器 Tick 与配置监听。
  - 系统托盘：`ksni`（`0.3`，启用 `blocking` feature 运行于独立线程，通过 `calloop::channel` 通信）。
  - 提醒系统：`notify-rust`（D-Bus 桌面通知）+ `rodio`（独立音频线程，默认纯 Rust 实时合成柔和双音钟声，支持自定义音频路径）。
- **禁止引入重型框架**：除非经过明确批准，严禁引入 GTK、Qt、Iced、Electron、WebView 或 Tokio 异步运行时，以保证低常驻内存（目标 8–15 MB）、快启动与零 C GUI 库分发门槛（不依赖 GPU/Vulkan 驱动，规避 Nvidia/虚拟机兼容问题）。
- **XDG Base Directory 与存储规范**：
  - 配置文件：`$XDG_CONFIG_HOME/flowtime/config.toml`
  - UI 运行态记忆：`$XDG_STATE_HOME/flowtime/state.json`
  - 会话日志：`$XDG_DATA_HOME/flowtime/sessions.jsonl`（采用人类可读的 JSONL，**不引入 SQLite**，方便配合 `jq` 与 Linux 脚本处理）
  - IPC Socket：`$XDG_RUNTIME_DIR/flowtime.sock`（行分隔 NDJSON）

---

## 3. Wayland 底层不变量与避坑准则

- **Overlay 主力 + GNOME 自动降级**：
  - 优先绑定 `zwlr_layer_shell_v1`，创建 `Layer::Overlay`、`Anchor::TOP | Anchor::LEFT`、`exclusive_zone = -1`、`keyboard_interactivity = None` 的悬浮层，开箱实现置顶不被遮挡与跨工作区常驻。
  - 若合成器未暴露 `zwlr_layer_shell_v1`（例如 GNOME Mutter），**必须**平滑降级为无边框 `xdg_toplevel`（`app_id = "flowtime"`，禁用 CSD 标题栏）并发送一次温和提示告知手动置顶方法，绝不能直接报错退出或 panic。
- **真高斯模糊分层适配**：
  1. 优先绑定标准协议 `ext_background_effect_manager_v1`（`wayland-protocols` `staging`），使用水平条带近似圆角矩形构造 `wl_region` 裁剪模糊区域。
  2. 次优先绑定 `org_kde_kwin_blur_manager`（`wayland-protocols-plasma`），同样传入圆角近似 `wl_region`。
  3. Hyprland / SwayFX 等基于规则的合成器：模糊模式使用 layer namespace `"flowtime-blur"`，透明模式使用 `"flowtime"`；切换模式时在保持原 `(output, x, y)` 坐标的前提下无缝重建 `LayerSurface`。配合 `layerrule = blur on, ignore_alpha 0.2, match:namespace flowtime-blur` 即可实时开关模糊。
  4. 不支持模糊的合成器（如原生 Sway / Niri）无报错降级，呈现高质感半透明磨砂色调。
- **帧同步零抖动拖动**：
  - 在 `wlr-layer-shell` 下，**严禁**在连续 `wl_pointer::Motion` 事件中未等待上一帧回调就重复累加偏移并调用 `set_margin`（否则表面坐标系随 margin 移动会导致来回回弹抖动）。
  - 必须采用“记录 `grab_local` → `Motion` 覆写 `pending_delta` → 同步 `wl_surface::frame` 提交一次 `set_margin(top, 0, 0, left)` 并夹紧显示器边界”的帧同步状态机；松手时若开启磁吸且距四边小于阈值则吸附至 `edge_padding`。
  - GNOME `xdg_toplevel` 降级模式下直接调用原生 `xdg_toplevel.move_(seat, serial)`。
- **Ghost 点击穿透**：
  - 开启 Ghost 模式时创建空 `wl_region` 并调用 `wl_surface::set_input_region(Some(&empty_region))`；关闭时传入 `None` 立即恢复鼠标悬停与拖动。
- **HiDPI 小数缩放**：
  - 绑定 `wp_fractional_scale_manager_v1` 与 `wp_viewporter`，以 `preferred_scale / 120.0`（缺失时退化为整数 `wl_output` scale）分配物理像素 `SlotPool` SHM 缓冲，通过 `viewport.set_destination(logical_w, logical_h)` 保持边缘与字体锐利。
- **多显示器原则**：
  - 单次绑定单个 `wl_output`（按显示器名称记忆于 `state.json`），在当前显示器内自由拖动；通过托盘菜单或 `flowtime monitor <name|next>` 切换显示器，避免拖过边界自动跨屏重建造成的闪烁与坐标错乱。

---

## 4. 视觉与交互原则

- **严格无边框玻璃卡片**：零外框描边（`stroke = None`），默认 18px 平滑圆角与柔和纵向光学渐变；圆角外侧像素 alpha **必须严格为 `0`**（预乘 `ARGB8888`），确保合成器 `ignore_alpha` 模糊裁剪与透明边缘干净无黑边。
- **等宽防抖与多语言排版**：时间显示通过 `cosmic-text` 开启 `tnum` 特性或回退至等宽字体，确保每秒跳动时数字位置纹丝不动；任务标签必须原生支持中文与 Emoji。
- **极致省电（零空闲 CPU）**：仅在悬停按钮淡入/淡出、Ghost 透明度过渡、完成呼吸脉冲或鼠标拖动期间请求 `wl_surface::frame` 驱动高帧率动画；稳态倒计时/正向计时最多 1Hz 重绘，`Idle` / `Paused` 静止状态保持 0Hz 重绘。
- **单调时钟防漂移**：所有计时经过量必须基于 `std::time::Instant` 与累计 `Duration` 计算，禁止依赖 tick 次数累加；仅日志记录的 `started_at` / `ended_at` 使用 `chrono::DateTime<Utc>`。
- **容错与优雅降级**：音频设备不可用、D-Bus 通知服务缺失、`config.toml` 热重载解析失败（需监听父目录以兼容 Vim/Neovim 原子写入防抖重载）、`sessions.jsonl` 出现损坏行时，一律记录 `tracing::warn` 并保留旧状态或安全跳过，绝不崩溃。

---

## 5. 代码组织与验证准则

- **逻辑与显示解耦**：核心领域模块（`timer`、`config`、`storage`、`ipc`、`ui`、`wayland::drag`）必须与真实 Wayland Display 连接解耦，保证在无头（headless）环境下即可跑通全部单元与离屏渲染测试。
- **错误处理与日志**：内部模块错误使用 `thiserror` 精确建模；CLI 与守护进程边界使用 `anyhow` 聚合上下文；统一使用 `tracing` + `tracing-subscriber`（支持 `RUST_LOG`）。
- **验证门禁**：任何提交或阶段性交付前必须全部通过：
  ```bash
  cargo test
  cargo clippy --all-targets -- -D warnings
  ```
