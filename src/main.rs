use hikview::media::mpv::MpvLibrary;
use tracing_subscriber::EnvFilter;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    match MpvLibrary::load() {
        Ok(_) => {
            tracing::info!("libmpv loaded successfully");
            println!(
                "HikView bootstrap OK: libmpv found. Run `cargo run --example media_poc` for G0 POC."
            );
        }
        Err(err) => {
            tracing::error!("{err}");
            eprintln!("HikView bootstrap check: {err}");
            std::process::exit(1);
        }
    }
}
