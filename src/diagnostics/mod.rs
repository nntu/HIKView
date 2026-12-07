//! Lightweight runtime diagnostics (kept in RAM; never persisted to SQLite).

use crate::live::reconnect::StreamLifecycleState;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticsSnapshot {
    pub active_streams: usize,
    pub playing_streams: usize,
    pub stale_streams: usize,
    pub reconnecting_streams: usize,
    pub auth_error_streams: usize,
}

impl DiagnosticsSnapshot {
    pub fn from_states<'a>(states: impl IntoIterator<Item = &'a StreamLifecycleState>) -> Self {
        let mut snap = Self::default();
        for state in states {
            if state.counts_against_budget() {
                snap.active_streams += 1;
            }
            match state {
                StreamLifecycleState::Playing { .. } => snap.playing_streams += 1,
                StreamLifecycleState::Stale { .. } => snap.stale_streams += 1,
                StreamLifecycleState::Reconnecting { .. } => snap.reconnecting_streams += 1,
                StreamLifecycleState::AuthError(_) => snap.auth_error_streams += 1,
                StreamLifecycleState::Idle
                | StreamLifecycleState::Connecting
                | StreamLifecycleState::Offline(_)
                | StreamLifecycleState::BudgetExceeded => {}
            }
        }
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_stream_states_accurately() {
        let states = [
            StreamLifecycleState::Playing {
                last_frame_ms: 100,
                hwdec: "d3d11va".to_string(),
            },
            StreamLifecycleState::Stale { last_frame_ms: 50 },
            StreamLifecycleState::Reconnecting {
                attempt: 1,
                next_retry_at_ms: 2000,
            },
            StreamLifecycleState::AuthError("401".to_string()),
        ];

        let snap = DiagnosticsSnapshot::from_states(&states);
        assert_eq!(snap.active_streams, 3);
        assert_eq!(snap.playing_streams, 1);
        assert_eq!(snap.stale_streams, 1);
        assert_eq!(snap.reconnecting_streams, 1);
        assert_eq!(snap.auth_error_streams, 1);
    }
}
