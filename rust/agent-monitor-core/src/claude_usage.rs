use chrono::{Datelike, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::{
    ClaudeStatusLineSnapshot, ProviderSnapshot, ProviderStatus, RateLimitSnapshot, RateLimitWindow,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeUsageSource {
    StatusLine,
    BackgroundCli,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeUsageWindow {
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    pub observed_at: i64,
    pub source: ClaudeUsageSource,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeUsageSnapshot {
    pub five_hour: Option<ClaudeUsageWindow>,
    pub weekly: Option<ClaudeUsageWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeCliOutputError {
    UnrecognizedFormat,
    NoQuotaValues,
}

impl ClaudeUsageSnapshot {
    pub fn merge(&mut self, incoming: Self) {
        fn merge_window(old: &mut Option<ClaudeUsageWindow>, new: Option<ClaudeUsageWindow>) {
            let replace = match (old.as_ref(), new.as_ref()) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(previous), Some(next)) => {
                    next.observed_at > previous.observed_at
                        || (next.observed_at == previous.observed_at
                            && next.source == ClaudeUsageSource::StatusLine
                            && previous.source != ClaudeUsageSource::StatusLine)
                }
            };
            if replace {
                let Some(mut next) = new else { return };
                if next.resets_at.is_none() {
                    next.resets_at = old.as_ref().and_then(|previous| previous.resets_at);
                }
                *old = Some(next);
            }
        }
        merge_window(&mut self.five_hour, incoming.five_hour);
        merge_window(&mut self.weekly, incoming.weekly);
    }

    pub fn to_provider_snapshot(&self) -> Option<ProviderSnapshot> {
        if self
            .five_hour
            .as_ref()
            .is_none_or(|window| window.used_percent.is_none())
            && self
                .weekly
                .as_ref()
                .is_none_or(|window| window.used_percent.is_none())
        {
            return None;
        }
        let to_rate_window = |window: &Option<ClaudeUsageWindow>, duration| {
            window.as_ref().and_then(|window| {
                Some(RateLimitWindow {
                    used_percent: window.used_percent?,
                    window_duration_mins: Some(duration),
                    resets_at: window.resets_at,
                })
            })
        };
        let oldest = [self.five_hour.as_ref(), self.weekly.as_ref()]
            .into_iter()
            .flatten()
            .map(|window| window.observed_at)
            .min();
        Some(ProviderSnapshot {
            provider_id: "claude".into(),
            status: ProviderStatus::Available,
            version: None,
            limits: vec![RateLimitSnapshot {
                limit_id: Some("claude".into()),
                limit_name: Some("Claude".into()),
                primary: to_rate_window(&self.five_hour, 300),
                secondary: to_rate_window(&self.weekly, 10_080),
                plan_type: None,
                rate_limit_reached_type: None,
            }],
            last_success_unix_seconds: oldest,
            error: None,
        })
    }
}

impl ClaudeStatusLineSnapshot {
    pub fn to_usage_snapshot(&self) -> ClaudeUsageSnapshot {
        ClaudeUsageSnapshot {
            five_hour: (self.five_hour_remaining_percent.is_some()
                || self.five_hour_reset_at.is_some())
            .then(|| ClaudeUsageWindow {
                used_percent: self
                    .five_hour_remaining_percent
                    .map(|remaining| 100.0 - remaining),
                resets_at: self.five_hour_reset_at,
                observed_at: self.snapshot_at,
                source: ClaudeUsageSource::StatusLine,
            }),
            weekly: (self.weekly_remaining_percent.is_some() || self.weekly_reset_at.is_some())
                .then(|| ClaudeUsageWindow {
                    used_percent: self
                        .weekly_remaining_percent
                        .map(|remaining| 100.0 - remaining),
                    resets_at: self.weekly_reset_at,
                    observed_at: self.snapshot_at,
                    source: ClaudeUsageSource::StatusLine,
                }),
        }
    }
}

/// Parses Claude Code's human-readable `/usage` output. This format is not a
/// documented stable interface; unsupported lines are simply left unavailable.
pub fn parse_claude_cli_usage(input: &str, observed_at: i64) -> ClaudeUsageSnapshot {
    parse_claude_cli_usage_diagnostic(input, observed_at).unwrap_or_default()
}

/// Parses the known human-readable `/usage` labels and reports only a safe
/// category when no quota value can be extracted. The input is never retained
/// or included in the error.
pub fn parse_claude_cli_usage_diagnostic(
    input: &str,
    observed_at: i64,
) -> Result<ClaudeUsageSnapshot, ClaudeCliOutputError> {
    let mut result = ClaudeUsageSnapshot::default();
    let mut recognized_line = false;
    for line in input.lines() {
        let line = line.trim();
        let target = if line.starts_with("Current session:") {
            Some((&mut result.five_hour, "Current session:"))
        } else if line.starts_with("Current week (all models):") {
            Some((&mut result.weekly, "Current week (all models):"))
        } else {
            None
        };
        recognized_line |= target.is_some();
        let Some((slot, prefix)) = target else {
            continue;
        };
        let rest = line.trim_start_matches(prefix).trim();
        let Some((percent, reset_text)) = rest.split_once("% used") else {
            continue;
        };
        let Ok(used_percent) = percent.trim().parse::<f64>() else {
            continue;
        };
        if !used_percent.is_finite() || !(0.0..=100.0).contains(&used_percent) {
            continue;
        }
        let resets_at = reset_segment(reset_text).and_then(|text| parse_reset(text, observed_at));
        *slot = Some(ClaudeUsageWindow {
            used_percent: Some(used_percent),
            resets_at,
            observed_at,
            source: ClaudeUsageSource::BackgroundCli,
        });
    }
    if !recognized_line {
        return Err(ClaudeCliOutputError::UnrecognizedFormat);
    }
    if result.five_hour.is_none() && result.weekly.is_none() {
        return Err(ClaudeCliOutputError::NoQuotaValues);
    }
    Ok(result)
}

/// Returns the `resets ...` segment of the text that follows `% used`.
/// Segments are separated by `·`; the CLI may put others (such as
/// `14m of 5h`) in front of it.
fn reset_segment(after_used: &str) -> Option<&str> {
    after_used
        .split('·')
        .map(str::trim)
        .find(|segment| segment.starts_with("resets "))
}

/// Reports whether a `/usage` line for `label` (for example
/// `Current session:`) carries a `resets` segment, using the same segment
/// rules as the parser. Intended for diagnostics that must never log the text.
pub fn claude_cli_usage_has_reset_text(input: &str, label: &str) -> bool {
    input.lines().any(|line| {
        line.trim()
            .strip_prefix(label)
            .and_then(|rest| rest.split_once("% used"))
            .is_some_and(|(_, after)| reset_segment(after).is_some())
    })
}

fn parse_reset(text: &str, observed_at: i64) -> Option<i64> {
    let (date_and_time, zone) = text.rsplit_once('(')?;
    let zone = zone.trim_end_matches(')').trim().parse::<Tz>().ok()?;
    let date_and_time = date_and_time.trim().strip_prefix("resets")?.trim();
    let base = Utc
        .timestamp_opt(observed_at, 0)
        .single()?
        .with_timezone(&zone);
    let mut candidate = None;
    // Older CLIs print `Jul 13, 3:29pm`; current ones print `Dec 15 at 1:30am`.
    let (month_day, time_text) = date_and_time
        .split_once(", ")
        .or_else(|| date_and_time.split_once(" at "))?;
    let (month_day, time_text) = (month_day.trim(), time_text.trim());
    for year in [base.year(), base.year().saturating_add(1)] {
        let date_text = format!("{month_day} {year}");
        let date = NaiveDate::parse_from_str(&date_text, "%b %d %Y")
            .or_else(|_| NaiveDate::parse_from_str(&date_text, "%b %e %Y"))
            .ok()?;
        let time = parse_cli_time(time_text)?;
        let naive = date.and_time(time);
        if let chrono::LocalResult::Single(value) = zone.from_local_datetime(&naive) {
            let timestamp = value.timestamp();
            if timestamp >= observed_at.saturating_sub(86_400)
                && timestamp <= observed_at.saturating_add(8 * 86_400)
            {
                candidate = Some(timestamp);
                break;
            }
        }
    }
    candidate
}

fn parse_cli_time(input: &str) -> Option<NaiveTime> {
    if let Ok(time) = NaiveTime::parse_from_str(input, "%I:%M%P") {
        return Some(time);
    }
    if let Ok(time) = NaiveTime::parse_from_str(input, "%I:%M %P") {
        return Some(time);
    }
    // Recent Claude CLI output can round resets to an hour, e.g. "5pm".
    let normalized = input.trim().to_ascii_lowercase();
    let (hour, afternoon) = if let Some(hour) = normalized.strip_suffix("am") {
        (hour.trim(), false)
    } else {
        (normalized.strip_suffix("pm")?.trim(), true)
    };
    let hour = hour.parse::<u32>().ok()?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    NaiveTime::from_hms_opt(hour % 12 + if afternoon { 12 } else { 0 }, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    #[test]
    fn merges_independent_windows_by_timestamp_without_erasing_missing_values() {
        let mut current = ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(20.0),
                resets_at: Some(200),
                observed_at: 100,
                source: ClaudeUsageSource::BackgroundCli,
            }),
            weekly: Some(ClaudeUsageWindow {
                used_percent: Some(50.0),
                resets_at: None,
                observed_at: 90,
                source: ClaudeUsageSource::StatusLine,
            }),
        };
        current.merge(ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(30.0),
                resets_at: None,
                observed_at: 99,
                source: ClaudeUsageSource::StatusLine,
            }),
            weekly: None,
        });
        assert_eq!(current.five_hour.unwrap().used_percent, Some(20.0));
        assert_eq!(current.weekly.unwrap().used_percent, Some(50.0));
    }

    #[test]
    fn accepts_newer_window_and_prefers_status_line_on_equal_timestamp() {
        let mut snapshot = ClaudeUsageSnapshot::default();
        snapshot.merge(ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(10.0),
                resets_at: None,
                observed_at: 10,
                source: ClaudeUsageSource::BackgroundCli,
            }),
            weekly: None,
        });
        snapshot.merge(ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(20.0),
                resets_at: None,
                observed_at: 10,
                source: ClaudeUsageSource::StatusLine,
            }),
            weekly: None,
        });
        assert_eq!(snapshot.five_hour.unwrap().used_percent, Some(20.0));
    }

    #[test]
    fn newer_window_without_reset_keeps_the_last_known_reset_timestamp() {
        let mut snapshot = ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(40.0),
                resets_at: Some(500),
                observed_at: 100,
                source: ClaudeUsageSource::BackgroundCli,
            }),
            weekly: Some(ClaudeUsageWindow {
                used_percent: Some(30.0),
                resets_at: Some(900),
                observed_at: 100,
                source: ClaudeUsageSource::BackgroundCli,
            }),
        };
        snapshot.merge(ClaudeUsageSnapshot {
            five_hour: Some(ClaudeUsageWindow {
                used_percent: Some(35.0),
                resets_at: None,
                observed_at: 101,
                source: ClaudeUsageSource::StatusLine,
            }),
            weekly: Some(ClaudeUsageWindow {
                used_percent: Some(25.0),
                resets_at: None,
                observed_at: 101,
                source: ClaudeUsageSource::StatusLine,
            }),
        });
        let five = snapshot.five_hour.unwrap();
        let weekly = snapshot.weekly.unwrap();
        assert_eq!(five.used_percent, Some(35.0));
        assert_eq!(five.resets_at, Some(500));
        assert_eq!(weekly.used_percent, Some(25.0));
        assert_eq!(weekly.resets_at, Some(900));
    }

    #[test]
    fn parses_only_session_and_all_model_weekly_lines_with_partial_values() {
        let input = "Current session: 8% used · resets Jul 13, 3:29pm (Europe/Warsaw)\nCurrent week (all models): 67% used\nCurrent week (Sonnet): 99% used";
        let result = parse_claude_cli_usage(input, 1_783_000_000);
        assert_eq!(result.five_hour.unwrap().used_percent, Some(8.0));
        assert_eq!(result.weekly.unwrap().used_percent, Some(67.0));
        assert!(
            parse_claude_cli_usage("unrecognized output", 100)
                .weekly
                .is_none()
        );
    }

    #[test]
    fn diagnostic_parser_distinguishes_unknown_format_from_missing_quota_values() {
        assert_eq!(
            parse_claude_cli_usage_diagnostic("A sanitized unfamiliar report", 100),
            Err(ClaudeCliOutputError::UnrecognizedFormat)
        );
        assert_eq!(
            parse_claude_cli_usage_diagnostic("Current session: unavailable", 100),
            Err(ClaudeCliOutputError::NoQuotaValues)
        );
    }

    #[test]
    fn diagnostic_parser_keeps_partial_quota_results_valid() {
        let parsed = parse_claude_cli_usage_diagnostic("Current session: 23% used", 100).unwrap();
        assert_eq!(parsed.five_hour.unwrap().used_percent, Some(23.0));
        assert!(parsed.weekly.is_none());
    }

    #[test]
    fn parses_timezone_aware_reset_and_leaves_ambiguous_or_unknown_zone_unavailable() {
        let zone: Tz = "Europe/Warsaw".parse().unwrap();
        let observed = zone
            .with_ymd_and_hms(2026, 7, 10, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let parsed = parse_claude_cli_usage(
            "Current session: 8% used · resets Jul 13, 3:29pm (Europe/Warsaw)",
            observed,
        );
        let reset = parsed.five_hour.unwrap().resets_at.unwrap();
        assert_eq!(
            Utc.timestamp_opt(reset, 0)
                .single()
                .unwrap()
                .with_timezone(&zone)
                .hour(),
            15
        );
        assert_eq!(
            Utc.timestamp_opt(reset, 0)
                .single()
                .unwrap()
                .with_timezone(&zone)
                .day(),
            13
        );

        let ambiguous = parse_claude_cli_usage(
            "Current session: 8% used · resets Oct 25, 2:30am (Europe/Warsaw)",
            zone.with_ymd_and_hms(2026, 10, 24, 10, 0, 0)
                .single()
                .unwrap()
                .timestamp(),
        );
        assert_eq!(ambiguous.five_hour.unwrap().resets_at, None);
        let unknown = parse_claude_cli_usage(
            "Current session: 8% used · resets Jul 13, 3:29pm (Unknown/Zone)",
            observed,
        );
        assert_eq!(unknown.five_hour.unwrap().resets_at, None);
    }

    #[test]
    fn parses_cli_resets_rounded_to_the_hour() {
        let zone: Tz = "Europe/Warsaw".parse().unwrap();
        let observed = zone
            .with_ymd_and_hms(2026, 11, 21, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let parsed = parse_claude_cli_usage(
            "Current session: 8% used · resets Nov 22, 5pm (Europe/Warsaw)",
            observed,
        );
        let reset = parsed.five_hour.unwrap().resets_at.unwrap();
        let local = Utc
            .timestamp_opt(reset, 0)
            .single()
            .unwrap()
            .with_timezone(&zone);
        assert_eq!(local.hour(), 17);
        assert_eq!(local.minute(), 0);
        assert_eq!(local.day(), 22);
    }

    const OBSERVED_2026_12_14: i64 = 1_797_277_500; // 2026-12-14 19:45 UTC

    fn resets(input: &str, observed: i64) -> (Option<i64>, Option<i64>) {
        let parsed = parse_claude_cli_usage(input, observed);
        (
            parsed.five_hour.and_then(|window| window.resets_at),
            parsed.weekly.and_then(|window| window.resets_at),
        )
    }

    #[test]
    fn parses_current_cli_lines_with_intermediate_segment_and_at_separator() {
        let input = "You are currently using your subscription\n\nCurrent session: 5% used · 14m of 5h · resets Dec 15 at 1:30am (Europe/Warsaw)\nCurrent week (all models): 29% used · day 4 of 7 · resets Dec 18 at 8pm (Europe/Warsaw)\n";
        let parsed = parse_claude_cli_usage(input, OBSERVED_2026_12_14);
        assert_eq!(parsed.five_hour.as_ref().unwrap().used_percent, Some(5.0));
        assert_eq!(parsed.weekly.as_ref().unwrap().used_percent, Some(29.0));
        // 2026-12-15 01:30 and 2026-12-18 20:00 in Europe/Warsaw (UTC+1).
        assert_eq!(
            resets(input, OBSERVED_2026_12_14),
            (Some(1_797_294_600), Some(1_797_620_400))
        );
    }

    #[test]
    fn old_format_without_intermediate_segment_still_parses() {
        let input = "Current session: 8% used · resets Dec 15, 1:30am (Europe/Warsaw)\nCurrent week (all models): 29% used · resets Dec 18, 8pm (Europe/Warsaw)";
        assert_eq!(
            resets(input, OBSERVED_2026_12_14),
            (Some(1_797_294_600), Some(1_797_620_400))
        );
    }

    #[test]
    fn intermediate_segment_without_resets_leaves_reset_unavailable() {
        let input = "Current session: 5% used · 14m of 5h\nCurrent week (all models): 29% used · day 4 of 7 · reset soon Dec 18 at 8pm (Europe/Warsaw)";
        let parsed = parse_claude_cli_usage(input, OBSERVED_2026_12_14);
        assert_eq!(parsed.five_hour.as_ref().unwrap().used_percent, Some(5.0));
        assert_eq!(parsed.weekly.as_ref().unwrap().used_percent, Some(29.0));
        assert_eq!(resets(input, OBSERVED_2026_12_14), (None, None));
        assert!(!claude_cli_usage_has_reset_text(input, "Current session:"));
        assert!(!claude_cli_usage_has_reset_text(
            input,
            "Current week (all models):"
        ));
    }

    #[test]
    fn diagnostic_helper_agrees_with_the_parser_on_the_current_format() {
        let input =
            "Current session: 5% used · 14m of 5h · resets Dec 15 at 1:30am (Europe/Warsaw)";
        assert!(claude_cli_usage_has_reset_text(input, "Current session:"));
        assert!(!claude_cli_usage_has_reset_text(
            input,
            "Current week (all models):"
        ));
    }

    #[test]
    fn at_format_handles_unknown_zone_dst_gap_and_year_rollover() {
        assert_eq!(
            resets(
                "Current session: 5% used · 1h of 5h · resets Dec 15 at 1:30am (Unknown/Zone)",
                OBSERVED_2026_12_14
            ),
            (None, None)
        );
        // 2026-03-29 02:30 does not exist in Europe/Warsaw (spring forward).
        assert_eq!(
            resets(
                "Current session: 5% used · 1h of 5h · resets Mar 29 at 2:30am (Europe/Warsaw)",
                1_774_699_200
            ),
            (None, None)
        );
        // Observed 2026-12-30 22:00 UTC; reset resolves into 2027.
        assert_eq!(
            resets(
                "Current session: 5% used · 1h of 5h · resets Jan 2 at 9am (Europe/Warsaw)",
                1_798_668_000
            ),
            (Some(1_798_876_800), None)
        );
    }
}
