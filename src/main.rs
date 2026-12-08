#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use eframe::egui;
use hikview::app::{AppController, resolve_data_dir};
use hikview::core::config_ini::load_logging_ini;
use hikview::media::mpv::MpvLibrary;
use hikview::ui::HikViewApp;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriter;

struct DualWriter {
    console: Option<Mutex<std::fs::File>>,
    file: Option<Mutex<std::fs::File>>,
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
    file: Option<&'a Mutex<std::fs::File>>,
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

    let log_file = ini_cfg.file.and_then(|rel| {
        let path = PathBuf::from(&rel);
        let resolved = if path.is_absolute() {
            path
        } else if let Some(base) = ini_path.as_ref().and_then(|p| p.parent()) {
            base.join(path)
        } else {
            path
        };
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(resolved)
            .ok()
            .map(Mutex::new)
    });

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

fn main() -> eframe::Result<()> {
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
            eprintln!("HikView startup error: {err}");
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
    eframe::run_native(
        &app_title,
        options,
        Box::new(move |_cc| Ok(Box::new(HikViewApp::new(controller, debug_enabled)))),
    )
}
