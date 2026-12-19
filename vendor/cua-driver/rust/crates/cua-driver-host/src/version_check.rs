// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

// The SDK is embedded in Leveler. Follow the HostApp branch of check_update_state_with_owner.
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(serde::Serialize, Debug, Clone)]
pub struct UpdateState {
    pub current_version: String,
    pub current_channel: Option<&'static str>,
    pub selected_channel: Option<&'static str>,
    /// `None` when upstream checking is unavailable or failed without a cache —
    /// the `error` field carries the human-readable reason.
    pub latest_version: Option<String>,
    pub update_available: bool,
    /// Always `"github_releases"` today. A constant on the wire so future
    /// alternate sources (private registries, mirrors) can be slotted in
    /// without breaking existing consumers that key off this string.
    pub source: &'static str,
    /// ISO-8601 UTC timestamp of when this check ran (NOT when the cached
    /// result was originally fetched — see `cache_hit`).
    pub checked_at: String,
    /// `true` when the result came from the on-disk cache.
    pub cache_hit: bool,
    /// Shell one-liner to apply the update. `None` when already up-to-date
    /// or the check failed.
    pub install_command: Option<String>,
    /// URL of the release notes page on GitHub. `None` when already
    /// up-to-date or the check failed.
    pub release_notes_url: Option<String>,
    /// Human-readable reason an upstream check is unavailable or failed
    /// without a cache. `None` on success / cache fallback.
    pub error: Option<String>,
}

pub fn check_update_state() -> UpdateState {
    UpdateState {
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        current_channel: Some("stable"),
        selected_channel: None,
        latest_version: None,
        update_available: false,
        source: "github_releases",
        checked_at: iso8601(unix_now()),
        cache_hit: false,
        install_command: None,
        release_notes_url: None,
        error: Some("The embedded driver updates with Leveler Computer Use. Update the package that installed this component.".into()),
    }
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Render a unix timestamp as `YYYY-MM-DDTHH:MM:SSZ`. Mirrors the
/// telemetry module's formatter so the on-disk cache file stays
/// human-readable without dragging in `chrono`.
pub(crate) fn iso8601(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_unix(unix_secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_unix(unix_secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = (unix_secs % 86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil_from_days, shifted to 0000-03-01 era epoch.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m, d, hour, minute, second)
}
