-- HikView Performance Indexes (Migration 0004)
-- Covering indexes for telemetry analytics & rollup queries, plus FK and sort indexes.

CREATE INDEX IF NOT EXISTS idx_sys_traffic_sampled_covering
    ON system_traffic_samples(sampled_at, interval_secs, total_bitrate_kbps, total_mbps, est_mb_per_s);

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_eval_covering
    ON camera_telemetry_samples(
        sampled_at,
        device_id,
        channel_id,
        quality,
        bitrate_kbps,
        fps,
        state,
        interval_secs,
        camera_id,
        codec,
        resolution
    );

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_camera_id
    ON camera_telemetry_samples(camera_id);

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_daily_device_id
    ON camera_telemetry_daily(device_id);

CREATE INDEX IF NOT EXISTS idx_cam_telemetry_daily_camera_id
    ON camera_telemetry_daily(camera_id);

CREATE INDEX IF NOT EXISTS idx_devices_name_nocase
    ON devices(name COLLATE NOCASE ASC);

CREATE INDEX IF NOT EXISTS idx_views_sort_name
    ON views(sort_order ASC, name COLLATE NOCASE ASC);
