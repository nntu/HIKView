//! G0 Technical POC: `eframe`/`egui` (`glow`) + `libmpv` OpenGL Render API.
//!
//! Features:
//! - Multi-profile configuration via `config_poc.ini` (with runtime credential override; no secrets in logs)
//! - Configurable stream count (`1 / 4 / 9 / 16 / 25`), `Sub` / `Main` profile, and optional `duration_secs` auto-stop
//! - Accurate first-video-frame timing (`width > 0 && height > 0`), `hwdec-current`, codec, resolution, FPS, drops & bitrate
//! - System telemetry (process CPU %, system CPU %, RAM Working Set / Peak / Commit MB)
//! - File + console + in-app diagnostic logging + end-of-run summary (`media_poc.log`)
//! - Clean GL render-context + mpv teardown on stop/exit

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui;
use eframe::glow::{self, HasContext};
use hikview::core::{percent_encode_userinfo, redact_url_userinfo};
use hikview::media::mpv::{MpvCore, MpvEndFileEvent, MpvLibrary, MpvRenderContext};
use hikview::media::renderer::GlVideoTile;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriter;

const MAX_UI_LOGS: usize = 250;

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

struct DualWriter {
    file: Option<Mutex<std::fs::File>>,
}

impl<'a> MakeWriter<'a> for DualWriter {
    type Writer = DualWriterGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        DualWriterGuard {
            file: self.file.as_ref(),
        }
    }
}

struct DualWriterGuard<'a> {
    file: Option<&'a Mutex<std::fs::File>>,
}

impl Write for DualWriterGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

fn resolve_near_exe_or_cwd(filename: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join(filename);
        if p.exists() {
            return p;
        }
    }
    let cwd = PathBuf::from(filename);
    if cwd.exists() {
        return cwd;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join(filename);
    }
    cwd
}

fn resolve_log_path(log_file: &str) -> PathBuf {
    let p = Path::new(log_file);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join(p);
    }
    p.to_path_buf()
}

fn init_poc_logging(cfg: &PocConfig) -> PathBuf {
    let log_path = resolve_log_path(&cfg.log_file);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()
        .map(Mutex::new);

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cfg.log_level.as_str()));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(DualWriter { file })
        .try_init();

    log_path
}

// ---------------------------------------------------------------------------
// config_poc.ini parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PocProfile {
    name: String,
    host: String,
    rtsp_port: String,
    username: String,
    password: String,
    channel_start: u32,
    stream_count: usize,
    use_sub_stream: bool,
    rtsp_tcp: bool,
    auto_start: bool,
    duration_secs: u64,
}

impl Default for PocProfile {
    fn default() -> Self {
        Self {
            name: "default".to_string(),
            host: "192.168.1.64".to_string(),
            rtsp_port: "554".to_string(),
            username: "admin".to_string(),
            password: String::new(),
            channel_start: 1,
            stream_count: 1,
            use_sub_stream: true,
            rtsp_tcp: true,
            auto_start: false,
            duration_secs: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct PocConfig {
    ini_path: PathBuf,
    loaded_from_disk: bool,
    log_file: String,
    log_level: String,
    stats_interval_secs: u64,
    profiles: Vec<PocProfile>,
}

impl Default for PocConfig {
    fn default() -> Self {
        Self {
            ini_path: resolve_near_exe_or_cwd("config_poc.ini"),
            loaded_from_disk: false,
            log_file: "media_poc.log".to_string(),
            log_level: "hikview=debug,media_poc=debug,info".to_string(),
            stats_interval_secs: 5,
            profiles: vec![PocProfile::default()],
        }
    }
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default,
    }
}

fn load_poc_config() -> PocConfig {
    let mut cfg = PocConfig::default();
    let path = resolve_near_exe_or_cwd("config_poc.ini");
    cfg.ini_path = path.clone();

    let Ok(content) = fs::read_to_string(&path) else {
        return cfg;
    };
    cfg.loaded_from_disk = true;

    let mut profiles: Vec<PocProfile> = Vec::new();
    let mut current_section = String::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].trim().to_string();
            if current_section == "default"
                || current_section
                    .strip_prefix("profile.")
                    .is_some_and(|n| !n.is_empty())
            {
                let name = current_section
                    .strip_prefix("profile.")
                    .unwrap_or(&current_section)
                    .to_string();
                if !profiles.iter().any(|p| p.name == name) {
                    let mut prof = profiles
                        .iter()
                        .find(|p| p.name == "default")
                        .cloned()
                        .unwrap_or_default();
                    prof.name = name;
                    profiles.push(prof);
                }
            }
            continue;
        }

        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();

        if current_section == "logging" {
            match key {
                "file" if !val.is_empty() => cfg.log_file = val.to_string(),
                "level" if !val.is_empty() => cfg.log_level = val.to_string(),
                "stats_interval_secs" => {
                    if let Ok(secs) = val.parse::<u64>() {
                        cfg.stats_interval_secs = secs.max(1);
                    }
                }
                _ => {}
            }
            continue;
        }

        let target_name = current_section
            .strip_prefix("profile.")
            .unwrap_or(&current_section);
        if let Some(prof) = profiles.iter_mut().find(|p| p.name == target_name) {
            match key {
                "host" => prof.host = val.to_string(),
                "rtsp_port" => prof.rtsp_port = val.to_string(),
                "username" => prof.username = val.to_string(),
                "password" => prof.password = val.to_string(),
                "start_channel" => {
                    if let Ok(ch) = val.parse::<u32>() {
                        prof.channel_start = ch.clamp(1, 128);
                    }
                }
                "stream_count" => {
                    if let Ok(n) = val.parse::<usize>() {
                        prof.stream_count = n.clamp(1, 64);
                    }
                }
                "profile" => {
                    prof.use_sub_stream = !val.eq_ignore_ascii_case("main");
                }
                "rtsp_tcp" => prof.rtsp_tcp = parse_bool(val, prof.rtsp_tcp),
                "auto_start" => prof.auto_start = parse_bool(val, prof.auto_start),
                "duration_secs" => {
                    if let Ok(d) = val.parse::<u64>() {
                        prof.duration_secs = d;
                    }
                }
                _ => {}
            }
        }
    }

    if !profiles.is_empty() {
        cfg.profiles = profiles;
    }
    cfg
}

// ---------------------------------------------------------------------------
// System & Process Telemetry (Windows native via kernel32, zero extra crates)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct TelemetrySample {
    proc_cpu_pct: f64,
    sys_cpu_pct: f64,
    ram_ws_mb: f64,
    ram_peak_mb: f64,
    ram_commit_mb: f64,
}

#[cfg(windows)]
mod win_sys {
    use core::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    impl FileTime {
        pub fn as_u64(self) -> u64 {
            ((self.high as u64) << 32) | (self.low as u64)
        }
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn GetSystemTimes(
            idle: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
}

struct SystemMonitor {
    last_sample_at: Instant,
    #[cfg(windows)]
    prev_sys_idle: u64,
    #[cfg(windows)]
    prev_sys_kernel: u64,
    #[cfg(windows)]
    prev_sys_user: u64,
    #[cfg(windows)]
    prev_proc_kernel: u64,
    #[cfg(windows)]
    prev_proc_user: u64,
    last_sample: TelemetrySample,
    logical_cores: usize,
}

impl SystemMonitor {
    fn new() -> Self {
        let logical_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let mut mon = Self {
            last_sample_at: Instant::now(),
            #[cfg(windows)]
            prev_sys_idle: 0,
            #[cfg(windows)]
            prev_sys_kernel: 0,
            #[cfg(windows)]
            prev_sys_user: 0,
            #[cfg(windows)]
            prev_proc_kernel: 0,
            #[cfg(windows)]
            prev_proc_user: 0,
            last_sample: TelemetrySample::default(),
            logical_cores,
        };
        let _ = mon.sample();
        mon
    }

    fn sample(&mut self) -> TelemetrySample {
        #[cfg(windows)]
        {
            use win_sys::*;
            let _ = self.logical_cores;
            let mut sample = TelemetrySample::default();

            // SAFETY: Standard Win32 calls with stack-allocated structs and valid buffer size.
            unsafe {
                let proc_handle = GetCurrentProcess();
                let mut mem = ProcessMemoryCounters {
                    cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
                    ..Default::default()
                };
                if K32GetProcessMemoryInfo(proc_handle, &mut mem, mem.cb) != 0 {
                    const MIB: f64 = 1024.0 * 1024.0;
                    sample.ram_ws_mb = mem.working_set_size as f64 / MIB;
                    sample.ram_peak_mb = mem.peak_working_set_size as f64 / MIB;
                    sample.ram_commit_mb = mem.pagefile_usage as f64 / MIB;
                }

                let (mut sys_idle, mut sys_kernel, mut sys_user) = (
                    FileTime::default(),
                    FileTime::default(),
                    FileTime::default(),
                );
                let (mut proc_create, mut proc_exit, mut proc_kernel, mut proc_user) = (
                    FileTime::default(),
                    FileTime::default(),
                    FileTime::default(),
                    FileTime::default(),
                );
                let sys_ok = GetSystemTimes(&mut sys_idle, &mut sys_kernel, &mut sys_user) != 0;
                let proc_ok = GetProcessTimes(
                    proc_handle,
                    &mut proc_create,
                    &mut proc_exit,
                    &mut proc_kernel,
                    &mut proc_user,
                ) != 0;

                if sys_ok && proc_ok {
                    let s_idle = sys_idle.as_u64();
                    let s_kern = sys_kernel.as_u64();
                    let s_user = sys_user.as_u64();
                    let p_kern = proc_kernel.as_u64();
                    let p_user = proc_user.as_u64();

                    if self.prev_sys_kernel > 0 {
                        let d_idle = s_idle.saturating_sub(self.prev_sys_idle);
                        let d_kern = s_kern.saturating_sub(self.prev_sys_kernel);
                        let d_user = s_user.saturating_sub(self.prev_sys_user);
                        let d_total = d_kern.saturating_add(d_user);

                        if d_total > 0 {
                            let sys_busy = d_total.saturating_sub(d_idle);
                            sample.sys_cpu_pct =
                                ((sys_busy as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0);

                            let dp_kern = p_kern.saturating_sub(self.prev_proc_kernel);
                            let dp_user = p_user.saturating_sub(self.prev_proc_user);
                            let dp_total = dp_kern.saturating_add(dp_user);
                            sample.proc_cpu_pct =
                                ((dp_total as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0);
                        }
                    }

                    self.prev_sys_idle = s_idle;
                    self.prev_sys_kernel = s_kern;
                    self.prev_sys_user = s_user;
                    self.prev_proc_kernel = p_kern;
                    self.prev_proc_user = p_user;
                }
            }

            self.last_sample_at = Instant::now();
            self.last_sample = sample.clone();
            sample
        }

        #[cfg(not(windows))]
        {
            self.last_sample_at = Instant::now();
            self.last_sample.clone()
        }
    }

    fn last(&self) -> &TelemetrySample {
        &self.last_sample
    }
}

// ---------------------------------------------------------------------------
// Stream Slots & Application State
// ---------------------------------------------------------------------------

struct StreamSlot {
    // Field order matters: `render_ctx` MUST drop before `core`, and both before `tile`
    // if `tile` is dropped on the GL thread.
    render_ctx: MpvRenderContext,
    core: MpvCore,
    tile: GlVideoTile,
    label: String,
    safe_url: String,
    started_at: Instant,
    first_frame_logged: bool,
    connect_ms: Option<u64>,
    hwdec_current: String,
    video_codec: String,
    video_res: String,
    fps_estimate: f64,
    frames_rendered: u64,
    frames_in_window: u64,
    dropped_frames: i64,
    bitrate_kbps: i64,
    end_file_errors: u32,
    window_started_at: Instant,
    last_frame_at: Option<Instant>,
    last_event: String,
}

#[derive(Default)]
struct RunMetricsAccumulator {
    cpu_samples: usize,
    proc_cpu_sum: f64,
    proc_cpu_peak: f64,
    sys_cpu_sum: f64,
    ram_ws_peak_mb: f64,
}

impl RunMetricsAccumulator {
    fn record(&mut self, s: &TelemetrySample) {
        self.cpu_samples += 1;
        self.proc_cpu_sum += s.proc_cpu_pct;
        if s.proc_cpu_pct > self.proc_cpu_peak {
            self.proc_cpu_peak = s.proc_cpu_pct;
        }
        self.sys_cpu_sum += s.sys_cpu_pct;
        if s.ram_ws_mb > self.ram_ws_peak_mb {
            self.ram_ws_peak_mb = s.ram_ws_mb;
        }
    }

    fn avg_proc_cpu(&self) -> f64 {
        if self.cpu_samples == 0 {
            0.0
        } else {
            self.proc_cpu_sum / self.cpu_samples as f64
        }
    }

    fn avg_sys_cpu(&self) -> f64 {
        if self.cpu_samples == 0 {
            0.0
        } else {
            self.sys_cpu_sum / self.cpu_samples as f64
        }
    }
}

struct MediaPocApp {
    mpv_lib: Option<Arc<MpvLibrary>>,
    lib_error: Option<String>,
    config: PocConfig,
    selected_profile_idx: usize,
    log_path: PathBuf,
    gl_info_logged: bool,
    gl_summary: String,
    host: String,
    rtsp_port: String,
    username: String,
    password: String,
    channel_start: u32,
    stream_count: usize,
    use_sub_stream: bool,
    rtsp_tcp: bool,
    duration_secs: u64,
    slots: Vec<StreamSlot>,
    run_started_at: Option<Instant>,
    last_sys_telemetry_at: Instant,
    sys_monitor: SystemMonitor,
    run_metrics: RunMetricsAccumulator,
    status_line: String,
    pending_start: bool,
    show_logs: bool,
    ui_logs: VecDeque<String>,
}

impl MediaPocApp {
    fn new(config: PocConfig, log_path: PathBuf) -> Self {
        let (mpv_lib, lib_error) = match MpvLibrary::load() {
            Ok(lib) => {
                tracing::info!("libmpv loaded successfully for media_poc");
                (Some(lib), None)
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to load libmpv for media_poc");
                (None, Some(err.to_string()))
            }
        };

        let initial = config.profiles.first().cloned().unwrap_or_default();
        let auto_start = initial.auto_start && !initial.host.trim().is_empty();

        let mut app = Self {
            mpv_lib,
            lib_error: lib_error.clone(),
            config,
            selected_profile_idx: 0,
            log_path: log_path.clone(),
            gl_info_logged: false,
            gl_summary: "GL: pending".to_string(),
            host: initial.host,
            rtsp_port: initial.rtsp_port,
            username: initial.username,
            password: initial.password,
            channel_start: initial.channel_start,
            stream_count: initial.stream_count,
            use_sub_stream: initial.use_sub_stream,
            rtsp_tcp: initial.rtsp_tcp,
            duration_secs: initial.duration_secs,
            slots: Vec::new(),
            run_started_at: None,
            last_sys_telemetry_at: Instant::now(),
            sys_monitor: SystemMonitor::new(),
            run_metrics: RunMetricsAccumulator::default(),
            status_line: "Idle — select profile or enter NVR credentials and click Start"
                .to_string(),
            pending_start: auto_start,
            show_logs: true,
            ui_logs: VecDeque::with_capacity(MAX_UI_LOGS),
        };

        app.push_log(format!("Log file: {}", log_path.display()));
        if app.config.loaded_from_disk {
            app.push_log(format!(
                "Loaded {} profile(s) from {}",
                app.config.profiles.len(),
                app.config.ini_path.display()
            ));
        } else {
            app.push_log(format!(
                "config_poc.ini not found at {} (using built-in defaults)",
                app.config.ini_path.display()
            ));
        }
        if let Some(err) = lib_error {
            app.push_log(format!("ERROR libmpv: {err}"));
        } else {
            app.push_log("libmpv loaded OK".to_string());
        }
        app
    }

    fn apply_profile(&mut self, idx: usize) {
        if let Some(prof) = self.config.profiles.get(idx).cloned() {
            self.selected_profile_idx = idx;
            self.host = prof.host;
            self.rtsp_port = prof.rtsp_port;
            self.username = prof.username;
            if !prof.password.is_empty() {
                self.password = prof.password;
            }
            self.channel_start = prof.channel_start;
            self.stream_count = prof.stream_count;
            self.use_sub_stream = prof.use_sub_stream;
            self.rtsp_tcp = prof.rtsp_tcp;
            self.duration_secs = prof.duration_secs;
            self.push_log(format!(
                "Applied profile [{}]: {} streams from Ch {} ({}, {}, dur={}s)",
                prof.name,
                prof.stream_count,
                prof.channel_start,
                if prof.use_sub_stream { "Sub" } else { "Main" },
                if prof.rtsp_tcp { "TCP" } else { "UDP" },
                prof.duration_secs
            ));
        }
    }

    fn reload_config(&mut self) {
        let current_name = self
            .config
            .profiles
            .get(self.selected_profile_idx)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "default".to_string());
        self.config = load_poc_config();
        let next_idx = self
            .config
            .profiles
            .iter()
            .position(|p| p.name == current_name)
            .unwrap_or(0);
        self.apply_profile(next_idx);
    }

    fn push_log(&mut self, msg: String) {
        let ts = Local::now().format("%H:%M:%S%.3f");
        if self.ui_logs.len() >= MAX_UI_LOGS {
            self.ui_logs.pop_front();
        }
        self.ui_logs.push_back(format!("[{ts}] {msg}"));
    }

    fn build_rtsp_url(&self, channel_idx: u32) -> String {
        let stream_num = if self.use_sub_stream { 2 } else { 1 };
        let stream_id = channel_idx * 100 + stream_num;
        let port = self.rtsp_port.trim();
        let host = self.host.trim();
        if self.username.is_empty() {
            format!("rtsp://{host}:{port}/Streaming/channels/{stream_id}")
        } else {
            let user = percent_encode_userinfo(&self.username);
            let pass = percent_encode_userinfo(&self.password);
            format!("rtsp://{user}:{pass}@{host}:{port}/Streaming/channels/{stream_id}")
        }
    }

    fn start_streams(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.stop_streams();
        let Some(lib) = self.mpv_lib.as_ref().map(Arc::clone) else {
            self.status_line = self
                .lib_error
                .clone()
                .unwrap_or_else(|| "libmpv unavailable".to_string());
            return;
        };

        let profile_name = self
            .config
            .profiles
            .get(self.selected_profile_idx)
            .map(|p| p.name.as_str())
            .unwrap_or("custom");
        tracing::info!(
            profile_name,
            stream_count = self.stream_count,
            start_channel = self.channel_start,
            stream_profile = if self.use_sub_stream { "Sub" } else { "Main" },
            rtsp_tcp = self.rtsp_tcp,
            duration_secs = self.duration_secs,
            logical_cores = self.sys_monitor.logical_cores,
            "Starting POC streams"
        );
        self.push_log(format!(
            "Starting {} stream(s) from Ch {} ({}, {}, dur={}s)",
            self.stream_count,
            self.channel_start,
            if self.use_sub_stream { "Sub" } else { "Main" },
            if self.rtsp_tcp { "TCP" } else { "UDP" },
            self.duration_secs
        ));

        self.run_started_at = Some(Instant::now());
        self.last_sys_telemetry_at = Instant::now();
        self.run_metrics = RunMetricsAccumulator::default();
        let _ = self.sys_monitor.sample();

        let mut version_logged = false;

        for idx in 0..self.stream_count {
            let ch = self.channel_start + idx as u32;
            let url = self.build_rtsp_url(ch);
            let safe_url = redact_url_userinfo(&url);

            let core = match MpvCore::new(Arc::clone(&lib), self.rtsp_tcp) {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("Failed creating mpv core #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            if !version_logged {
                let mpv_ver = core
                    .get_property_string("mpv-version")
                    .unwrap_or_else(|| "unknown".to_string());
                let ffmpeg_ver = core
                    .get_property_string("ffmpeg-version")
                    .unwrap_or_else(|| "unknown".to_string());
                tracing::info!(mpv_version = %mpv_ver, ffmpeg_version = %ffmpeg_ver, "libmpv runtime versions");
                self.push_log(format!("mpv={mpv_ver} | ffmpeg={ffmpeg_ver}"));
                version_logged = true;
            }

            let render_ctx = match MpvRenderContext::new_opengl_for_frame(&core, frame, ctx.clone())
            {
                Ok(rc) => rc,
                Err(e) => {
                    let msg = format!("Failed creating GL render context #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            let tile = match GlVideoTile::new(frame, 640, 360) {
                Ok(t) => t,
                Err(e) => {
                    let msg = format!("Failed creating GL FBO tile #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            if let Err(e) = core.load_file(&url) {
                tracing::warn!(slot = idx, url = %safe_url, error = %e, "loadfile failed");
                self.push_log(format!("Slot {idx} loadfile failed ({safe_url}): {e}"));
                self.status_line = format!("loadfile failed ({safe_url}): {e}");
                break;
            }

            let now = Instant::now();
            tracing::info!(slot = idx, url = %safe_url, "started POC stream");
            self.push_log(format!("Slot {idx} connecting -> {safe_url}"));
            self.slots.push(StreamSlot {
                render_ctx,
                core,
                tile,
                label: format!(
                    "Ch {ch} ({})",
                    if self.use_sub_stream { "Sub" } else { "Main" }
                ),
                safe_url,
                started_at: now,
                first_frame_logged: false,
                connect_ms: None,
                hwdec_current: "pending".to_string(),
                video_codec: "-".to_string(),
                video_res: "-".to_string(),
                fps_estimate: 0.0,
                frames_rendered: 0,
                frames_in_window: 0,
                dropped_frames: 0,
                bitrate_kbps: 0,
                end_file_errors: 0,
                window_started_at: now,
                last_frame_at: None,
                last_event: "Connecting".to_string(),
            });
        }

        if !self.slots.is_empty() {
            self.status_line = format!("Running {} stream(s)", self.slots.len());
        }
    }

    fn stop_streams(&mut self) {
        if self.slots.is_empty() {
            return;
        }

        let elapsed_secs = self
            .run_started_at
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let sys_final = self.sys_monitor.sample();
        self.run_metrics.record(&sys_final);

        let mut connect_times: Vec<u64> = Vec::new();
        let mut playing_count = 0usize;
        let mut failed_count = 0usize;
        let mut total_avg_fps = 0.0_f64;

        for (idx, slot) in self.slots.iter().enumerate() {
            let slot_secs = slot.started_at.elapsed().as_secs_f64().max(0.001);
            let avg_fps = slot.frames_rendered as f64 / slot_secs;
            if slot.frames_rendered > 0 && slot.end_file_errors == 0 {
                playing_count += 1;
                total_avg_fps += avg_fps;
            } else if slot.end_file_errors > 0 || slot.frames_rendered == 0 {
                failed_count += 1;
            }
            if let Some(ms) = slot.connect_ms {
                connect_times.push(ms);
            }

            tracing::info!(
                slot = idx,
                url = %slot.safe_url,
                connect_ms = slot.connect_ms.unwrap_or(0),
                frames_rendered = slot.frames_rendered,
                avg_fps = format_args!("{avg_fps:.1}"),
                drops = slot.dropped_frames,
                bitrate_kbps = slot.bitrate_kbps,
                errors = slot.end_file_errors,
                hwdec = %slot.hwdec_current,
                codec = %slot.video_codec,
                res = %slot.video_res,
                state = %slot.last_event,
                "stopping POC stream"
            );
            let _ = slot.core.stop();
        }

        connect_times.sort_unstable();
        let p50_ms = percentile(&connect_times, 0.50);
        let p95_ms = percentile(&connect_times, 0.95);
        let max_ms = connect_times.last().copied().unwrap_or(0);

        let summary_msg = format!(
            "Run summary: dur={elapsed_secs:.1}s | ok={playing_count}/{} fail={failed_count} | connect p50={p50_ms}ms p95={p95_ms}ms max={max_ms}ms | total_avg_fps={total_avg_fps:.1} | RAM={:.1}MB (peak {:.1}MB) | procCPU={:.1}% (peak {:.1}%)",
            self.slots.len(),
            sys_final.ram_ws_mb,
            self.run_metrics.ram_ws_peak_mb.max(sys_final.ram_peak_mb),
            self.run_metrics.avg_proc_cpu(),
            self.run_metrics.proc_cpu_peak,
        );
        tracing::info!(
            duration_secs = format_args!("{elapsed_secs:.1}"),
            total_slots = self.slots.len(),
            playing_count,
            failed_count,
            connect_p50_ms = p50_ms,
            connect_p95_ms = p95_ms,
            connect_max_ms = max_ms,
            total_avg_fps = format_args!("{total_avg_fps:.1}"),
            ram_ws_mb = format_args!("{:.1}", sys_final.ram_ws_mb),
            ram_peak_mb = format_args!(
                "{:.1}",
                self.run_metrics.ram_ws_peak_mb.max(sys_final.ram_peak_mb)
            ),
            ram_commit_mb = format_args!("{:.1}", sys_final.ram_commit_mb),
            proc_cpu_avg_pct = format_args!("{:.1}", self.run_metrics.avg_proc_cpu()),
            proc_cpu_peak_pct = format_args!("{:.1}", self.run_metrics.proc_cpu_peak),
            sys_cpu_avg_pct = format_args!("{:.1}", self.run_metrics.avg_sys_cpu()),
            "POC run summary"
        );
        self.push_log(summary_msg);
        self.push_log(format!("Stopped {} stream(s)", self.slots.len()));

        self.slots.clear();
        self.run_started_at = None;
        self.status_line = "Stopped all streams cleanly".to_string();
    }
}

fn percentile(sorted: &[u64], q: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

impl eframe::App for MediaPocApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if !self.gl_info_logged
            && let Some(gl) = frame.gl()
        {
            // SAFETY: Active GL thread in eframe `ui()`.
            let (vendor, renderer, version) = unsafe {
                (
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION),
                )
            };
            self.gl_summary = format!("GL: {vendor} | {renderer} | {version}");
            tracing::info!(vendor = %vendor, renderer = %renderer, version = %version, "OpenGL context initialized");
            self.push_log(self.gl_summary.clone());
            self.gl_info_logged = true;
        }

        if self.pending_start {
            self.pending_start = false;
            self.start_streams(&ctx, frame);
        }

        // Auto-stop if duration_secs > 0
        if !self.slots.is_empty()
            && self.duration_secs > 0
            && let Some(started) = self.run_started_at
        {
            let elapsed = started.elapsed();
            if elapsed >= Duration::from_secs(self.duration_secs) {
                self.push_log(format!(
                    "Auto-stop reached duration_secs={}",
                    self.duration_secs
                ));
                self.stop_streams();
            } else {
                let rem = self.duration_secs.saturating_sub(elapsed.as_secs());
                self.status_line = format!(
                    "Running {} stream(s) | Auto-stop in {rem}s",
                    self.slots.len()
                );
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }

        egui::Panel::top("poc_controls").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Profile:");
                let current_label = self
                    .config
                    .profiles
                    .get(self.selected_profile_idx)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "default".to_string());
                let mut pick = self.selected_profile_idx;
                egui::ComboBox::from_id_salt("poc_profile_combo")
                    .selected_text(current_label)
                    .width(95.0)
                    .show_ui(ui, |ui| {
                        for (i, p) in self.config.profiles.iter().enumerate() {
                            ui.selectable_value(&mut pick, i, &p.name);
                        }
                    });
                if pick != self.selected_profile_idx {
                    self.apply_profile(pick);
                }
                if ui.small_button("Reload INI").clicked() {
                    self.reload_config();
                }

                ui.separator();
                ui.label("Host:");
                ui.add(egui::TextEdit::singleline(&mut self.host).desired_width(110.0));
                ui.label("Port:");
                ui.add(egui::TextEdit::singleline(&mut self.rtsp_port).desired_width(40.0));
                ui.label("User:");
                ui.add(egui::TextEdit::singleline(&mut self.username).desired_width(70.0));
                ui.label("Pass:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(80.0),
                );
                ui.label("Ch:");
                ui.add(egui::DragValue::new(&mut self.channel_start).range(1..=128));
                ui.label("N:");
                for &n in &[1_usize, 4, 9, 16, 25] {
                    ui.selectable_value(&mut self.stream_count, n, format!("{n}"));
                }
                ui.checkbox(&mut self.use_sub_stream, "Sub");
                ui.checkbox(&mut self.rtsp_tcp, "TCP");
                ui.label("Dur(s):");
                ui.add(egui::DragValue::new(&mut self.duration_secs).range(0..=86400));

                if ui.button("Start").clicked() {
                    self.pending_start = true;
                }
                if ui.button("Stop").clicked() {
                    self.stop_streams();
                }
                ui.checkbox(&mut self.show_logs, "Logs");
            });

            let sys = self.sys_monitor.last();
            ui.horizontal_wrapped(|ui| {
                ui.label(&self.status_line);
                ui.separator();
                ui.small(format!(
                    "Proc CPU: {:.1}% | Sys CPU: {:.1}% | RAM: {:.1} MB (Peak {:.1} MB)",
                    sys.proc_cpu_pct, sys.sys_cpu_pct, sys.ram_ws_mb, sys.ram_peak_mb
                ));
                ui.separator();
                ui.small(&self.gl_summary);
            });
            if let Some(err) = &self.lib_error {
                ui.colored_label(egui::Color32::RED, err);
            }
        });

        if self.show_logs {
            egui::Panel::bottom("poc_logs_panel")
                .resizable(true)
                .default_size(145.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Diagnostic Logs");
                        ui.small(format!("({})", self.log_path.display()));
                        if ui.small_button("Clear").clicked() {
                            self.ui_logs.clear();
                        }
                    });
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &self.ui_logs {
                                ui.monospace(line);
                            }
                        });
                });
        }

        let mut pending_logs: Vec<String> = Vec::new();
        let stats_interval = Duration::from_secs(self.config.stats_interval_secs.max(1));

        egui::CentralPanel::default().show(ui, |ui| {
            if self.slots.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        "No active streams. Select a profile from config_poc.ini or enter NVR credentials above and click Start.",
                    );
                });
                return;
            }

            let count = self.slots.len();
            let cols = (count as f32).sqrt().ceil() as usize;
            let rows = count.div_ceil(cols);
            let avail = ui.available_size();
            let tile_w = (avail.x / cols as f32 - 6.0).max(64.0);
            let tile_h = (avail.y / rows as f32 - 6.0).max(64.0);

            egui::Grid::new("poc_video_grid")
                .spacing([4.0, 4.0])
                .show(ui, |ui| {
                    for (idx, slot) in self.slots.iter_mut().enumerate() {
                        if let Some(end_ev) = slot.core.poll_end_file() {
                            let ev_str = match end_ev {
                                MpvEndFileEvent::Eof => "EOF".to_string(),
                                MpvEndFileEvent::Error(e) => format!("Error: {e}"),
                                MpvEndFileEvent::Other(code) => format!("End({code})"),
                            };
                            slot.end_file_errors += 1;
                            slot.last_event = ev_str.clone();
                            tracing::warn!(slot = idx, url = %slot.safe_url, event = %ev_str, "mpv END_FILE");
                            pending_logs.push(format!("Slot {idx} END_FILE: {ev_str}"));
                        }

                        let _ = slot.tile.ensure_size(frame, tile_w as i32, tile_h as i32);
                        if slot.render_ctx.take_needs_render() {
                            if let Err(e) = slot.tile.render(&slot.render_ctx) {
                                tracing::warn!(slot = idx, error = %e, "render_to_fbo failed");
                                pending_logs.push(format!("Slot {idx} render failed: {e}"));
                            } else {
                                let w = slot
                                    .core
                                    .get_property_i64("video-params/w")
                                    .or_else(|| slot.core.get_property_i64("width"))
                                    .unwrap_or(0);
                                let h = slot
                                    .core
                                    .get_property_i64("video-params/h")
                                    .or_else(|| slot.core.get_property_i64("height"))
                                    .unwrap_or(0);

                                if w > 0 && h > 0 {
                                    slot.frames_rendered += 1;
                                    slot.frames_in_window += 1;
                                    slot.last_frame_at = Some(Instant::now());
                                    slot.video_res = format!("{w}x{h}");

                                    if (slot.video_codec == "-" || slot.video_codec == "unknown")
                                        && let Some(codec) =
                                            slot.core.get_property_string("video-codec")
                                    {
                                        slot.video_codec = codec;
                                    }
                                    if let Some(hw) = slot.core.get_property_string("hwdec-current")
                                        && hw != slot.hwdec_current
                                    {
                                        tracing::info!(slot = idx, hwdec = %hw, "hwdec-current updated");
                                        pending_logs
                                            .push(format!("Slot {idx} hwdec-current = {hw}"));
                                        slot.hwdec_current = hw;
                                    }

                                    if !slot.first_frame_logged {
                                        let connect_ms = slot.started_at.elapsed().as_millis() as u64;
                                        slot.connect_ms = Some(connect_ms);
                                        slot.last_event = "Playing".to_string();
                                        slot.first_frame_logged = true;
                                        tracing::info!(
                                            slot = idx,
                                            connect_ms,
                                            codec = %slot.video_codec,
                                            width = w,
                                            height = h,
                                            hwdec = %slot.hwdec_current,
                                            url = %slot.safe_url,
                                            "First video frame rendered"
                                        );
                                        pending_logs.push(format!(
                                            "Slot {idx} first frame in {connect_ms}ms | {w}x{h} | codec={} | hwdec={}",
                                            slot.video_codec, slot.hwdec_current
                                        ));
                                    }
                                }
                            }
                        }

                        let elapsed_win = slot.window_started_at.elapsed();
                        if elapsed_win >= stats_interval {
                            slot.fps_estimate =
                                slot.frames_in_window as f64 / elapsed_win.as_secs_f64();
                            slot.dropped_frames = slot
                                .core
                                .get_property_i64("frame-drop-count")
                                .unwrap_or(slot.dropped_frames);
                            if let Some(bps) = slot.core.get_property_i64("video-bitrate") {
                                slot.bitrate_kbps = bps / 1000;
                            }
                            if (slot.video_codec == "-" || slot.video_codec == "unknown")
                                && let Some(codec) = slot.core.get_property_string("video-codec")
                            {
                                slot.video_codec = codec;
                            }
                            tracing::info!(
                                slot = idx,
                                fps = format_args!("{:.1}", slot.fps_estimate),
                                total_frames = slot.frames_rendered,
                                drops = slot.dropped_frames,
                                bitrate_kbps = slot.bitrate_kbps,
                                errors = slot.end_file_errors,
                                hwdec = %slot.hwdec_current,
                                codec = %slot.video_codec,
                                res = %slot.video_res,
                                state = %slot.last_event,
                                "POC periodic stats"
                            );
                            slot.frames_in_window = 0;
                            slot.window_started_at = Instant::now();
                        }

                        ui.vertical(|ui| {
                            ui.image((slot.tile.texture_id(), egui::vec2(tile_w, tile_h - 20.0)));
                            let age = slot
                                .last_frame_at
                                .map(|t| format!("{:.1}s", t.elapsed().as_secs_f32()))
                                .unwrap_or_else(|| "-".to_string());
                            let status_tag = if slot.end_file_errors > 0 {
                                format!("ERR({})", slot.end_file_errors)
                            } else {
                                age
                            };
                            ui.small(format!(
                                "{} | {} | {} | {} | {:.1}fps | f:{} | d:{} | {}",
                                slot.label,
                                slot.video_res,
                                slot.video_codec,
                                slot.hwdec_current,
                                slot.fps_estimate,
                                slot.frames_rendered,
                                slot.dropped_frames,
                                status_tag
                            ));
                        });

                        if (idx + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });

            if self.last_sys_telemetry_at.elapsed() >= stats_interval {
                let sys = self.sys_monitor.sample();
                self.run_metrics.record(&sys);
                let playing = self
                    .slots
                    .iter()
                    .filter(|s| s.frames_rendered > 0 && s.end_file_errors == 0)
                    .count();
                let failed = self.slots.iter().filter(|s| s.end_file_errors > 0).count();
                let total_fps: f64 = self.slots.iter().map(|s| s.fps_estimate).sum();
                tracing::info!(
                    proc_cpu_pct = format_args!("{:.1}", sys.proc_cpu_pct),
                    sys_cpu_pct = format_args!("{:.1}", sys.sys_cpu_pct),
                    ram_ws_mb = format_args!("{:.1}", sys.ram_ws_mb),
                    ram_peak_mb = format_args!("{:.1}", sys.ram_peak_mb),
                    ram_commit_mb = format_args!("{:.1}", sys.ram_commit_mb),
                    playing_slots = playing,
                    failed_slots = failed,
                    total_fps = format_args!("{total_fps:.1}"),
                    "POC system telemetry"
                );
                self.last_sys_telemetry_at = Instant::now();
            }
        });

        for log_line in pending_logs {
            self.push_log(log_line);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Explicit clean teardown on GL thread before window destruction.
        self.stop_streams();
    }
}

fn main() -> eframe::Result<()> {
    let config = load_poc_config();
    let log_path = init_poc_logging(&config);
    tracing::info!(
        log_file = %log_path.display(),
        config_ini = %config.ini_path.display(),
        config_loaded = config.loaded_from_disk,
        profiles = config.profiles.len(),
        "HikView media_poc starting"
    );

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 860.0]),
        ..Default::default()
    };

    eframe::run_native(
        "HikView G0 Media POC",
        options,
        Box::new(move |_cc| Ok(Box::new(MediaPocApp::new(config, log_path)))),
    )
}
