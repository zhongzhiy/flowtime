use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundMode {
    Blur,
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ThemeName {
    #[default]
    Catime,
    Obsidian,
    Frost,
    Catppuccin,
    Nord,
    Sakura,
    Sunset,
    Aurora,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum TextEffect {
    #[default]
    Clean,
    Glass,
    Glow,
    Neon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum FontPreset {
    #[default]
    Wallpoet,
    Silkscreen,
    Jacquard,
    Chakra,
    Serif,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ToggleArg {
    On,
    Off,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum BgArg {
    Blur,
    Transparent,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum StatsRange {
    Today,
    Week,
    Month,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Table,
    Json,
    Csv,
}

#[derive(Debug, Parser)]
#[command(
    name = "flowtime",
    version,
    about = "Borderless glass floating Wayland timer for Linux work and study"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start the floating timer daemon and system tray
    Daemon,

    /// Start a Flowtime focus session (counts up, computes proportional break)
    Flow {
        /// Optional task tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Start a pure stopwatch session
    Stopwatch {
        /// Optional task tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Start a countdown timer (e.g. 25m, 1h30m, 90s, 45)
    #[command(visible_alias = "start")]
    Countdown {
        /// Duration expression (e.g. 25m, 1h30m, 90s, or plain minutes like 45)
        duration: String,
        /// Optional task tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Start a Pomodoro session (focus / short break / long break)
    Pomo {
        /// Optional task tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Pause the active timer
    Pause,

    /// Resume a paused timer
    Resume,

    /// Toggle pause/resume on the active timer
    Toggle,

    /// Advance to the next phase (start Flowtime break or next Pomodoro phase)
    #[command(visible_aliases = ["break", "skip"])]
    Next,

    /// Stop the current timer and log session if >= min_log_secs
    Stop,

    /// Reset the current timer to Idle without logging
    Reset,

    /// Update or clear the active session tag (pass "" to clear)
    Tag {
        /// New tag text (empty string clears the tag)
        text: String,
    },

    /// Show the floating glass card
    Show,

    /// Hide the floating glass card
    Hide,

    /// Toggle floating card visibility
    ToggleVisibility,

    /// Control Ghost click-through mode
    Ghost {
        #[arg(value_enum, default_value_t = ToggleArg::Toggle)]
        mode: ToggleArg,
    },

    /// Switch background between blur and transparent
    Bg {
        #[arg(value_enum, default_value_t = BgArg::Toggle)]
        mode: BgArg,
    },

    /// Switch glass card theme
    Theme {
        #[arg(value_enum)]
        name: ThemeName,
    },

    /// Switch Catime-style text rendering effect
    Effect {
        #[arg(value_enum)]
        name: TextEffect,
    },

    /// Switch display typography font preset
    Font {
        #[arg(value_enum)]
        name: FontPreset,
    },

    /// Set card opacity (0.15..=0.95)
    Opacity {
        /// Opacity value between 0.15 and 0.95
        value: f32,
    },

    /// Switch target monitor or list available monitors (<name|next|list>)
    Monitor {
        /// Monitor name, "next", or "list"
        target: String,
    },

    /// Print current timer and window status
    Status {
        /// Output JSON suitable for Waybar / Quickshell integration
        #[arg(long)]
        json: bool,
    },

    /// View recent focus/break session logs
    Log {
        /// Maximum number of recent entries to show
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Filter entries by tag
        #[arg(short, long)]
        tag: Option<String>,
        /// Output as JSON array
        #[arg(long)]
        json: bool,
    },

    /// View aggregated time statistics
    Stats {
        #[arg(long, value_enum, default_value_t = StatsRange::Today)]
        range: StatsRange,
        /// Show today's statistics
        #[arg(long)]
        today: bool,
        /// Show this week's statistics (last 7 days)
        #[arg(long)]
        week: bool,
        /// Show this month's statistics (last 30 days)
        #[arg(long)]
        month: bool,
        /// Show all-time statistics
        #[arg(long)]
        all: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
        /// Output as CSV
        #[arg(long)]
        csv: bool,
    },

    /// Inspect Wayland compositor protocol support and print blur setup hints
    Doctor,

    /// Gracefully stop the running daemon
    Quit,
}

impl Command {
    pub fn resolve_stats_args(
        range: StatsRange,
        today: bool,
        week: bool,
        month: bool,
        all: bool,
        json: bool,
        csv: bool,
    ) -> (StatsRange, ExportFormat) {
        let effective_range = if all {
            StatsRange::All
        } else if month {
            StatsRange::Month
        } else if week {
            StatsRange::Week
        } else if today {
            StatsRange::Today
        } else {
            range
        };
        let format = if json {
            ExportFormat::Json
        } else if csv {
            ExportFormat::Csv
        } else {
            ExportFormat::Table
        };
        (effective_range, format)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_countdown_alias_start() {
        let cli = Cli::try_parse_from(["flowtime", "start", "25m", "-t", "Rust"]).unwrap();
        match cli.command {
            Some(Command::Countdown { duration, tag }) => {
                assert_eq!(duration, "25m");
                assert_eq!(tag.as_deref(), Some("Rust"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_ghost_and_bg_defaults() {
        let cli = Cli::try_parse_from(["flowtime", "ghost"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Ghost {
                mode: ToggleArg::Toggle
            })
        ));

        let cli = Cli::try_parse_from(["flowtime", "bg", "transparent"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Bg {
                mode: BgArg::Transparent
            })
        ));
    }

    #[test]
    fn parses_font_and_theme_catime_presets() {
        let cli = Cli::try_parse_from(["flowtime", "font", "silkscreen"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Font {
                name: FontPreset::Silkscreen
            })
        ));

        let cli = Cli::try_parse_from(["flowtime", "theme", "catime"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Theme {
                name: ThemeName::Catime
            })
        ));
    }

    #[test]
    fn resolves_stats_flags() {
        assert_eq!(
            Command::resolve_stats_args(StatsRange::Today, false, true, false, false, true, false),
            (StatsRange::Week, ExportFormat::Json)
        );
        assert_eq!(
            Command::resolve_stats_args(StatsRange::Today, false, false, false, true, false, true),
            (StatsRange::All, ExportFormat::Csv)
        );
    }
}
