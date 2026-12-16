use std::sync::Arc;

use server::config::Config;
use server::db::Db;
use server::rooms::Hub;
use server::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env().expect("invalid configuration");
    let db = Db::connect(&config.db_path)
        .await
        .expect("failed to connect to the database");
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
    });

    server::serve(state, config.bind_addr).await;
}