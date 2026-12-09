#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use eframe::egui;
use hikview::app::{AppController, resolve_data_dir};
use hikview::core::config_ini::{DailyLogFile, load_logging_ini, resolve_daily_log_target};
use hikview::media::mpv::MpvLibrary;
use hikview::ui::HikViewApp;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriter;

struct DualWriter {
    console: Option<Mutex<std::fs::File>>,
    file: Option<Mutex<DailyLogFile>>,
}

impl<'a> MakeWriter<'a> for DualWriter {
    type Writer = DualWriterGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        DualWriterGuard {
            console: self.console.as_ref(),
            file: self.file.as_ref(),
        }
    }
}

struct DualWriterGuard<'a> {
    console: Option<&'a Mutex<std::fs::File>>,
    file: Option<&'a Mutex<DailyLogFile>>,
}

impl Write for DualWriterGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(m) = self.console {
            if let Ok(mut c) = m.lock() {
                let _ = c.write_all(buf);
            }
        } else {
            let _ = io::stderr().write_all(buf);
        }
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(m) = self.console {
            if let Ok(mut c) = m.lock() {
                let _ = c.flush();
            }
        } else {
            let _ = io::stderr().flush();
        }
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

#[cfg(windows)]
fn attach_or_alloc_console() -> Option<Mutex<std::fs::File>> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn AllocConsole() -> i32;
    }

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: Standard Win32 console attachment/allocation called once on startup when debug=true.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            let _ = AllocConsole();
        }
    }
    OpenOptions::new()
        .write(true)
        .open("CONOUT$")
        .ok()
        .map(Mutex::new)
}

#[cfg(not(windows))]
fn attach_or_alloc_console() -> Option<Mutex<std::fs::File>> {
    None
}

fn init_logging() -> (Option<PathBuf>, bool) {
    let data_dir = resolve_data_dir();
    let ini = load_logging_ini(&data_dir);
    let ini_path = ini.as_ref().map(|(p, _)| p.clone());
    let ini_cfg = ini.map(|(_, c)| c).unwrap_or_default();
    let debug_enabled = ini_cfg.debug;

    let console = if debug_enabled {
        attach_or_alloc_console()
    } else {
        None
    };

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        let level_str = ini_cfg.level.as_deref().unwrap_or("hikview=info,warn");
        EnvFilter::try_new(level_str).unwrap_or_else(|_| EnvFilter::new("hikview=info,warn"))
    });

    let base_dir = ini_path
        .as_ref()
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(PathBuf::from))
        })
        .unwrap_or_else(|| data_dir.clone());

    let (log_dir, log_stem, log_ext) = resolve_daily_log_target(&base_dir, ini_cfg.file.as_deref());
    let retention_days = ini_cfg.retention_days.unwrap_or(14);
    let log_file = Some(Mutex::new(DailyLogFile::new(
        log_dir,
        log_stem,
        log_ext,
        retention_days,
    )));

    let writer = DualWriter {
        console,
        file: log_file,
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .init();

    (ini_path, debug_enabled)
}

#[cfg(windows)]
fn show_startup_error_dialog(title: &str, message: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
    }

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    let text_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Valid null-terminated UTF-16 strings passed to MessageBoxW.
    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            text_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_startup_error_dialog(_title: &str, message: &str) {
    eprintln!("{message}");
}

fn main() {
    let (ini_path, debug_enabled) = init_logging();
    tracing::info!(
        version = env!("HIKVIEW_FULL_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        debug = debug_enabled,
        data_dir = %resolve_data_dir().display(),
        config_ini = ?ini_path,
        "HikView starting"
    );

    if let Err(err) = MpvLibrary::load() {
        tracing::warn!("libmpv not found at startup (video playback unavailable): {err}");
    } else {
        tracing::info!("libmpv loaded successfully");
    }

    let controller = match AppController::bootstrap() {
        Ok(c) => c,
        Err(err) => {
            tracing::error!("{err}");
            show_startup_error_dialog("HikView Startup Error", &err.to_string());
            std::process::exit(1);
        }
    };

    let mut viewport = egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo.png")) {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    let app_title = format!("HikView v{}", env!("HIKVIEW_FULL_VERSION"));
    if let Err(err) = eframe::run_native(
        &app_title,
        options,
        Box::new(move |_cc| Ok(Box::new(HikViewApp::new(controller, debug_enabled)))),
    ) {
        let msg = if err.to_string().contains("opengl 2.0+") {
            format!(
                "HikView cannot start because OpenGL 2.0+ is not available on this display session:\n{err}\n\n\
                 Possible causes & fixes:\n\
                 1. Remote Desktop (RDP): Windows falls back to GDI Generic OpenGL 1.1.\n\
                    -> Enable 'Use hardware graphics adapters for all Remote Desktop Services sessions' in gpedit.msc, or run on the physical screen.\n\
                 2. Missing GPU driver / VM: Update Intel/AMD/NVIDIA graphics driver, or place 64-bit Mesa3D opengl32.dll next to hikview.exe."
            )
        } else {
            format!("HikView UI failed to start:\n{err}")
        };
        tracing::error!("{msg}");
        show_startup_error_dialog("HikView Graphics Error", &msg);
        std::process::exit(1);
    }
}
