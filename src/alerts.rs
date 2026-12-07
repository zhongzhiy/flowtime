use std::f32::consts::TAU;
use std::fs::File;
use std::num::NonZero;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rodio::{ChannelCount, Decoder, DeviceSinkBuilder, Player, SampleRate, Source};

use crate::config::AlertsConfig;
use crate::timer::{format_human, TimerPhase};

const CHIME_SAMPLE_RATE: u32 = 44_100;
const CHIME_DURATION_SECS: f32 = 1.35;
const CHIME_FADE_IN_SECS: f32 = 0.015;
const CHIME_SECOND_NOTE_ONSET_SECS: f32 = 0.12;
const CHIME_FADE_OUT_SECS: f32 = 0.06;

/// Pure-Rust synthesized soft harmonic double chime (C5 + G5 with exponential decay).
#[derive(Debug, Clone)]
pub struct ChimeSource {
    sample_idx: usize,
    total_samples: usize,
    sample_rate: SampleRate,
    channels: ChannelCount,
    volume: f32,
}

impl ChimeSource {
    /// Creates a new synthesized double chime scaled by `volume` (`0.0..=1.0`).
    pub fn new(volume: f32) -> Self {
        let clamped_volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let total_samples = (CHIME_SAMPLE_RATE as f32 * CHIME_DURATION_SECS).round() as usize;
        Self {
            sample_idx: 0,
            total_samples,
            sample_rate: NonZero::new(CHIME_SAMPLE_RATE).expect("non-zero sample rate"),
            channels: NonZero::new(1).expect("non-zero channel count"),
            volume: clamped_volume,
        }
    }
}

impl Iterator for ChimeSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.sample_idx >= self.total_samples {
            return None;
        }

        let t = self.sample_idx as f32 / CHIME_SAMPLE_RATE as f32;
        self.sample_idx += 1;

        // Note 1: C5 (523.25 Hz) + soft octave overtone at t = 0
        let env1_in = (t / CHIME_FADE_IN_SECS).clamp(0.0, 1.0);
        let env1_decay = (-t * 3.8).exp();
        let note1 = 0.55
            * env1_in
            * env1_decay
            * ((TAU * 523.25 * t).sin() + 0.15 * (TAU * 1046.50 * t).sin());

        // Note 2: G5 (783.99 Hz) + soft octave overtone entering at t = 0.12s
        let note2 = if t >= CHIME_SECOND_NOTE_ONSET_SECS {
            let t2 = t - CHIME_SECOND_NOTE_ONSET_SECS;
            let env2_in = (t2 / CHIME_FADE_IN_SECS).clamp(0.0, 1.0);
            let env2_decay = (-t2 * 3.4).exp();
            0.50 * env2_in
                * env2_decay
                * ((TAU * 783.99 * t2).sin() + 0.12 * (TAU * 1567.98 * t2).sin())
        } else {
            0.0
        };

        // Smooth end tail fade-out to prevent buffer-end clicks
        let remaining_secs = (CHIME_DURATION_SECS - t).max(0.0);
        let tail_env = (remaining_secs / CHIME_FADE_OUT_SECS).clamp(0.0, 1.0);

        let sample = ((note1 + note2) * tail_env * self.volume).clamp(-1.0, 1.0);
        Some(sample)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.total_samples.saturating_sub(self.sample_idx);
        (rem, Some(rem))
    }
}

impl Source for ChimeSource {
    fn current_span_len(&self) -> Option<usize> {
        if self.sample_idx >= self.total_samples {
            Some(0)
        } else {
            Some(self.total_samples)
        }
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(CHIME_DURATION_SECS))
    }
}

enum AudioCommand {
    PlaySound { volume: f32, custom_path: String },
    Shutdown,
}

/// Non-blocking alert dispatcher for D-Bus desktop notifications and audio chimes.
pub struct AlertService {
    audio_tx: Sender<AudioCommand>,
    _audio_worker: Option<JoinHandle<()>>,
}

impl Default for AlertService {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertService {
    /// Spawns a lightweight background audio worker thread and returns the alert service.
    pub fn new() -> Self {
        let (audio_tx, audio_rx) = mpsc::channel::<AudioCommand>();
        let worker = thread::Builder::new()
            .name("flowtime-audio".to_string())
            .spawn(move || run_audio_worker(audio_rx))
            .ok();
        if worker.is_none() {
            tracing::warn!("failed to spawn audio worker thread");
        }
        Self {
            audio_tx,
            _audio_worker: worker,
        }
    }

    /// Dispatches completion desktop notification and chime according to `alerts`.
    pub fn notify_phase_finished(
        &self,
        alerts: &AlertsConfig,
        mode_name: &str,
        phase: TimerPhase,
        tag: Option<&str>,
        duration_secs: u64,
        next_hint: &str,
    ) {
        if alerts.desktop_notification {
            let phase_label = match phase {
                TimerPhase::Focus => "Focus",
                TimerPhase::Break => "Break",
            };
            let summary = format!("{mode_name} {phase_label} Complete");

            let mut parts = vec![format!("Duration: {}", format_human(duration_secs))];
            if let Some(tag_text) = tag.map(str::trim).filter(|s| !s.is_empty()) {
                parts.push(format!("Tag: {tag_text}"));
            }
            if !next_hint.trim().is_empty() {
                parts.push(format!("Next: {}", next_hint.trim()));
            }
            let body = parts.join(" · ");
            dispatch_notification(summary, body);
        }

        if alerts.sound_enabled {
            if let Err(err) = self.audio_tx.send(AudioCommand::PlaySound {
                volume: alerts.sound_volume,
                custom_path: alerts.custom_sound_path.clone(),
            }) {
                tracing::warn!("failed to queue chime playback: {err}");
            }
        }
    }

    /// Sends an informational desktop notification in a fire-and-forget thread.
    pub fn notify_info(&self, title: &str, body: &str) {
        dispatch_notification(title.to_string(), body.to_string());
    }
}

impl Drop for AlertService {
    fn drop(&mut self) {
        let _ = self.audio_tx.send(AudioCommand::Shutdown);
    }
}

fn dispatch_notification(summary: String, body: String) {
    let spawn_res = thread::Builder::new()
        .name("flowtime-notify".to_string())
        .spawn(move || {
            if let Err(err) = notify_rust::Notification::new()
                .appname("Flowtime")
                .summary(&summary)
                .body(&body)
                .icon("alarm-symbolic")
                .show()
            {
                tracing::warn!("desktop notification unavailable: {err}");
            }
        });
    if let Err(err) = spawn_res {
        tracing::warn!("failed to spawn notification thread: {err}");
    }
}

fn run_audio_worker(rx: mpsc::Receiver<AudioCommand>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AudioCommand::Shutdown => break,
            AudioCommand::PlaySound {
                volume,
                custom_path,
            } => {
                play_sound_blocking(volume, &custom_path);
            }
        }
    }
}

fn play_sound_blocking(volume: f32, custom_path: &str) {
    let vol = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.55
    };
    if vol <= 0.0 {
        return;
    }

    let mut sink = match DeviceSinkBuilder::open_default_sink() {
        Ok(sink) => sink,
        Err(err) => {
            tracing::warn!("audio output unavailable, skipping chime: {err}");
            return;
        }
    };
    sink.log_on_drop(false);

    let player = Player::connect_new(sink.mixer());

    let trimmed_path = custom_path.trim();
    let played_custom = if !trimmed_path.is_empty() {
        try_append_custom_sound(&player, Path::new(trimmed_path), vol)
    } else {
        false
    };

    if !played_custom {
        player.append(ChimeSource::new(vol));
    }

    player.sleep_until_end();
}

fn try_append_custom_sound(player: &Player, path: &Path, volume: f32) -> bool {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) => {
            tracing::warn!(
                "failed to open custom sound '{}': {err}; falling back to built-in chime",
                path.display()
            );
            return false;
        }
    };

    match Decoder::try_from(file) {
        Ok(decoder) => {
            player.append(decoder.amplify(volume));
            true
        }
        Err(err) => {
            tracing::warn!(
                "failed to decode custom sound '{}': {err}; falling back to built-in chime",
                path.display()
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_source_generates_finite_bounded_non_silent_samples() {
        let source = ChimeSource::new(0.55);
        assert_eq!(source.channels().get(), 1);
        assert_eq!(source.sample_rate().get(), 44_100);
        assert_eq!(source.current_span_len(), Some(source.total_samples));

        let expected_len = (44_100.0 * 1.35_f32).round() as usize;
        let samples: Vec<f32> = source.collect();
        assert_eq!(samples.len(), expected_len);

        let mut sum_sq = 0.0_f64;
        for &s in &samples {
            assert!(s.is_finite(), "chime sample must be finite");
            assert!(
                (-1.0..=1.0).contains(&s),
                "chime sample {s} out of [-1.0, 1.0] bounds"
            );
            sum_sq += f64::from(s) * f64::from(s);
        }

        let rms = (sum_sq / samples.len() as f64).sqrt();
        assert!(rms > 0.01, "expected non-zero RMS energy, got {rms}");
    }

    #[test]
    fn chime_source_handles_zero_and_nan_volume() {
        let zero: Vec<f32> = ChimeSource::new(0.0).collect();
        assert!(zero.iter().all(|&s| s == 0.0));

        let nan: Vec<f32> = ChimeSource::new(f32::NAN).collect();
        assert!(nan.iter().all(|&s| s.is_finite() && s == 0.0));
    }

    #[test]
    fn missing_custom_sound_falls_back_cleanly() {
        let (player, _queue) = Player::new();
        let ok = try_append_custom_sound(
            &player,
            Path::new("/nonexistent/flowtime_missing_chime.wav"),
            0.5,
        );
        assert!(!ok);
        assert!(player.empty());
    }
}
