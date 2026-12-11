//! Timestamps as the UI shows them, in local time.

use chrono::{DateTime, Datelike, Local, TimeZone};

fn local(ts_ms: u64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ts_ms as i64).single()
}

/// "14:05"
pub fn clock(ts_ms: u64) -> String {
    local(ts_ms).map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

/// The day a message was sent, for grouping.
pub fn day(ts_ms: u64) -> i32 {
    local(ts_ms).map(|t| t.num_days_from_ce()).unwrap_or(0)
}

/// "Today", "Yesterday", "Monday, 8 December" (this year) or "8 December 2025".
pub fn day_label(ts_ms: u64) -> String {
    let Some(t) = local(ts_ms) else { return String::new() };
    let today = Local::now();
    let d = today.num_days_from_ce() - t.num_days_from_ce();
    match d {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if t.year() == today.year() => t.format("%A, %-d %B").to_string(),
        _ => t.format("%-d %B %Y").to_string(),
    }
}

/// "14:05" today, else "Mon" this week, else "8 Dec".
pub fn short(ts_ms: u64) -> String {
    let Some(t) = local(ts_ms) else { return String::new() };
    let d = Local::now().num_days_from_ce() - t.num_days_from_ce();
    match d {
        0 => t.format("%H:%M").to_string(),
        1..=6 => t.format("%a").to_string(),
        _ => t.format("%-d %b").to_string(),
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn labels() {
        let now = super::now_ms();
        assert_eq!(super::day_label(now), "Today");
        assert_eq!(super::clock(now).len(), 5);
    }
}

/// "Good morning" / "Good afternoon" / "Good evening", by the local hour.
pub fn greeting() -> &'static str {
    use chrono::Timelike;
    match Local::now().hour() {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}
