//! A port of the PHP package's feature tests, where they map: the files and folders API, the
//! logs API with levels, search, direction and pagination, the authorization gates, downloads,
//! deleting, and the UI.

use std::path::PathBuf;

use laravel::testing::prelude::*;
use laravel_log_viewer::{FilePattern, LogViewerConfig, LogViewerServiceProvider};
use serde_json::{Value, json};

fn folder(name: &str) -> PathBuf {
    std::env::temp_dir().join("laravel-log-viewer-tests").join(name)
}

/// Starts a test with an empty logs folder of its own.
fn logs_folder(name: &str) -> PathBuf {
    let path = folder(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn write(name: &str, file: &str, content: &str) -> PathBuf {
    let path = folder(name).join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    path
}

/// Sets the request's CSP nonce from an `x-csp-nonce` header, as an application's CSP middleware
/// would.
#[derive(Debug, Clone, Copy)]
struct CspNonce;

impl laravel::http::Middleware for CspNonce {
    async fn handle(
        &self,
        request: laravel::http::Request,
        next: laravel::http::Next,
    ) -> laravel::Result<laravel::http::Response> {
        if let Some(nonce) = request.header("x-csp-nonce") {
            laravel::view::use_csp_nonce(nonce.to_owned());
        }
        Ok(next.run(request).await)
    }
}

fn build(
    name: &'static str,
    env: &'static str,
    provider: LogViewerServiceProvider,
    tweak: fn(&mut LogViewerConfig),
) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", env),
            ("APP_URL", "http://localhost"),
            ("APP_NAME", "Rivervo"),
            ("APP_KEY", "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10="),
            ("CACHE_STORE", "memory"),
        ])
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_config(move |config, _| {
            config.logging.path = folder(name);
            let section = config.section_mut::<LogViewerConfig>();
            section.include_files = vec![FilePattern::new("*.log"), FilePattern::new("**/*.log")];
            tweak(section);
        })
        .with_middleware(|middleware, _| {
            middleware.append(CspNonce);
        })
        .create()
}

fn laravel_log(lines: &[(&str, &str, &str)]) -> String {
    lines
        .iter()
        .map(|(time, level, message)| format!("[{time}] local.{level}: {message}\n"))
        .collect()
}

fn files_app() -> Application {
    build("files", "local", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = files_app)]
async fn lists_files_and_folders(app: Application) {
    logs_folder("files");
    write(
        "files",
        "laravel.log",
        &laravel_log(&[("2026-01-01 10:00:00", "INFO", "Hello")]),
    );
    write(
        "files",
        "laravel.2026-11-25.log",
        "2026-11-25T15:02:58.476885Z  WARN app::orders: The mail provider is slow\n",
    );
    write(
        "files",
        "sub/other.log",
        &laravel_log(&[("2026-01-02 10:00:00", "ERROR", "Boom")]),
    );
    write("files", "unknown.log", "not a log line\n");

    let files = app.get("/log-viewer/api/files").await;
    files.assert_status(200);
    let files = files.json();
    let mut names: Vec<&str> = files
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["laravel.2026-11-25.log", "laravel.log", "other.log"],
        "unknown files are hidden"
    );
    let rust = files
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["name"] == "laravel.2026-11-25.log")
        .unwrap();
    assert_eq!(rust["type"], json!({ "value": "laravel_rust", "name": "Laravel Rust" }));
    assert!(
        rust["identifier"]
            .as_str()
            .unwrap()
            .ends_with("-laravel.2026-11-25.log")
    );
    assert_eq!(rust["can_download"], true);
    assert_eq!(rust["can_delete"], true);

    let folders = app.get("/log-viewer/api/folders").await.json();
    let folders = folders.as_array().unwrap();
    assert_eq!(folders.len(), 2);
    let root = folders.iter().find(|folder| folder["is_root"] == true).unwrap();
    assert_eq!(root["clean_path"], "root");
    assert_eq!(root["files"].as_array().unwrap().len(), 2);
    let sub = folders.iter().find(|folder| folder["is_root"] == false).unwrap();
    assert_eq!(sub["clean_path"], "root/sub");
}

fn logs_app() -> Application {
    build("logs", "local", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = logs_app)]
async fn reads_logs_with_levels_search_direction_and_pages(app: Application) {
    logs_folder("logs");
    let mut lines = Vec::new();
    for minute in 0..30 {
        let level = if minute % 3 == 0 { "ERROR" } else { "INFO" };
        lines.push((
            format!("2026-01-01 10:{minute:02}:00"),
            level,
            format!("Message number {minute}"),
        ));
    }
    let content: String = lines
        .iter()
        .map(|(time, level, message)| format!("[{time}] production.{level}: {message}\n#0 trace line\n"))
        .collect();
    write("logs", "laravel.log", &content);

    let response = app.get("/log-viewer/api/logs?file=laravel.log&per_page=10").await;
    response.assert_status(200);
    let body = response.json();
    assert_eq!(body["file"]["name"], "laravel.log");
    assert_eq!(body["columns"][2]["data_path"], "extra.environment");
    assert_eq!(body["pagination"]["total"], 30);
    assert_eq!(body["pagination"]["last_page"], 3);
    assert_eq!(body["logs"].as_array().unwrap().len(), 10);
    assert_eq!(
        body["logs"][0]["message"], "Message number 29",
        "newest first by default"
    );
    assert_eq!(body["logs"][0]["full_text"], "Message number 29\n#0 trace line");
    assert_eq!(body["logs"][0]["datetime"], "2026-01-01 10:29:00");
    assert_eq!(body["logs"][0]["extra"]["environment"], "production");
    assert_eq!(body["hasMoreResults"], false);
    assert_eq!(body["percentScanned"], 100);
    assert_eq!(
        body["levelCounts"],
        json!([
            { "level": "ERROR", "level_name": "Error", "level_class": "danger", "count": 10, "selected": true },
            { "level": "INFO", "level_name": "Info", "level_class": "info", "count": 20, "selected": true },
        ])
    );

    let ascending = app
        .get("/log-viewer/api/logs?file=laravel.log&per_page=10&direction=asc&page=2")
        .await
        .json();
    assert_eq!(ascending["logs"][0]["message"], "Message number 10");
    assert_eq!(ascending["pagination"]["current_page"], 2);

    let errors = app
        .get("/log-viewer/api/logs?file=laravel.log&exclude_levels[]=INFO")
        .await
        .json();
    assert_eq!(errors["pagination"]["total"], 10);
    assert_eq!(errors["levelCounts"][1]["selected"], false);

    let search = app
        .get("/log-viewer/api/logs?file=laravel.log&query=number%202%5Cd")
        .await
        .json();
    let messages: Vec<&str> = search["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|log| log["message"].as_str().unwrap())
        .collect();
    assert_eq!(messages.len(), 10);
    assert!(messages.iter().all(|message| message.starts_with("Message number 2")));

    let too_far = app
        .get("/log-viewer/api/logs?file=laravel.log&per_page=10&page=9")
        .await
        .json();
    assert_eq!(
        too_far["pagination"]["current_page"], 3,
        "a page past the end shows the last page"
    );

    let one = app
        .get("/log-viewer/api/logs?file=laravel.log&query=log-index:4")
        .await
        .json();
    assert_eq!(one["expandAutomatically"], true);
    assert_eq!(one["logs"].as_array().unwrap().len(), 1);
    assert_eq!(one["logs"][0]["message"], "Message number 4");

    let invalid = app
        .get("/log-viewer/api/logs?file=laravel.log&query=(unclosed")
        .await
        .json();
    assert_eq!(invalid["logs"], json!([]));
    assert_eq!(invalid["pagination"], Value::Null);
}

fn mixed_app() -> Application {
    build("mixed", "local", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = mixed_app)]
async fn searches_every_file_of_a_mixed_project(app: Application) {
    logs_folder("mixed");
    write(
        "mixed",
        "laravel.log",
        &laravel_log(&[("2026-01-01 10:00:00", "ERROR", "Payment failed in PHP")]),
    );
    write(
        "mixed",
        "laravel.2026-01-02.log",
        concat!(
            "2026-01-02T10:00:00.000000Z ERROR request{id=1 method=POST path=/pay}: app::payments: Payment failed in Rust\n",
            "2026-01-02T10:01:00.000000Z  INFO app::payments: Payment succeeded\n",
        ),
    );
    write(
        "mixed",
        "json/laravel.2026-01-03.log",
        "{\"time\":\"2026-01-03T10:00:00.000000Z\",\"level\":\"error\",\"message\":\"Payment failed in JSON\",\"target\":\"app::payments\"}\n",
    );

    let body = app.get("/log-viewer/api/logs?query=payment%20failed").await.json();
    let mut messages: Vec<&str> = body["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|log| log["message"].as_str().unwrap())
        .collect();
    messages.sort_unstable();
    assert_eq!(
        messages,
        [
            "Payment failed in JSON",
            "Payment failed in PHP",
            "Payment failed in Rust"
        ]
    );
    assert_eq!(body["columns"][0]["label"], "Datetime");

    let rust_only = app
        .get("/log-viewer/api/logs?query=payment&exclude_file_types[]=laravel&exclude_file_types[]=laravel_rust_json")
        .await
        .json();
    assert_eq!(rust_only["pagination"]["total"], 2);
    let first = &rust_only["logs"][0];
    assert_eq!(first["message"], "Payment succeeded");
    assert_eq!(first["extra"]["target"], "app::payments");
    assert_eq!(first["level_class"], "info");
}

fn http_logs_app() -> Application {
    build("http", "local", LogViewerServiceProvider::new(), |config| {
        let nginx = folder("http").join("nginx").to_string_lossy().into_owned();
        config
            .include_files
            .push(FilePattern::aliased(format!("{nginx}/*"), "Nginx"));
    })
}

#[laravel::test(app = http_logs_app)]
async fn reads_nginx_access_and_error_logs_under_an_alias(app: Application) {
    logs_folder("http");
    write(
        "http",
        "nginx/access",
        "127.0.0.1 - - [01/Feb/2023:01:51:42 +0000] \"GET /favicon.ico HTTP/2.0\" 404 0 \"-\" \"curl\"\n",
    );
    write(
        "http",
        "nginx/error",
        "2023/02/01 01:51:42 [error] 1#1: *1 open() \"/var/www/favicon.ico\" failed (2: No such file or directory), client: 127.0.0.1, server: example.com\n",
    );

    let folders = app.get("/log-viewer/api/folders").await.json();
    let nginx = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|folder| folder["path"] == "Nginx")
        .expect("the alias folder");
    let mut types: Vec<&str> = nginx["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["type"]["value"].as_str().unwrap())
        .collect();
    types.sort_unstable();
    assert_eq!(types, ["http_access", "http_error_nginx"]);

    let access = app.get("/log-viewer/api/logs?file=access").await.json();
    assert_eq!(access["logs"][0]["message"], "GET /favicon.ico");
    assert_eq!(access["logs"][0]["level_class"], "warning");
    assert_eq!(access["columns"][1]["label"], "Status");
}

fn guarded_app() -> Application {
    build(
        "guarded",
        "local",
        LogViewerServiceProvider::new()
            .view_log_viewer(|request| Box::pin(async move { request.headers.contains_key("x-admin") }))
            .delete_log_file(|request, file| {
                Box::pin(async move { request.headers.contains_key("x-admin") && file.name != "keep.log" })
            })
            .download_log_file(|_, file| Box::pin(async move { file.name != "keep.log" })),
        |_| {},
    )
}

#[laravel::test(app = guarded_app)]
async fn authorizes_with_the_gates(app: Application) {
    logs_folder("guarded");
    let keep = write(
        "guarded",
        "keep.log",
        &laravel_log(&[("2026-01-01 10:00:00", "INFO", "Keep me")]),
    );
    let remove = write(
        "guarded",
        "remove.log",
        &laravel_log(&[("2026-01-01 10:00:00", "INFO", "Remove me")]),
    );

    app.get("/log-viewer/api/files").await.assert_status(403);
    app.get("/log-viewer").await.assert_status(403);

    let files = app.get("/log-viewer/api/files").header("x-admin", "1").await.json();
    let keep_json = files
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["name"] == "keep.log")
        .unwrap();
    assert_eq!(keep_json["can_delete"], false);
    assert_eq!(keep_json["can_download"], false);

    app.delete("/log-viewer/api/files/keep.log")
        .header("x-admin", "1")
        .header("sec-fetch-site", "same-origin")
        .await
        .assert_status(403);
    assert!(keep.exists());
    app.get("/log-viewer/api/files/keep.log/download/request")
        .header("x-admin", "1")
        .await
        .assert_status(403);

    app.delete("/log-viewer/api/files/remove.log")
        .header("x-admin", "1")
        .header("sec-fetch-site", "same-origin")
        .await
        .assert_status(200);
    assert!(!remove.exists());

    let again = write("guarded", "remove.log", "x");
    app.post("/log-viewer/api/delete-multiple-files")
        .header("x-admin", "1")
        .header("sec-fetch-site", "same-origin")
        .json(json!({ "files": ["keep.log", "remove.log"] }))
        .await
        .assert_status(200);
    assert!(keep.exists(), "the gate keeps it");
    assert!(again.exists(), "an unknown file isn't listed, so it isn't deleted");
}

fn production_app() -> Application {
    build("production", "production", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = production_app)]
async fn requires_authorization_in_production(app: Application) {
    logs_folder("production");
    app.get("/log-viewer/api/files").await.assert_status(403);
    app.get("/log-viewer").await.assert_status(403);
}

fn download_app() -> Application {
    build("download", "local", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = download_app)]
async fn downloads_files_and_folders_through_signed_urls(app: Application) {
    logs_folder("download");
    let content = laravel_log(&[("2026-01-01 10:00:00", "INFO", "Download me")]);
    write("download", "laravel.log", &content);

    let identifier = app.get("/log-viewer/api/files").await.json()[0]["identifier"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = app
        .get(format!("/log-viewer/api/files/{identifier}/download/request"))
        .await
        .json()["url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(url.contains("signature="));
    let path = url.trim_start_matches("http://localhost");
    let download = app.get(path).await;
    download.assert_status(200);
    assert_eq!(download.text(), content);
    assert!(download.header("content-disposition").unwrap().contains("laravel.log"));

    app.get(format!("/log-viewer/api/files/{identifier}/download"))
        .await
        .assert_status(403);

    let folder = app.get("/log-viewer/api/folders").await.json()[0]["identifier"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = app
        .get(format!("/log-viewer/api/folders/{folder}/download/request"))
        .await
        .json()["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let zip = app.get(url.trim_start_matches("http://localhost")).await;
    zip.assert_status(200);
    assert!(zip.header("content-disposition").unwrap().contains("root.zip"));
}

fn page_app() -> Application {
    build("page", "local", LogViewerServiceProvider::new(), |config| {
        config.route_path = "logs".to_owned();
    })
}

#[laravel::test(app = page_app)]
async fn serves_the_ui_under_the_route_path(app: Application) {
    logs_folder("page");
    let page = app.get("/logs").await;
    page.assert_status(200);
    let html = page.text();
    assert!(html.contains("<title>Log Viewer - Rivervo</title>"));
    assert!(html.contains("window.LogViewer = {"));
    assert!(html.contains("\"path\":\"logs\""));
    assert!(html.contains("\"back_to_system_url\":\"http://localhost\""));
    assert!(html.contains("\"hosts\":[{"));
    app.get("/logs/some/deep/link").await.assert_status(200);

    let hosts = app.get("/logs/api/hosts").await.json();
    assert_eq!(hosts[0]["identifier"], "local");
    assert_eq!(hosts[0]["name"], "Local");
    assert_eq!(hosts[0]["is_remote"], false);
}

#[laravel::test(app = page_app)]
async fn the_ui_tags_carry_the_csp_nonce(app: Application) {
    logs_folder("page");
    let page = app.get("/logs").header("x-csp-nonce", "r4nd\"om<").await;
    page.assert_status(200);
    let html = page.text();
    let nonce = " nonce=\"r4nd&quot;om&lt;\">";
    assert_eq!(html.matches(&format!("<style{nonce}")).count(), 1);
    assert_eq!(html.matches(&format!("<script{nonce}")).count(), 2);
    assert!(html.contains(&format!("<script{nonce}\n    window.LogViewer = {{")));
    assert!(!html.contains("<style>"));

    let page = app.get("/logs").await;
    page.assert_status(200);
    let html = page.text();
    assert!(!html.contains(" nonce=\""));
    assert_eq!(html.matches("<style>").count(), 1);
    assert!(html.contains("<script>\n    window.LogViewer = {"));
}

fn api_only_app() -> Application {
    build("api-only", "local", LogViewerServiceProvider::new(), |config| {
        config.api_only = true;
    })
}

#[laravel::test(app = api_only_app)]
async fn api_only_hides_the_ui(app: Application) {
    logs_folder("api-only");
    app.get("/log-viewer").await.assert_status(404);
    app.get("/log-viewer/api/files").await.assert_status(200);
}

fn clear_cache_app() -> Application {
    build("clear-cache", "local", LogViewerServiceProvider::new(), |_| {})
}

#[laravel::test(app = clear_cache_app)]
async fn indexes_appended_logs_and_clears_the_cache(app: Application) {
    logs_folder("clear-cache");
    let path = write(
        "clear-cache",
        "laravel.log",
        &laravel_log(&[("2026-01-01 10:00:00", "INFO", "First")]),
    );
    let first = app.get("/log-viewer/api/logs?file=laravel.log").await.json();
    assert_eq!(first["pagination"]["total"], 1);

    let mut content = std::fs::read_to_string(&path).unwrap();
    content.push_str(&laravel_log(&[("2026-01-01 11:00:00", "ERROR", "Second")]));
    std::fs::write(&path, content).unwrap();
    let second = app.get("/log-viewer/api/logs?file=laravel.log").await.json();
    assert_eq!(second["pagination"]["total"], 2, "only the new bytes are scanned");
    assert_eq!(second["logs"][0]["message"], "Second");

    app.post("/log-viewer/api/clear-cache-all")
        .header("sec-fetch-site", "same-origin")
        .await
        .assert_status(200);
    let again = app.get("/log-viewer/api/logs?file=laravel.log").await.json();
    assert_eq!(again["pagination"]["total"], 2);
}
