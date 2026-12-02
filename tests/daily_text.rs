//! Laravel Rust's own `daily` channel in the `text` format, written by the framework's logger and
//! read back through the API. The logger is process-wide, so each format has its own test binary.

use laravel::config::logging::{LogChannel, LogFormat};
use laravel::testing::prelude::*;
use laravel_log_viewer::{FilePattern, LogViewerConfig, LogViewerServiceProvider};

fn folder() -> std::path::PathBuf {
    std::env::temp_dir().join("laravel-log-viewer-tests").join("daily-text")
}

fn app() -> Application {
    let _ = std::fs::remove_dir_all(folder());
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_ENV", "local"), ("APP_URL", "http://localhost")])
        .with_providers(|providers| {
            providers.add(LogViewerServiceProvider::new());
        })
        .with_config(|config, _| {
            config.logging.path = folder();
            config.logging.format = LogFormat::Text;
            config.logging.channels = vec![LogChannel::daily().level("info")];
            config.section_mut::<LogViewerConfig>().include_files = vec![FilePattern::new("*.log")];
        })
        .create()
}

#[laravel::test(app = app)]
async fn reads_the_daily_channel_in_the_text_format(app: Application) {
    let guard = app.init_logging().expect("the logger should install");
    tracing::info!(order.id = 42, "Order shipped");
    tracing::error!("The report couldn't be read\nsecond line of the error");
    drop(guard);

    let files = app.get("/log-viewer/api/files").await.json();
    let file = &files[0];
    assert!(file["name"].as_str().unwrap().starts_with("laravel."), "{files}");
    assert_eq!(file["type"]["value"], "laravel_rust");

    let logs = app
        .get(format!(
            "/log-viewer/api/logs?file={}&direction=asc",
            file["identifier"].as_str().unwrap()
        ))
        .await
        .json();
    assert_eq!(logs["pagination"]["total"], 2, "{logs}");
    assert_eq!(logs["logs"][0]["level"], "INFO");
    assert_eq!(logs["logs"][0]["message"], "Order shipped order.id=42");
    assert_eq!(logs["logs"][0]["extra"]["target"], "daily_text");
    assert_eq!(logs["logs"][1]["level_class"], "danger");
    assert_eq!(logs["logs"][1]["message"], "The report couldn't be read");
    assert!(
        logs["logs"][1]["full_text"]
            .as_str()
            .unwrap()
            .ends_with("second line of the error")
    );
}
