pub mod duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use duration::{format_clock, format_human, parse_duration, DurationError};

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimerPhase {
    Focus,
    Break,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunState {
    Idle,
    Running,
    Paused,
    WaitingNext,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerMode {
    Flowtime {
        break_ratio: f32,
    },
    Stopwatch,
    Countdown {
        target_secs: u64,
    },
    Pomodoro {
        focus_secs: u64,
        short_break_secs: u64,
        long_break_secs: u64,
        cycles_before_long: u32,
        current_cycle: u32,
    },
}

impl TimerMode {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Flowtime { .. } => "flowtime",
            Self::Stopwatch => "stopwatch",
            Self::Countdown { .. } => "countdown",
            Self::Pomodoro { .. } => "pomodoro",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Flowtime { .. } => "Flowtime",
            Self::Stopwatch => "Stopwatch",
            Self::Countdown { .. } => "Countdown",
            Self::Pomodoro { .. } => "Pomodoro",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimerConfig {
    pub flowtime_break_ratio: f32,
    pub pomodoro_focus_mins: u64,
    pub pomodoro_short_break_mins: u64,
    pub pomodoro_long_break_mins: u64,
    pub pomodoro_cycles: u32,
    pub auto_advance: bool,
    pub min_log_secs: u64,
}

impl Default for TimerConfig {
    fn default() -> Self {
        Self {
            flowtime_break_ratio: 0.2,
            pomodoro_focus_mins: 25,
            pomodoro_short_break_mins: 5,
            pomodoro_long_break_mins: 15,
            pomodoro_cycles: 4,
            auto_advance: false,
            min_log_secs: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub mode: String,
    pub phase: TimerPhase,
    pub tag: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_secs: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimerSnapshot {
    pub state: TimerRunState,
    pub mode_name: String,
    pub phase: TimerPhase,
    pub tag: Option<String>,
    pub display_time: String,
    pub elapsed_secs: u64,
    pub remaining_secs: Option<u64>,
    pub progress: f32,
    pub cycle_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimerEvent {
    SessionLogged(SessionRecord),
    PhaseFinished {
        mode_name: String,
        phase: TimerPhase,
        tag: Option<String>,
        duration_secs: u64,
        next_hint: String,
    },
    NeedRedraw,
}

#[derive(Debug, Clone)]
pub struct TimerEngine {
    config: TimerConfig,
    mode: TimerMode,
    phase: TimerPhase,
    state: TimerRunState,
    tag: Option<String>,
    started_at_mono: Option<Instant>,
    accumulated_before_pause: Duration,
    wall_started_at: Option<DateTime<Utc>>,
    flowtime_break_secs: Option<u64>,
    finished_duration_secs: u64,
    last_drawn_secs: Option<u64>,
}

impl TimerEngine {
    pub fn new(config: TimerConfig) -> Self {
        Self {
            mode: TimerMode::Flowtime {
                break_ratio: config.flowtime_break_ratio,
            },
            config,
            phase: TimerPhase::Focus,
            state: TimerRunState::Idle,
            tag: None,
            started_at_mono: None,
            accumulated_before_pause: Duration::ZERO,
            wall_started_at: None,
            flowtime_break_secs: None,
            finished_duration_secs: 0,
            last_drawn_secs: None,
        }
    }

    pub fn update_config(&mut self, config: TimerConfig) {
        self.config = config;
        if let TimerMode::Flowtime { break_ratio } = &mut self.mode {
            *break_ratio = self.config.flowtime_break_ratio;
        }
    }

    pub fn config(&self) -> &TimerConfig {
        &self.config
    }

    pub fn state(&self) -> TimerRunState {
        self.state
    }

    pub fn mode(&self) -> &TimerMode {
        &self.mode
    }

    pub fn phase(&self) -> TimerPhase {
        self.phase
    }

    pub fn start_flow(&mut self, tag: Option<String>, now: Instant) -> Vec<TimerEvent> {
        let mut events = self.finish_active_before_switch(now);
        self.mode = TimerMode::Flowtime {
            break_ratio: self.config.flowtime_break_ratio,
        };
        self.phase = TimerPhase::Focus;
        self.begin_run(normalize_tag(tag), now);
        events.push(TimerEvent::NeedRedraw);
        events
    }

    pub fn start_stopwatch(&mut self, tag: Option<String>, now: Instant) -> Vec<TimerEvent> {
        let mut events = self.finish_active_before_switch(now);
        self.mode = TimerMode::Stopwatch;
        self.phase = TimerPhase::Focus;
        self.begin_run(normalize_tag(tag), now);
        events.push(TimerEvent::NeedRedraw);
        events
    }

    pub fn start_countdown(
        &mut self,
        target_secs: u64,
        tag: Option<String>,
        now: Instant,
    ) -> Vec<TimerEvent> {
        let mut events = self.finish_active_before_switch(now);
        self.mode = TimerMode::Countdown {
            target_secs: target_secs.max(1),
        };
        self.phase = TimerPhase::Focus;
        self.begin_run(normalize_tag(tag), now);
        events.push(TimerEvent::NeedRedraw);
        events
    }

    pub fn start_pomo(&mut self, tag: Option<String>, now: Instant) -> Vec<TimerEvent> {
        let mut events = self.finish_active_before_switch(now);
        let focus_secs = self.config.pomodoro_focus_mins.max(1) * 60;
        let short_break_secs = self.config.pomodoro_short_break_mins.max(1) * 60;
        let long_break_secs = self.config.pomodoro_long_break_mins.max(1) * 60;
        let cycles_before_long = self.config.pomodoro_cycles.max(1);
        self.mode = TimerMode::Pomodoro {
            focus_secs,
            short_break_secs,
            long_break_secs,
            cycles_before_long,
            current_cycle: 1,
        };
        self.phase = TimerPhase::Focus;
        self.begin_run(normalize_tag(tag), now);
        events.push(TimerEvent::NeedRedraw);
        events
    }

    pub fn pause(&mut self, now: Instant) -> Vec<TimerEvent> {
        if self.state != TimerRunState::Running {
            return Vec::new();
        }
        let elapsed = self.current_elapsed(now);
        self.accumulated_before_pause = elapsed;
        self.started_at_mono = None;
        self.state = TimerRunState::Paused;
        vec![TimerEvent::NeedRedraw]
    }

    pub fn resume(&mut self, now: Instant) -> Vec<TimerEvent> {
        if self.state != TimerRunState::Paused {
            return Vec::new();
        }
        self.started_at_mono = Some(now);
        self.state = TimerRunState::Running;
        vec![TimerEvent::NeedRedraw]
    }

    pub fn toggle(&mut self, now: Instant) -> Vec<TimerEvent> {
        match self.state {
            TimerRunState::Running => self.pause(now),
            TimerRunState::Paused => self.resume(now),
            TimerRunState::WaitingNext => self.next_phase(now),
            TimerRunState::Idle => match self.mode {
                TimerMode::Flowtime { .. } => self.start_flow(self.tag.clone(), now),
                TimerMode::Stopwatch => self.start_stopwatch(self.tag.clone(), now),
                TimerMode::Countdown { target_secs } => {
                    self.start_countdown(target_secs, self.tag.clone(), now)
                }
                TimerMode::Pomodoro { .. } => self.start_pomo(self.tag.clone(), now),
            },
        }
    }

    pub fn next_phase(&mut self, now: Instant) -> Vec<TimerEvent> {
        let mut events = Vec::new();
        match (&self.mode.clone(), self.phase, self.state) {
            (TimerMode::Flowtime { break_ratio }, TimerPhase::Focus, TimerRunState::Running | TimerRunState::Paused) => {
                let elapsed_secs = self.current_elapsed(now).as_secs();
                if let Some(rec) = self.build_session_record(elapsed_secs, true) {
                    events.push(TimerEvent::SessionLogged(rec));
                }
                let break_secs = compute_flowtime_break_secs(elapsed_secs, *break_ratio);
                self.phase = TimerPhase::Break;
                self.flowtime_break_secs = Some(break_secs);
                self.begin_run(self.tag.clone(), now);
                events.push(TimerEvent::NeedRedraw);
            }
            (TimerMode::Flowtime { .. }, TimerPhase::Break, _) => {
                if matches!(self.state, TimerRunState::Running | TimerRunState::Paused) {
                    let elapsed_secs = self.current_elapsed(now).as_secs();
                    if let Some(rec) = self.build_session_record(elapsed_secs, false) {
                        events.push(TimerEvent::SessionLogged(rec));
                    }
                }
                self.phase = TimerPhase::Focus;
                self.flowtime_break_secs = None;
                self.begin_run(self.tag.clone(), now);
                events.push(TimerEvent::NeedRedraw);
            }
            (
                TimerMode::Pomodoro {
                    short_break_secs,
                    long_break_secs,
                    cycles_before_long,
                    current_cycle,
                    ..
                },
                TimerPhase::Focus,
                state,
            ) => {
                if matches!(state, TimerRunState::Running | TimerRunState::Paused) {
                    let elapsed_secs = self.current_elapsed(now).as_secs();
                    if let Some(rec) = self.build_session_record(elapsed_secs, false) {
                        events.push(TimerEvent::SessionLogged(rec));
                    }
                }
                let _next_break = if *current_cycle >= *cycles_before_long {
                    *long_break_secs
                } else {
                    *short_break_secs
                };
                self.phase = TimerPhase::Break;
                self.begin_run(self.tag.clone(), now);
                events.push(TimerEvent::NeedRedraw);
            }
            (
                TimerMode::Pomodoro {
                    cycles_before_long,
                    current_cycle,
                    ..
                },
                TimerPhase::Break,
                state,
            ) => {
                if matches!(state, TimerRunState::Running | TimerRunState::Paused) {
                    let elapsed_secs = self.current_elapsed(now).as_secs();
                    if let Some(rec) = self.build_session_record(elapsed_secs, false) {
                        events.push(TimerEvent::SessionLogged(rec));
                    }
                }
                let next_cycle = if *current_cycle >= *cycles_before_long {
                    1
                } else {
                    *current_cycle + 1
                };
                if let TimerMode::Pomodoro { current_cycle, .. } = &mut self.mode {
                    *current_cycle = next_cycle;
                }
                self.phase = TimerPhase::Focus;
                self.begin_run(self.tag.clone(), now);
                events.push(TimerEvent::NeedRedraw);
            }
            (TimerMode::Countdown { target_secs }, _, TimerRunState::WaitingNext) => {
                let target = *target_secs;
                self.phase = TimerPhase::Focus;
                self.mode = TimerMode::Countdown {
                    target_secs: target,
                };
                self.begin_run(self.tag.clone(), now);
                events.push(TimerEvent::NeedRedraw);
            }
            _ => {}
        }
        events
    }

    pub fn stop(&mut self, now: Instant) -> Vec<TimerEvent> {
        let mut events = Vec::new();
        if matches!(self.state, TimerRunState::Running | TimerRunState::Paused) {
            let elapsed_secs = self.current_elapsed(now).as_secs();
            let completed = matches!(self.mode, TimerMode::Stopwatch)
                || (matches!(self.mode, TimerMode::Flowtime { .. })
                    && self.phase == TimerPhase::Focus);
            if let Some(rec) = self.build_session_record(elapsed_secs, completed) {
                events.push(TimerEvent::SessionLogged(rec));
            }
        }
        self.reset_to_idle();
        events.push(TimerEvent::NeedRedraw);
        events
    }

    pub fn reset(&mut self) -> Vec<TimerEvent> {
        self.reset_to_idle();
        vec![TimerEvent::NeedRedraw]
    }

    pub fn set_tag(&mut self, text: String) -> Vec<TimerEvent> {
        self.tag = normalize_tag(Some(text));
        vec![TimerEvent::NeedRedraw]
    }

    pub fn tick(&mut self, now: Instant) -> Vec<TimerEvent> {
        if self.state != TimerRunState::Running {
            return Vec::new();
        }

        let elapsed = self.current_elapsed(now);
        let elapsed_secs = elapsed.as_secs();
        let mut events = Vec::new();

        if let Some(target_secs) = self.active_target_secs() {
            if elapsed_secs >= target_secs {
                let completed_phase = self.phase;
                let mode_name = self.mode.display_name().to_string();
                let tag = self.tag.clone();

                if let Some(rec) = self.build_session_record(target_secs, true) {
                    events.push(TimerEvent::SessionLogged(rec));
                }

                let next_hint = self.next_phase_hint();
                events.push(TimerEvent::PhaseFinished {
                    mode_name,
                    phase: completed_phase,
                    tag,
                    duration_secs: target_secs,
                    next_hint,
                });

                if self.config.auto_advance {
                    self.advance_after_completion(now);
                } else {
                    self.state = TimerRunState::WaitingNext;
                    self.started_at_mono = None;
                    self.accumulated_before_pause = Duration::from_secs(target_secs);
                    self.finished_duration_secs = target_secs;
                    self.last_drawn_secs = Some(target_secs);
                }
                events.push(TimerEvent::NeedRedraw);
                return events;
            }
        }

        if self.last_drawn_secs != Some(elapsed_secs) {
            self.last_drawn_secs = Some(elapsed_secs);
            events.push(TimerEvent::NeedRedraw);
        }

        events
    }

    pub fn snapshot(&self, now: Instant) -> TimerSnapshot {
        let elapsed_secs = match self.state {
            TimerRunState::Idle => 0,
            TimerRunState::WaitingNext => self.finished_duration_secs,
            TimerRunState::Running | TimerRunState::Paused => self.current_elapsed(now).as_secs(),
        };

        let target_secs = self.active_target_secs();
        let (display_secs, remaining_secs, progress) = match target_secs {
            Some(target) => {
                let rem = if self.state == TimerRunState::Idle {
                    target
                } else {
                    target.saturating_sub(elapsed_secs)
                };
                let prog = if target == 0 || self.state == TimerRunState::Idle {
                    0.0
                } else {
                    (elapsed_secs as f32 / target as f32).clamp(0.0, 1.0)
                };
                (rem, Some(rem), prog)
            }
            None => {
                // Count-up modes wrap visual bar smoothly every 60s when running
                let prog = if self.state == TimerRunState::Idle {
                    0.0
                } else {
                    ((elapsed_secs % 60) as f32) / 60.0
                };
                (elapsed_secs, None, prog)
            }
        };

        let cycle_label = match &self.mode {
            TimerMode::Pomodoro {
                cycles_before_long,
                current_cycle,
                ..
            } => Some(format!("{current_cycle}/{cycles_before_long}")),
            _ => None,
        };

        TimerSnapshot {
            state: self.state,
            mode_name: self.mode.display_name().to_string(),
            phase: self.phase,
            tag: self.tag.clone(),
            display_time: format_clock(display_secs),
            elapsed_secs,
            remaining_secs,
            progress,
            cycle_label,
        }
    }

    fn begin_run(&mut self, tag: Option<String>, now: Instant) {
        self.tag = tag;
        self.state = TimerRunState::Running;
        self.started_at_mono = Some(now);
        self.accumulated_before_pause = Duration::ZERO;
        self.wall_started_at = Some(Utc::now());
        self.finished_duration_secs = 0;
        self.last_drawn_secs = Some(0);
    }

    fn reset_to_idle(&mut self) {
        self.state = TimerRunState::Idle;
        self.phase = TimerPhase::Focus;
        self.started_at_mono = None;
        self.accumulated_before_pause = Duration::ZERO;
        self.wall_started_at = None;
        self.flowtime_break_secs = None;
        self.finished_duration_secs = 0;
        self.last_drawn_secs = None;
        if let TimerMode::Pomodoro { current_cycle, .. } = &mut self.mode {
            *current_cycle = 1;
        }
    }

    fn finish_active_before_switch(&mut self, now: Instant) -> Vec<TimerEvent> {
        if matches!(self.state, TimerRunState::Running | TimerRunState::Paused) {
            let elapsed_secs = self.current_elapsed(now).as_secs();
            let completed = matches!(self.mode, TimerMode::Stopwatch)
                || (matches!(self.mode, TimerMode::Flowtime { .. })
                    && self.phase == TimerPhase::Focus);
            if let Some(rec) = self.build_session_record(elapsed_secs, completed) {
                return vec![TimerEvent::SessionLogged(rec)];
            }
        }
        Vec::new()
    }

    fn advance_after_completion(&mut self, now: Instant) {
        match (&self.mode.clone(), self.phase) {
            (TimerMode::Pomodoro { .. }, TimerPhase::Focus) => {
                self.phase = TimerPhase::Break;
                self.begin_run(self.tag.clone(), now);
            }
            (
                TimerMode::Pomodoro {
                    cycles_before_long,
                    current_cycle,
                    ..
                },
                TimerPhase::Break,
            ) => {
                let next_cycle = if *current_cycle >= *cycles_before_long {
                    1
                } else {
                    *current_cycle + 1
                };
                if let TimerMode::Pomodoro { current_cycle, .. } = &mut self.mode {
                    *current_cycle = next_cycle;
                }
                self.phase = TimerPhase::Focus;
                self.begin_run(self.tag.clone(), now);
            }
            (TimerMode::Flowtime { .. }, TimerPhase::Break) => {
                self.phase = TimerPhase::Focus;
                self.flowtime_break_secs = None;
                self.begin_run(self.tag.clone(), now);
            }
            _ => {
                self.reset_to_idle();
            }
        }
    }

    fn current_elapsed(&self, now: Instant) -> Duration {
        match self.started_at_mono {
            Some(start) => {
                self.accumulated_before_pause + now.saturating_duration_since(start)
            }
            None => self.accumulated_before_pause,
        }
    }

    fn active_target_secs(&self) -> Option<u64> {
        match (&self.mode, self.phase) {
            (TimerMode::Flowtime { .. }, TimerPhase::Focus) => None,
            (TimerMode::Flowtime { .. }, TimerPhase::Break) => self.flowtime_break_secs,
            (TimerMode::Stopwatch, _) => None,
            (TimerMode::Countdown { target_secs }, _) => Some(*target_secs),
            (TimerMode::Pomodoro { focus_secs, .. }, TimerPhase::Focus) => Some(*focus_secs),
            (
                TimerMode::Pomodoro {
                    short_break_secs,
                    long_break_secs,
                    cycles_before_long,
                    current_cycle,
                    ..
                },
                TimerPhase::Break,
            ) => {
                if *current_cycle >= *cycles_before_long {
                    Some(*long_break_secs)
                } else {
                    Some(*short_break_secs)
                }
            }
        }
    }

    fn next_phase_hint(&self) -> String {
        match (&self.mode, self.phase) {
            (
                TimerMode::Pomodoro {
                    short_break_secs,
                    long_break_secs,
                    cycles_before_long,
                    current_cycle,
                    ..
                },
                TimerPhase::Focus,
            ) => {
                if *current_cycle >= *cycles_before_long {
                    format!("Long break ({})", format_human(*long_break_secs))
                } else {
                    format!("Short break ({})", format_human(*short_break_secs))
                }
            }
            (TimerMode::Pomodoro { focus_secs, .. }, TimerPhase::Break) => {
                format!("Focus ({})", format_human(*focus_secs))
            }
            (TimerMode::Flowtime { .. }, TimerPhase::Break) => "Ready to focus".to_string(),
            _ => "Done".to_string(),
        }
    }

    fn build_session_record(&self, duration_secs: u64, completed: bool) -> Option<SessionRecord> {
        if duration_secs < self.config.min_log_secs {
            return None;
        }
        let ended_at = Utc::now();
        let started_at = self.wall_started_at.unwrap_or(ended_at);
        let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}-{seq}", ended_at.timestamp_millis());
        Some(SessionRecord {
            id,
            mode: self.mode.kind_name().to_string(),
            phase: self.phase,
            tag: self.tag.clone(),
            started_at,
            ended_at,
            duration_secs,
            completed,
        })
    }
}

pub fn compute_flowtime_break_secs(focus_secs: u64, break_ratio: f32) -> u64 {
    let clamped_ratio = break_ratio.clamp(0.05, 1.0) as f64;
    ((focus_secs as f64) * clamped_ratio).round().max(1.0) as u64
}

fn normalize_tag(tag: Option<String>) -> Option<String> {
    tag.and_then(|t| {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowtime_computes_proportional_break_and_logs_focus() {
        let cfg = TimerConfig {
            flowtime_break_ratio: 0.2,
            min_log_secs: 60,
            ..Default::default()
        };
        let mut engine = TimerEngine::new(cfg);
        let t0 = Instant::now();

        engine.start_flow(Some("写Rust".to_string()), t0);
        let t1 = t0 + Duration::from_secs(1500); // 25 min focus
        let snap = engine.snapshot(t1);
        assert_eq!(snap.display_time, "25:00");
        assert_eq!(snap.remaining_secs, None);

        let events = engine.next_phase(t1);
        assert!(events.iter().any(|e| matches!(
            e,
            TimerEvent::SessionLogged(rec) if rec.duration_secs == 1500 && rec.completed && rec.tag.as_deref() == Some("写Rust")
        )));

        // Break should be 25m * 0.2 = 5m (300s)
        let break_snap = engine.snapshot(t1);
        assert_eq!(break_snap.phase, TimerPhase::Break);
        assert_eq!(break_snap.remaining_secs, Some(300));
        assert_eq!(break_snap.display_time, "05:00");

        let t2 = t1 + Duration::from_secs(300);
        let finish_events = engine.tick(t2);
        assert!(finish_events
            .iter()
            .any(|e| matches!(e, TimerEvent::PhaseFinished { phase: TimerPhase::Break, .. })));
        assert_eq!(engine.state(), TimerRunState::WaitingNext);
    }

    #[test]
    fn countdown_reaches_zero_and_waits_for_next() {
        let cfg = TimerConfig {
            min_log_secs: 10,
            auto_advance: false,
            ..Default::default()
        };
        let mut engine = TimerEngine::new(cfg);
        let t0 = Instant::now();
        engine.start_countdown(30, None, t0);

        let mid = t0 + Duration::from_secs(10);
        engine.tick(mid);
        assert_eq!(engine.snapshot(mid).display_time, "00:20");

        let end = t0 + Duration::from_secs(30);
        let events = engine.tick(end);
        assert!(events.iter().any(|e| matches!(
            e,
            TimerEvent::SessionLogged(rec) if rec.duration_secs == 30 && rec.completed
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, TimerEvent::PhaseFinished { .. })));
        assert_eq!(engine.state(), TimerRunState::WaitingNext);
        assert_eq!(engine.snapshot(end).display_time, "00:00");
    }

    #[test]
    fn pomodoro_four_cycles_trigger_long_break() {
        let cfg = TimerConfig {
            pomodoro_focus_mins: 25,
            pomodoro_short_break_mins: 5,
            pomodoro_long_break_mins: 15,
            pomodoro_cycles: 4,
            auto_advance: true,
            min_log_secs: 60,
            ..Default::default()
        };
        let mut engine = TimerEngine::new(cfg);
        let mut t = Instant::now();
        engine.start_pomo(None, t);

        for cycle in 1..=4 {
            assert_eq!(engine.snapshot(t).cycle_label.as_deref(), Some(&*format!("{cycle}/4")));
            t += Duration::from_secs(25 * 60);
            engine.tick(t);
            assert_eq!(engine.phase(), TimerPhase::Break);

            let expected_break = if cycle == 4 { 15 * 60 } else { 5 * 60 };
            assert_eq!(engine.snapshot(t).remaining_secs, Some(expected_break));

            t += Duration::from_secs(expected_break);
            engine.tick(t);
            assert_eq!(engine.phase(), TimerPhase::Focus);
        }
        // Wraps back to 1/4 after long break
        assert_eq!(engine.snapshot(t).cycle_label.as_deref(), Some("1/4"));
    }

    #[test]
    fn pause_and_resume_have_zero_drift() {
        let mut engine = TimerEngine::new(TimerConfig::default());
        let t0 = Instant::now();
        engine.start_countdown(100, None, t0);

        let t1 = t0 + Duration::from_secs(25);
        engine.pause(t1);
        assert_eq!(engine.snapshot(t1 + Duration::from_secs(500)).remaining_secs, Some(75));

        let t2 = t1 + Duration::from_secs(500);
        engine.resume(t2);
        let t3 = t2 + Duration::from_secs(10);
        assert_eq!(engine.snapshot(t3).remaining_secs, Some(65));
    }

    #[test]
    fn min_log_secs_filters_short_interruptions() {
        let cfg = TimerConfig {
            min_log_secs: 60,
            ..Default::default()
        };
        let mut engine = TimerEngine::new(cfg);
        let t0 = Instant::now();
        engine.start_stopwatch(None, t0);

        let events = engine.stop(t0 + Duration::from_secs(59));
        assert!(!events
            .iter()
            .any(|e| matches!(e, TimerEvent::SessionLogged(_))));

        engine.start_stopwatch(None, t0);
        let events = engine.stop(t0 + Duration::from_secs(60));
        assert!(events
            .iter()
            .any(|e| matches!(e, TimerEvent::SessionLogged(rec) if rec.duration_secs == 60)));
    }
}
