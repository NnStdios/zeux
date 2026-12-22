//! Timestamps as the UI shows them, in local time.

use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};

fn local(ts_ms: u64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ts_ms as i64).single()
}

/// Times are written "2:05 PM", not "14:05".
static TWELVE: AtomicBool = AtomicBool::new(false);

/// Sets how times are written; `true`: that's a change.
pub fn set_twelve(on: bool) -> bool {
    TWELVE.swap(on, Ordering::Relaxed) != on
}

fn hours() -> &'static str {
    if TWELVE.load(Ordering::Relaxed) { "%-I:%M %p" } else { "%H:%M" }
}

/// "14:05", or "2:05 PM"
pub fn clock(ts_ms: u64) -> String {
    local(ts_ms).map(|t| t.format(hours()).to_string()).unwrap_or_default()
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
        0 => t.format(hours()).to_string(),
        1..=6 => t.format("%a").to_string(),
        _ => t.format("%-d %b").to_string(),
    }
}

/// "14:05" today, "8 Dec, 14:05" this year, else "8 Dec 2025".
pub fn brief(ts_ms: u64) -> String {
    let Some(t) = local(ts_ms) else { return String::new() };
    let now = Local::now();
    let how = if day(ts_ms) == now.num_days_from_ce() {
        hours().to_string()
    } else if t.year() == now.year() {
        format!("%-d %b, {}", hours())
    } else {
        "%-d %b %Y".to_string()
    };
    t.format(&how).to_string()
}

/// "Wednesday, 25 December 2026 at 14:05": a time in full (a message's, under the pointer).
pub fn full(ts_ms: u64) -> String {
    local(ts_ms).map(|t| format!("{} at {}", t.format("%A, %-d %B %Y"), t.format(hours()))).unwrap_or_default()
}

/// Minutes since midnight, now.
pub fn minute_of_day() -> u32 {
    let t = Local::now();
    t.hour() * 60 + t.minute()
}

/// "2026-12-22 14:05:09", for a log.
pub fn stamp(ts_ms: u64) -> String {
    local(ts_ms).map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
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

    #[test]
    fn in_full() {
        let now = super::now_ms();
        let year = chrono::Local::now().format("%Y").to_string();
        let full = super::full(now);
        assert!(full.ends_with(&format!(" at {}", super::clock(now))), "{full}");
        assert!(full.contains(&format!(" {year} at ")), "{full}");
    }
}
