//! Stream lifecycle state machine, backoff schedule, and monotonic stale-frame detection.

use std::time::Duration;

pub const BACKOFF_SECONDS: [u64; 6] = [1, 2, 4, 8, 15, 30];
pub const DEFAULT_STALE_THRESHOLD_MS: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamLifecycleState {
    Idle,
    Connecting,
    Playing { last_frame_ms: u64, hwdec: String },
    Stale { last_frame_ms: u64 },
    Reconnecting { attempt: u32, next_retry_at_ms: u64 },
    AuthError(String),
    Offline(String),
    BudgetExceeded,
}

impl StreamLifecycleState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connecting => "Connecting",
            Self::Playing { .. } => "Playing",
            Self::Stale { .. } => "Stale",
            Self::Reconnecting { .. } => "Reconnecting",
            Self::AuthError(_) => "AuthError",
            Self::Offline(_) => "Offline",
            Self::BudgetExceeded => "BudgetExceeded",
        }
    }

    pub fn counts_against_budget(&self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Playing { .. }
                | Self::Stale { .. }
                | Self::Reconnecting { .. }
        )
    }
}

/// Computes reconnect delay for `attempt` (0-indexed) with optional deterministic jitter fraction `0.0..=0.25`.
pub fn backoff_delay_ms(attempt: u32, jitter_fraction: f32) -> u64 {
    let idx = (attempt as usize).min(BACKOFF_SECONDS.len() - 1);
    let base_ms = BACKOFF_SECONDS[idx] * 1000;
    let clamped = jitter_fraction.clamp(0.0, 0.25);
    base_ms + ((base_ms as f32) * clamped) as u64
}

/// Tracks generation IDs, retry attempts, and monotonic frame timestamps for one stream.
#[derive(Debug, Clone)]
pub struct StreamHealthTracker {
    pub generation: u64,
    pub state: StreamLifecycleState,
    pub attempt: u32,
    pub stale_threshold_ms: u64,
}

impl Default for StreamHealthTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamHealthTracker {
    pub fn new() -> Self {
        Self {
            generation: 1,
            state: StreamLifecycleState::Idle,
            attempt: 0,
            stale_threshold_ms: DEFAULT_STALE_THRESHOLD_MS,
        }
    }

    pub fn begin_connect(&mut self) -> u64 {
        self.generation += 1;
        self.state = StreamLifecycleState::Connecting;
        self.generation
    }

    pub fn stop(&mut self) -> u64 {
        self.generation += 1;
        self.attempt = 0;
        self.state = StreamLifecycleState::Idle;
        self.generation
    }

    /// Records a presented frame if `generation` matches the active session.
    pub fn on_frame_presented(&mut self, generation: u64, now_ms: u64, hwdec: &str) -> bool {
        if generation != self.generation {
            return false;
        }
        self.attempt = 0;
        self.state = StreamLifecycleState::Playing {
            last_frame_ms: now_ms,
            hwdec: hwdec.to_string(),
        };
        true
    }

    /// Evaluates monotonic elapsed time to mark `Playing` streams as `Stale` if no frames arrived.
    pub fn check_stale(&mut self, now_ms: u64) {
        if let StreamLifecycleState::Playing { last_frame_ms, .. } = self.state
            && now_ms.saturating_sub(last_frame_ms) >= self.stale_threshold_ms
        {
            self.state = StreamLifecycleState::Stale { last_frame_ms };
        }
    }

    /// Handles stream error; `is_auth_error == true` halts infinite retries.
    pub fn on_error(
        &mut self,
        generation: u64,
        is_auth_error: bool,
        reason: String,
        now_ms: u64,
        jitter_fraction: f32,
    ) -> Option<Duration> {
        if generation != self.generation {
            return None;
        }
        if is_auth_error {
            self.state = StreamLifecycleState::AuthError(reason);
            return None;
        }
        let delay_ms = backoff_delay_ms(self.attempt, jitter_fraction);
        let next_retry_at_ms = now_ms.saturating_add(delay_ms);
        self.state = StreamLifecycleState::Reconnecting {
            attempt: self.attempt,
            next_retry_at_ms,
        };
        self.attempt = self.attempt.saturating_add(1);
        Some(Duration::from_millis(delay_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_1_2_4_8_15_30_schedule_and_resets_on_frame() {
        assert_eq!(backoff_delay_ms(0, 0.0), 1_000);
        assert_eq!(backoff_delay_ms(1, 0.0), 2_000);
        assert_eq!(backoff_delay_ms(2, 0.0), 4_000);
        assert_eq!(backoff_delay_ms(3, 0.0), 8_000);
        assert_eq!(backoff_delay_ms(4, 0.0), 15_000);
        assert_eq!(backoff_delay_ms(5, 0.0), 30_000);
        assert_eq!(backoff_delay_ms(9, 0.0), 30_000);

        let mut tracker = StreamHealthTracker::new();
        let gen1 = tracker.begin_connect();
        assert!(
            tracker
                .on_error(gen1, false, "timeout".into(), 1000, 0.0)
                .is_some()
        );
        assert_eq!(tracker.attempt, 1);

        // Stale generation error must be ignored
        assert!(
            tracker
                .on_error(gen1 - 1, false, "old".into(), 1500, 0.0)
                .is_none()
        );

        // Presenting a frame resets attempt counter
        assert!(tracker.on_frame_presented(gen1, 2500, "d3d11va"));
        assert_eq!(tracker.attempt, 0);

        // Auth error stops retries
        assert!(
            tracker
                .on_error(gen1, true, "401".into(), 3000, 0.0)
                .is_none()
        );
        assert!(matches!(tracker.state, StreamLifecycleState::AuthError(_)));
    }

    #[test]
    fn monotonic_stale_detection_marks_frozen_stream() {
        let mut tracker = StreamHealthTracker::new();
        let g = tracker.begin_connect();
        tracker.on_frame_presented(g, 5_000, "auto");
        tracker.check_stale(14_999);
        assert!(matches!(
            tracker.state,
            StreamLifecycleState::Playing { .. }
        ));

        tracker.check_stale(15_000);
        assert_eq!(
            tracker.state,
            StreamLifecycleState::Stale {
                last_frame_ms: 5_000
            }
        );
    }
}
