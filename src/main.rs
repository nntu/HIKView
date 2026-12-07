use eframe::egui;
use hikview::app::AppController;
use hikview::media::mpv::MpvLibrary;
use hikview::ui::HikViewApp;
use tracing_subscriber::EnvFilter;

fn main() -> eframe::Result<()> {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("hikview=info,warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    tracing::info!("HikView starting");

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
        viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 760.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "HikView",
        options,
        Box::new(|_cc| Ok(Box::new(HikViewApp::new(controller)))),
    )
}
