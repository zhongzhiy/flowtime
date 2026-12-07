# Flowtime

A lightweight, borderless glass floating timer for Linux Wayland (`wlr-layer-shell` overlay with automatic GNOME `xdg_toplevel` fallback), written in pure Rust.

## Features

- **Always on top & cross-workspace**: Uses `wlr-layer-shell` (`Layer::Overlay`) on Hyprland, Sway/SwayFX, Niri, River, and KDE Plasma 6; falls back cleanly to a frameless `xdg_toplevel` on GNOME.
- **Borderless Catime-inspired aesthetics**: Zero border stroke, centered glowing hero typography (`Glow`, `Liquid Glass`, `Neon`, `Clean`), truly transparent floating mode at rest or crystal-clear acrylic Gaussian blur, 6 built-in themes (`obsidian`, `frost`, `catppuccin`, `nord`, `sakura`, `aurora`), HiDPI fractional scaling (`wp_fractional_scale_v1`), and scroll-wheel resizing right over the card.
- **Frame-synced dragging & Ghost mode**: Smooth jitter-free dragging with optional edge snapping, hover-revealed icon controls, and one-key **Ghost click-through mode** (native empty `wl_region`).
- **4-in-1 timer + JSONL logging**: Flowtime (count-up with proportional break calculation), Stopwatch, Countdown, and 4-cycle Pomodoro, saved to `~/.local/share/flowtime/sessions.jsonl`.
- **Zero GUI settings bloat**: Controlled via the floating card, system tray icon (`StatusNotifierItem`), hot-reloaded `config.toml`, and full CLI (`flowtime status --json` for Waybar/Quickshell).

---

## Build & Install

```bash
cargo build --release
cargo install --path .
```

System libraries required at link/runtime (standard on Linux desktops): `wayland-client`, `fontconfig`, `alsa`, `dbus-1`. No GTK, Qt, or Electron required.

---

## Quick Start

```bash
# Start daemon directly (or run any start command to auto-start it)
flowtime

# Start Flowtime focus with a tag
flowtime flow -t "写Rust"

# Start a 25-minute countdown or Pomodoro
flowtime start 25m -t "Study"
flowtime pomo -t "Deep Work"

# Controls & appearance
flowtime pause | resume | toggle | next | stop | reset
flowtime ghost toggle
flowtime bg transparent     # or: flowtime bg blur
flowtime theme sakura       # obsidian | frost | catppuccin | nord | sakura | aurora
flowtime effect neon        # glow | glass | neon | clean
flowtime opacity 0.78
flowtime monitor next       # or: flowtime monitor list

# Stats, logs & diagnostics
flowtime status --json
flowtime log -n 20
flowtime stats --week
flowtime doctor
```

---

## Compositor Blur Setup

Run `flowtime doctor` to inspect your active Wayland protocols and get exact rules.

### Hyprland (0.53 – 0.57+)

```ini
layerrule = blur on, ignore_alpha 0.2, match:namespace flowtime-blur
```

### Hyprland (< 0.53)

```ini
layerrule = blur, flowtime-blur
layerrule = ignorealpha 0.2, flowtime-blur
```

### SwayFX

```ini
layer_effects "flowtime-blur" blur enable; blur_xray disable; shadows disable
```

### KDE Plasma 6

Works out of the box via `ext_background_effect_manager_v1` / `org_kde_kwin_blur_manager`.

### Suggested Keybindings (Hyprland)

```ini
bind = SUPER, F9,  exec, flowtime toggle
bind = SUPER, F10, exec, flowtime ghost toggle
bind = SUPER, F11, exec, flowtime toggle-visibility
```

---

## Waybar Integration

```jsonc
"custom/flowtime": {
    "exec": "flowtime status --json | jq -c '{text: (if .state == \"idle\" then \"\" else .display_time end), tooltip: (.mode_name + \" · \" + (.tag // \"No tag\")), class: .state}'",
    "interval": 1,
    "return-type": "json",
    "on-click": "flowtime toggle",
    "on-click-right": "flowtime ghost toggle"
}
```

---

## Configuration

Auto-generated on first launch at `~/.config/flowtime/config.toml` and hot-reloaded on save:

- `appearance.theme`: `obsidian` | `frost` | `catppuccin` | `nord` | `sakura` | `aurora`
- `appearance.background`: `blur` | `transparent`
- `appearance.effect`: `glow` | `glass` | `neon` | `clean`
- `appearance.font_family`: display font override (empty auto-detects `Outfit` / `SF Pro Display` / `Inter` / `Maple Mono` / `JetBrains Mono` / `Adwaita Sans`)
- `appearance.opacity` / `ghost_opacity` / `scale` (also adjustable via mouse scroll wheel) / `corner_radius` / `snap_to_edge`
- `timer.flowtime_break_ratio` / `pomodoro_*` / `auto_advance` / `min_log_secs`
- `alerts.desktop_notification` / `sound_enabled` / `sound_volume` / `custom_sound_path` / `pulse_on_finish`
