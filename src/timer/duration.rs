use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DurationError {
    #[error("duration string cannot be empty")]
    Empty,
    #[error("invalid duration format: '{0}' (examples: 25m, 1h30m, 90s, 45)")]
    InvalidFormat(String),
    #[error("duration must be greater than zero")]
    Zero,
    #[error("duration overflows supported range")]
    Overflow,
}

/// Parse human-friendly duration strings such as `25m`, `1h30m`, `1h20m15s`, `90s`,
/// or a plain integer interpreted as minutes (e.g. `45` -> `2700` seconds).
pub fn parse_duration(input: &str) -> Result<u64, DurationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(DurationError::Empty);
    }

    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        let mins: u64 = trimmed
            .parse()
            .map_err(|_| DurationError::Overflow)?;
        let secs = mins.checked_mul(60).ok_or(DurationError::Overflow)?;
        if secs == 0 {
            return Err(DurationError::Zero);
        }
        return Ok(secs);
    }

    let mut total_secs: u64 = 0;
    let mut num_buf = String::new();
    let mut saw_segment = false;

    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else if ch.is_ascii_whitespace() {
            if !num_buf.is_empty() {
                return Err(DurationError::InvalidFormat(input.to_string()));
            }
        } else {
            if num_buf.is_empty() {
                return Err(DurationError::InvalidFormat(input.to_string()));
            }
            let val: u64 = num_buf
                .parse()
                .map_err(|_| DurationError::Overflow)?;
            num_buf.clear();

            let mult = match ch.to_ascii_lowercase() {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return Err(DurationError::InvalidFormat(input.to_string())),
            };
            let segment = val.checked_mul(mult).ok_or(DurationError::Overflow)?;
            total_secs = total_secs
                .checked_add(segment)
                .ok_or(DurationError::Overflow)?;
            saw_segment = true;
        }
    }

    if !num_buf.is_empty() || !saw_segment {
        return Err(DurationError::InvalidFormat(input.to_string()));
    }
    if total_secs == 0 {
        return Err(DurationError::Zero);
    }

    Ok(total_secs)
}

/// Format seconds as `MM:SS` when under an hour, or `HH:MM:SS` when >= 1 hour.
pub fn format_clock(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins:02}:{rem_secs:02}")
    }
}

/// Format seconds concisely for logs, notifications, and statistics.
pub fn format_human(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    match (hours, mins, rem_secs) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, 0, 0) => format!("{h}h"),
        (h, m, 0) => format!("{h}h {m}m"),
        (h, m, s) => format!("{h}h {m}m {s}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_durations() {
        assert_eq!(parse_duration("25m").unwrap(), 1500);
        assert_eq!(parse_duration("90s").unwrap(), 90);
        assert_eq!(parse_duration("1h30m").unwrap(), 5400);
        assert_eq!(parse_duration("1H 20M 15S").unwrap(), 4815);
        assert_eq!(parse_duration("45").unwrap(), 2700);
    }

    #[test]
    fn reject_invalid_durations() {
        assert_eq!(parse_duration(""), Err(DurationError::Empty));
        assert_eq!(parse_duration("   "), Err(DurationError::Empty));
        assert_eq!(parse_duration("0"), Err(DurationError::Zero));
        assert_eq!(parse_duration("0m"), Err(DurationError::Zero));
        assert!(matches!(
            parse_duration("-5m"),
            Err(DurationError::InvalidFormat(_))
        ));
        assert!(matches!(
            parse_duration("25x"),
            Err(DurationError::InvalidFormat(_))
        ));
        assert!(matches!(
            parse_duration("1h30"),
            Err(DurationError::InvalidFormat(_))
        ));
    }

    #[test]
    fn format_clock_handles_minutes_and_hours() {
        assert_eq!(format_clock(0), "00:00");
        assert_eq!(format_clock(5), "00:05");
        assert_eq!(format_clock(1478), "24:38");
        assert_eq!(format_clock(3599), "59:59");
        assert_eq!(format_clock(3600), "01:00:00");
        assert_eq!(format_clock(3661), "01:01:01");
    }

    #[test]
    fn format_human_cases() {
        assert_eq!(format_human(45), "45s");
        assert_eq!(format_human(1500), "25m");
        assert_eq!(format_human(95), "1m 35s");
        assert_eq!(format_human(3600), "1h");
        assert_eq!(format_human(5400), "1h 30m");
    }
}
