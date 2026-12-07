//! `StreamKey` identity, refcounting, and budget-capped desired-set reconciliation.

use std::collections::{BTreeSet, HashMap, HashSet};

use uuid::Uuid;

use crate::core::ResolvedQuality;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StreamMode {
    Live,
    Playback,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamKey {
    pub device_id: Uuid,
    pub channel_id: String,
    pub quality: ResolvedQuality,
    pub mode: StreamMode,
}

impl StreamKey {
    pub fn live(device_id: Uuid, channel_id: impl Into<String>, quality: ResolvedQuality) -> Self {
        Self {
            device_id,
            channel_id: channel_id.into(),
            quality,
            mode: StreamMode::Live,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationPlan {
    /// Streams currently active that are no longer needed (stop first to free budget).
    pub to_stop: Vec<StreamKey>,
    /// Overlapping streams to keep, with their updated owner slot positions.
    pub to_keep: HashMap<StreamKey, BTreeSet<u8>>,
    /// Missing streams to open within `max_active_streams` budget.
    pub to_open: Vec<(StreamKey, BTreeSet<u8>)>,
    /// Desired streams that exceeded `max_active_streams` and were NOT opened.
    pub budget_rejected: Vec<(StreamKey, BTreeSet<u8>)>,
}

/// Computes a budget-safe diff between `desired_slots` and `active_keys`.
///
/// Order of operations:
/// 1. Stop streams not in `desired_slots` (frees budget first).
/// 2. Keep overlapping streams (updating refcount / owner slot sets).
/// 3. Open missing unique streams up to `max_active_streams`.
pub fn reconcile_desired_streams(
    desired_slots: &[(u8, StreamKey)],
    active_keys: &HashSet<StreamKey>,
    max_active_streams: usize,
) -> ReconciliationPlan {
    let mut desired_owners: HashMap<StreamKey, BTreeSet<u8>> = HashMap::new();
    let mut desired_order: Vec<StreamKey> = Vec::new();
    for (pos, key) in desired_slots {
        if !desired_owners.contains_key(key) {
            desired_order.push(key.clone());
        }
        desired_owners.entry(key.clone()).or_default().insert(*pos);
    }

    let mut to_stop = Vec::new();
    for active in active_keys {
        if !desired_owners.contains_key(active) {
            to_stop.push(active.clone());
        }
    }

    let mut to_keep: HashMap<StreamKey, BTreeSet<u8>> = HashMap::new();
    let mut missing: Vec<(StreamKey, BTreeSet<u8>)> = Vec::new();
    for key in desired_order {
        let owners = desired_owners.remove(&key).unwrap_or_default();
        if active_keys.contains(&key) {
            to_keep.insert(key, owners);
        } else {
            missing.push((key, owners));
        }
    }

    let available = max_active_streams.saturating_sub(to_keep.len());
    let mut to_open = Vec::new();
    let mut budget_rejected = Vec::new();
    for (idx, item) in missing.into_iter().enumerate() {
        if idx < available {
            to_open.push(item);
        } else {
            budget_rejected.push(item);
        }
    }

    ReconciliationPlan {
        to_stop,
        to_keep,
        to_open,
        budget_rejected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_stops_excess_first_shares_duplicates_and_enforces_budget() {
        let d1 = Uuid::new_v4();
        let d2 = Uuid::new_v4();

        let k1 = StreamKey::live(d1, "1", ResolvedQuality::Sub);
        let k2 = StreamKey::live(d1, "2", ResolvedQuality::Sub);
        let k3 = StreamKey::live(d2, "1", ResolvedQuality::Sub);
        let k4 = StreamKey::live(d2, "2", ResolvedQuality::Sub);

        let mut active = HashSet::new();
        active.insert(k1.clone());
        active.insert(k2.clone());

        // Switch to k2 (shared in slots 0 and 1), k3 (slot 2), k4 (slot 3) with budget = 2
        let desired = vec![
            (0, k2.clone()),
            (1, k2.clone()),
            (2, k3.clone()),
            (3, k4.clone()),
        ];

        let plan = reconcile_desired_streams(&desired, &active, 2);
        assert_eq!(plan.to_stop, vec![k1]);
        assert_eq!(plan.to_keep.get(&k2).map(BTreeSet::len), Some(2));
        assert_eq!(plan.to_open.len(), 1);
        assert_eq!(plan.to_open[0].0, k3);
        assert_eq!(plan.budget_rejected.len(), 1);
        assert_eq!(plan.budget_rejected[0].0, k4);
    }
}
