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

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessResourceStats {
    pub proc_cpu_pct: f64,
    pub sys_cpu_pct: f64,
    pub proc_ram_mb: f64,
    pub proc_private_mb: f64,
    pub sys_ram_used_pct: u32,
}

#[derive(Default)]
pub struct ProcessResourceSampler {
    prev_proc_100ns: u64,
    prev_sys_total_100ns: u64,
    prev_sys_idle_100ns: u64,
}

impl ProcessResourceSampler {
    pub fn new() -> Self {
        let mut sampler = Self::default();
        let _ = sampler.sample();
        sampler
    }

    pub fn sample(&mut self) -> Option<ProcessResourceStats> {
        #[cfg(windows)]
        {
            self.sample_windows()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    #[cfg(windows)]
    fn sample_windows(&mut self) -> Option<ProcessResourceStats> {
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct FileTime {
            low: u32,
            high: u32,
        }

        impl FileTime {
            fn to_u64(self) -> u64 {
                ((self.high as u64) << 32) | (self.low as u64)
            }
        }

        #[repr(C)]
        #[derive(Default)]
        struct ProcessMemoryCountersEx {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
            private_usage: usize,
        }

        #[repr(C)]
        #[derive(Default)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn GetProcessTimes(
                process: isize,
                creation: *mut FileTime,
                exit: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
            fn GetSystemTimes(
                idle: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
            fn K32GetProcessMemoryInfo(
                process: isize,
                counters: *mut ProcessMemoryCountersEx,
                cb: u32,
            ) -> i32;
            fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        }

        let mut proc_create = FileTime::default();
        let mut proc_exit = FileTime::default();
        let mut proc_kernel = FileTime::default();
        let mut proc_user = FileTime::default();
        let mut sys_idle = FileTime::default();
        let mut sys_kernel = FileTime::default();
        let mut sys_user = FileTime::default();

        let mut pmc = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let mut mem_status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            ..Default::default()
        };

        // SAFETY: Standard Win32 read-only process/system telemetry calls with properly sized structs.
        unsafe {
            let h = GetCurrentProcess();
            if GetProcessTimes(
                h,
                &mut proc_create,
                &mut proc_exit,
                &mut proc_kernel,
                &mut proc_user,
            ) == 0
            {
                return None;
            }
            if GetSystemTimes(&mut sys_idle, &mut sys_kernel, &mut sys_user) == 0 {
                return None;
            }
            if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) == 0 {
                return None;
            }
            let _ = GlobalMemoryStatusEx(&mut mem_status);
        }

        let proc_now = proc_kernel.to_u64().saturating_add(proc_user.to_u64());
        let sys_idle_now = sys_idle.to_u64();
        let sys_total_now = sys_kernel.to_u64().saturating_add(sys_user.to_u64());

        let (proc_cpu_pct, sys_cpu_pct) = if self.prev_sys_total_100ns > 0 {
            let d_proc = proc_now.saturating_sub(self.prev_proc_100ns) as f64;
            let d_sys = sys_total_now.saturating_sub(self.prev_sys_total_100ns) as f64;
            let d_idle = sys_idle_now.saturating_sub(self.prev_sys_idle_100ns) as f64;
            if d_sys > 0.0 {
                let p = ((d_proc / d_sys) * 100.0).clamp(0.0, 100.0);
                let s = (((d_sys - d_idle).max(0.0) / d_sys) * 100.0).clamp(0.0, 100.0);
                (p, s)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        self.prev_proc_100ns = proc_now;
        self.prev_sys_total_100ns = sys_total_now;
        self.prev_sys_idle_100ns = sys_idle_now;

        const MIB: f64 = 1024.0 * 1024.0;
        Some(ProcessResourceStats {
            proc_cpu_pct,
            sys_cpu_pct,
            proc_ram_mb: pmc.working_set_size as f64 / MIB,
            proc_private_mb: pmc.private_usage as f64 / MIB,
            sys_ram_used_pct: mem_status.dw_memory_load,
        })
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
