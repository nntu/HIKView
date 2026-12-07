//! DST-aware 24h local-day timeline mapping and recording gap resolution.

use chrono::{DateTime, LocalResult, NaiveDate, TimeZone, Utc};

use crate::providers::isapi::RecordingSegment;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDayWindow {
    pub date: NaiveDate,
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    /// Actual duration in seconds (82800 on 23h spring-forward, 90000 on 25h fall-back, 86400 normally).
    pub duration_secs: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineSpan {
    pub start_sec: i64,
    pub end_sec: i64,
    pub start_frac: f32,
    pub end_frac: f32,
    pub segment: RecordingSegment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeekResolution {
    NoRecording,
    InSegment {
        target_utc: DateTime<Utc>,
        segment: RecordingSegment,
    },
    Gap {
        target_utc: DateTime<Utc>,
        next_segment: Option<RecordingSegment>,
    },
}

impl LocalDayWindow {
    /// Builds a UTC window for a local calendar day using `tz`, handling 23h/25h DST transitions.
    pub fn from_date_and_tz<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<Self> {
        let next_date = date.succ_opt()?;
        let start_local = resolve_midnight(date, tz)?;
        let end_local = resolve_midnight(next_date, tz)?;
        let start_utc = start_local.with_timezone(&Utc);
        let end_utc = end_local.with_timezone(&Utc);
        let duration_secs = (end_utc - start_utc).num_seconds().max(1);

        Some(Self {
            date,
            start_utc,
            end_utc,
            duration_secs,
        })
    }

    pub fn clip_segments(&self, segments: &[RecordingSegment]) -> Vec<TimelineSpan> {
        let mut spans = Vec::new();
        let total = self.duration_secs as f32;

        for seg in segments {
            let clamped_start = seg.start_utc.max(self.start_utc);
            let clamped_end = seg.end_utc.min(self.end_utc);
            if clamped_end <= clamped_start {
                continue;
            }
            let start_sec = (clamped_start - self.start_utc).num_seconds();
            let end_sec = (clamped_end - self.start_utc).num_seconds();
            spans.push(TimelineSpan {
                start_sec,
                end_sec,
                start_frac: (start_sec as f32 / total).clamp(0.0, 1.0),
                end_frac: (end_sec as f32 / total).clamp(0.0, 1.0),
                segment: seg.clone(),
            });
        }
        spans
    }

    pub fn utc_at_fraction(&self, frac: f32) -> DateTime<Utc> {
        let clamped = frac.clamp(0.0, 1.0);
        let offset = ((self.duration_secs as f32) * clamped).round() as i64;
        self.start_utc + chrono::Duration::seconds(offset.clamp(0, self.duration_secs))
    }

    pub fn resolve_seek(
        &self,
        target_utc: DateTime<Utc>,
        segments: &[RecordingSegment],
    ) -> SeekResolution {
        if segments.is_empty() {
            return SeekResolution::NoRecording;
        }
        for seg in segments {
            if target_utc >= seg.start_utc && target_utc < seg.end_utc {
                return SeekResolution::InSegment {
                    target_utc,
                    segment: seg.clone(),
                };
            }
        }
        let next_segment = segments.iter().find(|s| s.start_utc > target_utc).cloned();
        SeekResolution::Gap {
            target_utc,
            next_segment,
        }
    }
}

fn resolve_midnight<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<DateTime<Tz>> {
    let naive = date.and_hms_opt(0, 0, 0)?;
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt),
        LocalResult::Ambiguous(earliest, _) => Some(earliest),
        LocalResult::None => {
            // If 00:00:00 is skipped by DST spring-forward, advance 1 hour.
            let shifted = naive + chrono::Duration::hours(1);
            match tz.from_local_datetime(&shifted) {
                LocalResult::Single(dt) | LocalResult::Ambiguous(dt, _) => Some(dt),
                LocalResult::None => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn handles_standard_day_clipping_and_gap_resolution() {
        let tz = FixedOffset::east_opt(7 * 3600).expect("utc+7");
        let date = NaiveDate::from_ymd_opt(2026, 12, 7).expect("date");
        let window = LocalDayWindow::from_date_and_tz(date, &tz).expect("window");
        assert_eq!(window.duration_secs, 86_400);

        let seg = RecordingSegment {
            track_id: "101".to_string(),
            start_utc: window.start_utc + chrono::Duration::hours(2),
            end_utc: window.start_utc + chrono::Duration::hours(3),
            playback_uri: None,
        };

        let spans = window.clip_segments(std::slice::from_ref(&seg));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start_sec, 7200);
        assert_eq!(spans[0].end_sec, 10800);

        let in_seg = window.resolve_seek(
            window.start_utc + chrono::Duration::minutes(150),
            std::slice::from_ref(&seg),
        );
        assert!(matches!(in_seg, SeekResolution::InSegment { .. }));

        let gap = window.resolve_seek(window.start_utc + chrono::Duration::hours(1), &[seg]);
        assert!(matches!(
            gap,
            SeekResolution::Gap {
                next_segment: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn dst_duration_never_hardcodes_86400_seconds() {
        // Verify UTC-fixed vs arbitrary non-86400 window arithmetic via utc_at_fraction
        let tz = FixedOffset::east_opt(0).expect("utc");
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).expect("date");
        let mut window = LocalDayWindow::from_date_and_tz(date, &tz).expect("window");
        // Simulate 23h spring-forward day (82800s) and 25h fall-back day (90000s)
        window.duration_secs = 82_800;
        window.end_utc = window.start_utc + chrono::Duration::seconds(82_800);
        assert_eq!(
            window.utc_at_fraction(1.0),
            window.start_utc + chrono::Duration::seconds(82_800)
        );

        window.duration_secs = 90_000;
        window.end_utc = window.start_utc + chrono::Duration::seconds(90_000);
        assert_eq!(
            window.utc_at_fraction(0.5),
            window.start_utc + chrono::Duration::seconds(45_000)
        );
    }
}
