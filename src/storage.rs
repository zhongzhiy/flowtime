use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cli::StatsRange;
use crate::timer::{format_human, SessionRecord, TimerPhase};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("I/O error accessing session store {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    pub path: PathBuf,
}

impl SessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append a single `SessionRecord` as one JSON line (`sessions.jsonl`).
    pub fn append(&self, record: &SessionRecord) -> Result<(), StorageError> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|source| StorageError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|source| StorageError::Io {
                path: self.path.clone(),
                source,
            })?;

        let line = serde_json::to_string(record)?;
        writeln!(file, "{line}").map_err(|source| StorageError::Io {
            path: self.path.clone(),
            source,
        })?;
        Ok(())
    }

    /// Read all valid session records, returning empty `Vec` if the file does not exist
    /// and skipping blank or corrupt lines with a `tracing::warn!` log.
    pub fn read_all(&self) -> Result<Vec<SessionRecord>, StorageError> {
        let file = match fs::File::open(&self.path) {
            Ok(f) => f,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(StorageError::Io {
                    path: self.path.clone(),
                    source,
                })
            }
        };

        let reader = BufReader::new(file);
        let mut records = Vec::new();
        for (idx, line_res) in reader.lines().enumerate() {
            let line = line_res.map_err(|source| StorageError::Io {
                path: self.path.clone(),
                source,
            })?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<SessionRecord>(trimmed) {
                Ok(record) => records.push(record),
                Err(err) => {
                    tracing::warn!(
                        "skipping corrupt session line {} in {}: {err}",
                        idx + 1,
                        self.path.display()
                    );
                }
            }
        }
        Ok(records)
    }

    /// Query recent session logs (most recent first), optionally filtered by tag
    /// and truncated to `limit`.
    pub fn query_log(
        &self,
        limit: usize,
        tag_filter: Option<&str>,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let mut records = self.read_all()?;
        if let Some(tag) = tag_filter {
            records.retain(|r| r.tag.as_deref() == Some(tag));
        }
        // Reverse first so records with identical timestamps preserve newest-appended first.
        records.reverse();
        records.sort_by_key(|a| std::cmp::Reverse(a.ended_at));
        records.truncate(limit);
        Ok(records)
    }

    /// Compute aggregated focus/break statistics over `range` relative to `now`.
    pub fn compute_stats(
        &self,
        range: StatsRange,
        now: DateTime<Utc>,
    ) -> Result<StatsSummary, StorageError> {
        let records = self.read_all()?;
        let local_today = now.with_timezone(&Local).date_naive();
        let week_cutoff = now - Duration::days(7);
        let month_cutoff = now - Duration::days(30);

        let mut total_focus_secs: u64 = 0;
        let mut total_break_secs: u64 = 0;
        let mut focus_sessions: usize = 0;
        let mut completed_sessions: usize = 0;
        let mut by_tag_map: HashMap<String, (u64, usize)> = HashMap::new();

        for rec in records {
            let in_range = match range {
                StatsRange::Today => rec.ended_at.with_timezone(&Local).date_naive() == local_today,
                StatsRange::Week => rec.ended_at >= week_cutoff,
                StatsRange::Month => rec.ended_at >= month_cutoff,
                StatsRange::All => true,
            };
            if !in_range {
                continue;
            }

            if rec.completed {
                completed_sessions += 1;
            }

            match rec.phase {
                TimerPhase::Focus => {
                    total_focus_secs += rec.duration_secs;
                    focus_sessions += 1;
                    let tag_key = rec
                        .tag
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("(untagged)")
                        .to_string();
                    let entry = by_tag_map.entry(tag_key).or_insert((0, 0));
                    entry.0 += rec.duration_secs;
                    entry.1 += 1;
                }
                TimerPhase::Break => {
                    total_break_secs += rec.duration_secs;
                }
            }
        }

        let mut by_tag: Vec<TagStat> = by_tag_map
            .into_iter()
            .map(|(tag, (focus_secs, sessions))| {
                let percent = if total_focus_secs > 0 {
                    (focus_secs as f32 / total_focus_secs as f32) * 100.0
                } else {
                    0.0
                };
                TagStat {
                    tag,
                    focus_secs,
                    sessions,
                    percent,
                }
            })
            .collect();

        by_tag.sort_by(|a, b| {
            b.focus_secs
                .cmp(&a.focus_secs)
                .then_with(|| a.tag.cmp(&b.tag))
        });

        Ok(StatsSummary {
            range,
            total_focus_secs,
            total_break_secs,
            focus_sessions,
            completed_sessions,
            by_tag,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagStat {
    pub tag: String,
    pub focus_secs: u64,
    pub sessions: usize,
    pub percent: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsSummary {
    pub range: StatsRange,
    pub total_focus_secs: u64,
    pub total_break_secs: u64,
    pub focus_sessions: usize,
    pub completed_sessions: usize,
    pub by_tag: Vec<TagStat>,
}

pub fn format_log_table(records: &[SessionRecord]) -> String {
    if records.is_empty() {
        return "No session logs found.".to_string();
    }

    let mut lines = Vec::with_capacity(records.len() + 2);
    lines.push(format!(
        "{:<16}  {:<10}  {:<5}  {:<10}  {:<9}  {}",
        "ENDED", "MODE", "PHASE", "DURATION", "STATUS", "TAG"
    ));
    lines.push("-".repeat(72));

    for rec in records {
        let ended_local = rec.ended_at.with_timezone(&Local).format("%Y-%m-%d %H:%M");
        let phase = match rec.phase {
            TimerPhase::Focus => "focus",
            TimerPhase::Break => "break",
        };
        let duration = format_human(rec.duration_secs);
        let status = if rec.completed { "completed" } else { "stopped" };
        let tag = rec.tag.as_deref().unwrap_or("-");
        lines.push(format!(
            "{:<16}  {:<10}  {:<5}  {:<10}  {:<9}  {}",
            ended_local, rec.mode, phase, duration, status, tag
        ));
    }

    lines.join("\n")
}

pub fn format_stats_table(summary: &StatsSummary) -> String {
    let range_label = match summary.range {
        StatsRange::Today => "Today",
        StatsRange::Week => "Last 7 Days",
        StatsRange::Month => "Last 30 Days",
        StatsRange::All => "All Time",
    };

    let mut lines = vec![
        format!("Flowtime Stats ({range_label})"),
        "-".repeat(44),
        format!("Total Focus : {}", format_human(summary.total_focus_secs)),
        format!("Total Break : {}", format_human(summary.total_break_secs)),
        format!(
            "Sessions    : {} focus ({} completed)",
            summary.focus_sessions, summary.completed_sessions
        ),
    ];

    if !summary.by_tag.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "{:<10}  {:>8}  {:>6}  {}",
            "FOCUS", "SESSIONS", "SHARE", "TAG"
        ));
        lines.push("-".repeat(44));
        for stat in &summary.by_tag {
            lines.push(format!(
                "{:<10}  {:>8}  {:>5.1}%  {}",
                format_human(stat.focus_secs),
                stat.sessions,
                stat.percent,
                stat.tag
            ));
        }
    }

    lines.join("\n")
}

pub fn stats_to_json(summary: &StatsSummary) -> Result<String, StorageError> {
    Ok(serde_json::to_string_pretty(summary)?)
}

pub fn stats_to_csv(summary: &StatsSummary) -> String {
    let mut out = String::from("tag,focus_secs,sessions,percent\n");
    for stat in &summary.by_tag {
        out.push_str(&format!(
            "{},{},{},{:.1}\n",
            csv_escape(&stat.tag),
            stat.focus_secs,
            stat.sessions,
            stat.percent
        ));
    }
    out
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let escaped = field.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_record(
        id: &str,
        mode: &str,
        phase: TimerPhase,
        tag: Option<&str>,
        ended_at: DateTime<Utc>,
        duration_secs: u64,
        completed: bool,
    ) -> SessionRecord {
        SessionRecord {
            id: id.to_string(),
            mode: mode.to_string(),
            phase,
            tag: tag.map(ToString::to_string),
            started_at: ended_at - Duration::seconds(duration_secs as i64),
            ended_at,
            duration_secs,
            completed,
        }
    }

    #[test]
    fn missing_file_returns_empty_and_append_skips_corrupt_lines() {
        let dir = TempDir::new().unwrap();
        let store = SessionStore::new(dir.path().join("data").join("sessions.jsonl"));

        assert!(store.read_all().unwrap().is_empty());

        let now = Utc::now();
        let r1 = make_record("1", "flowtime", TimerPhase::Focus, Some("写Rust"), now, 1500, true);
        let r2 = make_record("2", "flowtime", TimerPhase::Break, Some("写Rust"), now, 300, true);
        store.append(&r1).unwrap();

        // Inject blank and corrupt lines manually
        let mut f = OpenOptions::new().append(true).open(&store.path).unwrap();
        writeln!(f).unwrap();
        writeln!(f, "{{\"corrupt\": true").unwrap();

        store.append(&r2).unwrap();

        let all = store.read_all().unwrap();
        assert_eq!(all, vec![r1, r2]);
    }

    #[test]
    fn query_log_orders_most_recent_first_filters_tag_and_limits() {
        let dir = TempDir::new().unwrap();
        let store = SessionStore::new(dir.path().join("sessions.jsonl"));
        let base = Utc::now();

        let r1 = make_record("1", "flowtime", TimerPhase::Focus, Some("rust"), base - Duration::minutes(30), 600, true);
        let r2 = make_record("2", "pomodoro", TimerPhase::Focus, Some("math"), base - Duration::minutes(20), 1500, true);
        let r3 = make_record("3", "flowtime", TimerPhase::Focus, Some("rust"), base - Duration::minutes(10), 900, false);
        store.append(&r1).unwrap();
        store.append(&r2).unwrap();
        store.append(&r3).unwrap();

        let recent_two = store.query_log(2, None).unwrap();
        assert_eq!(recent_two.len(), 2);
        assert_eq!(recent_two[0].id, "3");
        assert_eq!(recent_two[1].id, "2");

        let rust_only = store.query_log(10, Some("rust")).unwrap();
        assert_eq!(rust_only.len(), 2);
        assert_eq!(rust_only[0].id, "3");
        assert_eq!(rust_only[1].id, "1");
    }

    #[test]
    fn compute_stats_filters_ranges_sorts_tags_and_exports() {
        use chrono::TimeZone;

        let dir = TempDir::new().unwrap();
        let store = SessionStore::new(dir.path().join("sessions.jsonl"));

        let now = Local
            .with_ymd_and_hms(2026, 12, 7, 15, 0, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc);
        let today_morning = now - Duration::minutes(30);
        let three_days_ago = now - Duration::days(3);
        let fifteen_days_ago = now - Duration::days(15);
        let sixty_days_ago = now - Duration::days(60);

        let records = vec![
            make_record("1", "flowtime", TimerPhase::Focus, Some("Rust, async"), today_morning, 1800, true),
            make_record("2", "flowtime", TimerPhase::Break, Some("Rust, async"), today_morning, 360, true),
            make_record("3", "pomodoro", TimerPhase::Focus, None, three_days_ago, 1500, true),
            make_record("4", "countdown", TimerPhase::Focus, Some("Study"), fifteen_days_ago, 2400, false),
            make_record("5", "stopwatch", TimerPhase::Focus, Some("Old"), sixty_days_ago, 3600, true),
        ];
        for r in &records {
            store.append(r).unwrap();
        }

        let today_stats = store.compute_stats(StatsRange::Today, now).unwrap();
        assert_eq!(today_stats.total_focus_secs, 1800);
        assert_eq!(today_stats.total_break_secs, 360);
        assert_eq!(today_stats.focus_sessions, 1);
        assert_eq!(today_stats.completed_sessions, 2);

        let week_stats = store.compute_stats(StatsRange::Week, now).unwrap();
        assert_eq!(week_stats.total_focus_secs, 3300);
        assert_eq!(week_stats.total_break_secs, 360);
        assert_eq!(week_stats.focus_sessions, 2);
        assert_eq!(week_stats.by_tag[0].tag, "Rust, async");
        assert_eq!(week_stats.by_tag[1].tag, "(untagged)");

        let month_stats = store.compute_stats(StatsRange::Month, now).unwrap();
        assert_eq!(month_stats.total_focus_secs, 5700);
        assert_eq!(month_stats.by_tag[0].tag, "Study");
        assert_eq!(month_stats.by_tag[0].focus_secs, 2400);

        let all_stats = store.compute_stats(StatsRange::All, now).unwrap();
        assert_eq!(all_stats.total_focus_secs, 9300);
        assert_eq!(all_stats.by_tag[0].tag, "Old");

        // Exports & formatters
        let json_str = stats_to_json(&week_stats).unwrap();
        let parsed: StatsSummary = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed.total_focus_secs, 3300);

        let csv_str = stats_to_csv(&week_stats);
        assert!(csv_str.starts_with("tag,focus_secs,sessions,percent\n"));
        assert!(csv_str.contains("\"Rust, async\",1800,1,"));
        assert!(csv_str.contains("(untagged),1500,1,"));

        let table = format_stats_table(&week_stats);
        assert!(table.contains("Last 7 Days"));
        assert!(table.contains("Rust, async"));

        let log_table = format_log_table(&records[..2]);
        assert!(log_table.contains("ENDED"));
        assert!(log_table.contains("Rust, async"));
        assert_eq!(format_log_table(&[]), "No session logs found.");
    }
}
