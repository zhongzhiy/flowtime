# Flowtime 开发进度追踪

> 工程约束见 [AGENT.md](./AGENT.md)，详细设计见 [plan.md](./plan.md)。

| Phase | 模块与内容 | 状态 | Commit SHA | 备注 |
| :--- | :--- | :--- | :--- | :--- |
| Baseline | `.gitignore`、`AGENT.md`、`plan.md`、`PROGRESS.md` | [x] 已完成 | `1513e27` | 初始基线 |
| Phase 1 | `Cargo.toml`、`src/cli.rs`、`src/timer/`、`src/lib.rs` | [x] 已完成 | `ed37c1d` | 主 Agent 实现（12 tests + clippy 通过） |
| Phase 2 | `src/config.rs`、`src/state_file.rs`、`src/storage.rs` | [x] 已完成 | `d90cddd` | Wave A / subagent-1（24 tests + clippy 通过） |
| Phase 3 | `src/ipc.rs` | [x] 已完成 | `565e439` | Wave A / subagent-2（31 tests + clippy 通过） |
| Phase 4 | `src/ui/theme.rs`、`src/ui/mod.rs`、`src/ui/renderer.rs` | [x] 已完成 | `d597ac3` | Wave A / subagent-3（40 tests + clippy 通过） |
| Phase 5 | `src/wayland/*`（layer-shell/GNOME/blur/drag） | [x] 已完成 | `bd5e9aa` | Wave B / subagent-4（54 tests + clippy 通过） |
| Phase 6 | `src/tray.rs`、`src/alerts.rs` | [x] 已完成 | `f5eb609` | Wave B / subagent-5（46 tests + clippy 通过） |
| Phase 7 | `src/main.rs`、`flowtime doctor`、`README.md`、Hyprland 实测 | [x] 已完成 | `6b9b812` | 主 Agent 总装与验收（54 tests + clippy + release + Hyprland 实测通过） |

## 阻塞点与记录

- 暂无阻塞。
- 实测摘要（Hyprland 0.57.2 / `eDP-1` 1600×1000@2.0x）：
  - `cargo test`：54 passed, 0 failed；`cargo clippy --all-targets -- -D warnings`：0 warnings；`cargo build --release`：通过。
  - `flowtime doctor`：检测到 `wlr-layer-shell`、`ext_background_effect_manager_v1`、`wp_fractional_scale_v1`、`wp_viewporter` 全部支持。
  - `hyprctl layers`：确认渲染于 `Layer level 3 (overlay)`（`1346,14 240x78`），守护进程常驻 RSS 约 `17.3 MB`（17,720 KB），`quit` 退出后 socket 清理干净。
