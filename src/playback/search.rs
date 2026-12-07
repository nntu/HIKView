//! Recording search coordinator and TTL-bounded calendar cache.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use uuid::Uuid;

use crate::providers::isapi::RecordingSegment;

pub const DEFAULT_CALENDAR_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CalendarCacheKey {
    pub device_id: Uuid,
    pub camera_id: Uuid,
    pub date: NaiveDate,
    pub tz_offset_secs: i32,
}

#[derive(Debug, Clone)]
pub struct CalendarCacheEntry {
    pub segments: Vec<RecordingSegment>,
    pub cached_at: Instant,
}

/// Caches successful recording searches per `(device, camera, day, timezone)` with finite TTL.
/// Errors are NEVER cached as "no recording".
pub struct CalendarCache {
    ttl: Duration,
    entries: HashMap<CalendarCacheKey, CalendarCacheEntry>,
}

impl Default for CalendarCache {
    fn default() -> Self {
        Self::new(DEFAULT_CALENDAR_CACHE_TTL)
    }
}

impl CalendarCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: HashMap::new(),
        }
    }

    pub fn get(&self, key: &CalendarCacheKey, now: Instant) -> Option<&[RecordingSegment]> {
        let entry = self.entries.get(key)?;
        if now.saturating_duration_since(entry.cached_at) < self.ttl {
            Some(&entry.segments)
        } else {
            None
        }
    }

    /// Stores only verified successful search results (empty or non-empty).
    pub fn insert_success(
        &mut self,
        key: CalendarCacheKey,
        segments: Vec<RecordingSegment>,
        now: Instant,
    ) {
        self.entries.insert(
            key,
            CalendarCacheEntry {
                segments,
                cached_at: now,
            },
        );
    }

    pub fn invalidate_device(&mut self, device_id: Uuid) {
        self.entries.retain(|k, _| k.device_id != device_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_cache_respects_ttl_and_device_invalidation() {
        let mut cache = CalendarCache::new(Duration::from_secs(60));
        let dev = Uuid::new_v4();
        let cam = Uuid::new_v4();
        let key = CalendarCacheKey {
            device_id: dev,
            camera_id: cam,
            date: NaiveDate::from_ymd_opt(2026, 12, 7).expect("date"),
            tz_offset_secs: 25_200,
        };

        let t0 = Instant::now();
        cache.insert_success(key.clone(), Vec::new(), t0);
        assert!(cache.get(&key, t0 + Duration::from_secs(30)).is_some());
        assert!(cache.get(&key, t0 + Duration::from_secs(61)).is_none());

        cache.insert_success(key.clone(), Vec::new(), t0);
        cache.invalidate_device(dev);
        assert!(cache.get(&key, t0).is_none());
    }
}
