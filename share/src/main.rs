//! hyprcap-share binary: bind `LISTEN` and serve the share API.

use hyprcap_share::{app, AppState, Config};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hyprcap-share: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = std::fs::create_dir_all(config.clips_dir()) {
        eprintln!(
            "hyprcap-share: create {}: {e}",
            config.clips_dir().display()
        );
        std::process::exit(1);
    }

    let listen = config.listen.clone();
    let state = AppState::from_config(config);

    let listener = match tokio::net::TcpListener::bind(&listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hyprcap-share: bind {listen}: {e}");
            std::process::exit(1);
        }
    };

    tracing::info!("listening on {listen}");
    if let Err(e) = axum::serve(listener, app(state)).await {
        eprintln!("hyprcap-share: {e}");
        std::process::exit(1);
    }
}
