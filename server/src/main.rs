use std::sync::Arc;

use server::config::Config;
use server::di::ServerContainer;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env().expect("invalid configuration");
    // Единая точка сборки: подключение к БД, миграции и wiring слоёв.
    // Срок действия сессий берётся из конфигурации (окружение).
    let container = ServerContainer::connect_with(
        &config.db_path,
        server::di::SessionSettings {
            ttl: config.session_ttl,
            ..Default::default()
        },
    )
    .await
    .expect("failed to connect to the database");

    server::serve(Arc::new(container), config.bind_addr).await;
}
