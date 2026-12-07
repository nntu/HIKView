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

fn init_logging() -> Option<PathBuf> {
    let data_dir = resolve_data_dir();
    let ini = load_logging_ini(&data_dir);
    let ini_path = ini.as_ref().map(|(p, _)| p.clone());
    let ini_cfg = ini.map(|(_, c)| c).unwrap_or_default();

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

    let writer = DualWriter { file: log_file };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .init();

    ini_path
}

fn main() -> eframe::Result<()> {
    let ini_path = init_logging();
    tracing::info!(config_ini = ?ini_path, "HikView starting");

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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "HikView",
        options,
        Box::new(|_cc| Ok(Box::new(HikViewApp::new(controller)))),
    )
}
