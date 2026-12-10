//! Display formatting, ported from `Format` in `Core.cs` (SPEC section 0.1).

use crate::Timestamp;
use chrono::Datelike;

/// Age of an item. `created` is shown in `now`'s time zone (the local zone).
///
/// "Just now" under 45 s, "Nm ago" under 60 min, "Nh ago" under 24 h, "Yesterday" under 2 days, the
/// weekday name under 7 days, otherwise "MMM d" (same year) or "MMM d, yyyy". A `created` in the future
/// counts as "Just now".
pub fn ago(created: Timestamp, now: Timestamp) -> String {
    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;
    const DAY: i64 = 24 * HOUR;
    let ms = now.signed_duration_since(created).num_milliseconds();
    if ms < 45_000 {
        "Just now".to_string()
    } else if ms < HOUR {
        format!("{}m ago", ms / MIN)
    } else if ms < DAY {
        format!("{}h ago", ms / HOUR)
    } else if ms < 2 * DAY {
        "Yesterday".to_string()
    } else {
        let local = created.with_timezone(now.offset());
        if ms < 7 * DAY {
            local.format("%A").to_string()
        } else if local.year() == now.year() {
            local.format("%b %-d").to_string()
        } else {
            local.format("%b %-d, %Y").to_string()
        }
    }
}

/// "N B", "N KB" (no decimals) or "N.N MB", base 1024, rounding half away from zero like .NET.
pub fn size(bytes: u64) -> String {
    let b = bytes as u128;
    if b < 1024 {
        format!("{bytes} B")
    } else if b < 1024 * 1024 {
        format!("{} KB", (b + 512) / 1024)
    } else {
        let tenths = (b * 10 + 524_288) / 1_048_576;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

/// "m:ss", or "h:mm:ss" from one hour up. Fractions of a second are dropped.
pub fn duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}
