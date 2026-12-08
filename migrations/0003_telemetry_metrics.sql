CREATE TABLE IF NOT EXISTS system_traffic_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    sampled_at TEXT NOT NULL,
    interval_secs INTEGER NOT NULL CHECK(interval_secs > 0),
    active_streams INTEGER NOT NULL CHECK(active_streams >= 0),
    total_bitrate_kbps INTEGER NOT NULL CHECK(total_bitrate_kbps >= 0),
    total_mbps REAL NOT NULL,
    est_mb_per_s REAL NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sys_traffic_sampled_at
    ON system_traffic_samples(sampled_at);

CREATE TABLE IF NOT EXISTS camera_telemetry_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    sampled_at TEXT NOT NULL,
    interval_secs INTEGER NOT NULL CHECK(interval_secs > 0),
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    camera_id TEXT REFERENCES cameras(id) ON DELETE SET NULL,
    channel_id TEXT NOT NULL,
    quality TEXT NOT NULL,
    codec TEXT NOT NULL,
    resolution TEXT NOT NULL,
    hwdec TEXT NOT NULL,
    bitrate_kbps INTEGER NOT NULL CHECK(bitrate_kbps >= 0),
    fps REAL NOT NULL,
    state TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_sampled_at
    ON camera_telemetry_samples(sampled_at);

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_dev_ch_time
    ON camera_telemetry_samples(device_id, channel_id, sampled_at);

CREATE TABLE IF NOT EXISTS system_traffic_daily (
    day TEXT PRIMARY KEY,
    sample_count INTEGER NOT NULL CHECK(sample_count >= 0),
    sum_bitrate_kbps INTEGER NOT NULL CHECK(sum_bitrate_kbps >= 0),
    max_bitrate_kbps INTEGER NOT NULL CHECK(max_bitrate_kbps >= 0),
    sum_mbps REAL NOT NULL,
    max_mbps REAL NOT NULL,
    total_est_mb REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS camera_telemetry_daily (
    day TEXT NOT NULL,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    channel_id TEXT NOT NULL,
    quality TEXT NOT NULL,
    camera_id TEXT REFERENCES cameras(id) ON DELETE SET NULL,
    sample_count INTEGER NOT NULL CHECK(sample_count >= 0),
    sum_bitrate_kbps INTEGER NOT NULL CHECK(sum_bitrate_kbps >= 0),
    max_bitrate_kbps INTEGER NOT NULL CHECK(max_bitrate_kbps >= 0),
    min_bitrate_kbps INTEGER NOT NULL CHECK(min_bitrate_kbps >= 0),
    sum_fps REAL NOT NULL,
    playing_count INTEGER NOT NULL CHECK(playing_count >= 0),
    non_playing_count INTEGER NOT NULL CHECK(non_playing_count >= 0),
    total_est_mb REAL NOT NULL,
    PRIMARY KEY (day, device_id, channel_id, quality)
);
