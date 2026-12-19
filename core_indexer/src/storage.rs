//! Lean runtime helpers (OKFgraph migration Phase 3).
//!
//! The Macrame/libSQL persistence layer was removed in Phase 3. The live
//! runtime keeps only pure helpers shared by Git/cache/projection code:
//! canonical UTC timestamps, `SourceRef` for Git-backed source reads, and
//! process-local counters/observability stubs used by the existing report
//! surfaces. No database file is opened or created here.

use std::path::Path;

/// Open-end sentinel used by historical source refs/annotation exports.
pub const TS_OPEN: &str = "9999-12-31T23:59:59.999999Z";

/// The pre-0.22 spelling of the open end.
pub const TS_OPEN_LEGACY: &str = "9999-12-31T00:00:00.000000Z";

/// Current UTC time as a canonical timestamp with microsecond precision.
pub fn now_iso8601() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let micros = now.subsec_micros();
    let days_since_epoch = secs / 86400;
    let secs_of_day = secs % 86400;
    let hours = secs_of_day / 3600;
    let minutes = (secs_of_day % 3600) / 60;
    let seconds = secs_of_day % 60;
    let (y, m, d) = civil_from_days(days_since_epoch as i64);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        y, m, d, hours, minutes, seconds, micros
    )
}

/// Epoch microseconds of an RFC3339 stamp (`Z` or `±HH:MM`, optional
/// fractional seconds). `None` when the shape is not a timestamp at all.
pub(crate) fn parse_rfc3339_epoch_micros(stamp: &str) -> Option<i128> {
    let (date, time) = stamp.split_once('T')?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() {
        return None;
    }
    let (clock, offset_minutes) = if let Some(bare) = time.strip_suffix(['Z', 'z']) {
        (bare, 0i64)
    } else {
        let at = time.rfind(['+', '-'])?;
        let (bare, zone) = time.split_at(at);
        let (sign, digits) = zone.split_at(1);
        let mut zone_parts = digits.split(':');
        let hours: i64 = zone_parts.next()?.parse().ok()?;
        let minutes: i64 = zone_parts.next()?.parse().ok()?;
        if zone_parts.next().is_some() {
            return None;
        }
        let magnitude = hours * 60 + minutes;
        (bare, if sign == "-" { -magnitude } else { magnitude })
    };
    let mut clock_parts = clock.split(':');
    let hours: i128 = clock_parts.next()?.parse().ok()?;
    let minutes: i128 = clock_parts.next()?.parse().ok()?;
    let seconds = clock_parts.next()?;
    if clock_parts.next().is_some() {
        return None;
    }
    let (whole, micros) = match seconds.split_once('.') {
        Some((whole, frac)) => {
            let mut padded = frac.to_string();
            padded.truncate(6);
            while padded.len() < 6 {
                padded.push('0');
            }
            (whole.parse::<i128>().ok()?, padded.parse::<i128>().ok()?)
        }
        None => (seconds.parse::<i128>().ok()?, 0),
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hours > 23 || minutes > 59 || whole > 60 {
        return None;
    }
    let days = days_since_epoch(year, month, day)?;
    Some(
        (days as i128 * 86_400 + hours * 3_600 + minutes * 60 + whole) * 1_000_000 + micros
            - offset_minutes as i128 * 60 * 1_000_000,
    )
}

fn days_since_epoch(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let adjusted_year = if month <= 2 { year - 1 } else { year };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// Render epoch microseconds as Zulu microsecond RFC3339.
pub(crate) fn format_epoch_micros_zulu(micros: i128) -> String {
    let secs = micros.div_euclid(1_000_000);
    let subsec = micros.rem_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{subsec:06}Z",
        rest / 3_600,
        (rest % 3_600) / 60,
        rest % 60
    )
}

/// Normalize any parseable stamp to the Zulu microsecond shape.
pub fn zulu_valid_from(ts: &str) -> Option<String> {
    parse_rfc3339_epoch_micros(ts).map(format_epoch_micros_zulu)
}

/// Convert days since 1970-01-01 to (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Where one entity's bytes live at one timestamp.
#[derive(Clone, Debug)]
pub struct SourceRef {
    pub id: String,
    pub file_path: String,
    pub digest: Option<String>,
    pub span_start: usize,
    pub span_end: usize,
    pub has_span: bool,
    pub full_file: bool,
    pub start_line: u64,
    pub end_line: u64,
    pub handler_id: Option<String>,
}

/// Where an observation write's rows came from.
#[derive(Clone, Copy, Debug)]
pub struct ObservationSource<'a> {
    pub source: &'a str,
    pub tool: Option<&'a str>,
    pub plan_id: Option<&'a str>,
    pub attempt_id: Option<&'a str>,
    pub lineage: Option<&'a str>,
}

impl<'a> ObservationSource<'a> {
    pub const BARE: &'static str = "update";

    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            tool: None,
            plan_id: None,
            attempt_id: None,
            lineage: None,
        }
    }

    pub fn on_lineage(mut self, lineage: &'a str) -> Self {
        self.lineage = Some(lineage);
        self
    }
}

/// One file's blob outcome (kept for report type compatibility).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobOutcome {
    Stored { digest: String, bytes: u64 },
    SkippedOversize { bytes: u64 },
    SkippedExcluded,
    Disabled,
}

/// Cumulative blob activity; always zero without a blob store.
#[derive(Clone, Debug, Default)]
pub struct BlobStats {
    pub stored: u64,
    pub skipped_oversize: u64,
    pub skipped_excluded: u64,
    pub bytes: u64,
}

pub fn reset_blob_stats() {}

pub fn blob_stats_snapshot() -> BlobStats {
    BlobStats::default()
}

static EDGE_PERSIST_ERROR: std::sync::LazyLock<std::sync::Mutex<Option<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

pub fn reset_edge_persist_error() {
    if let Ok(mut slot) = EDGE_PERSIST_ERROR.lock() {
        *slot = None;
    }
}

pub fn record_edge_persist_error(message: impl Into<String>) {
    if let Ok(mut slot) = EDGE_PERSIST_ERROR.lock() {
        *slot = Some(message.into());
    }
}

pub fn edge_persist_error_snapshot() -> Option<String> {
    EDGE_PERSIST_ERROR.lock().ok().and_then(|slot| slot.clone())
}

/// Compatibility no-ops: no process-wide store registry exists any more.
pub fn forget_store(_path: impl AsRef<Path>) {}

pub fn holds_store(_path: impl AsRef<Path>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_normalize_stamps() {
        assert_eq!(
            zulu_valid_from("2024-01-02T03:04:05+02:00").as_deref(),
            Some("2024-01-02T01:04:05.000000Z")
        );
        assert!(parse_rfc3339_epoch_micros("not-a-time").is_none());
        assert!(now_iso8601().ends_with('Z'));
    }
}
