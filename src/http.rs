//! The UI and its JSON API: `routes/web.php`, `routes/api.php`, the controllers, the JSON
//! resources, and the `AuthorizeLogViewer` and `ForwardRequestToHostMiddleware` middleware.

use std::sync::Arc;
use std::time::Instant;

use futures_util::future::BoxFuture;
use http::request::Parts;
use laravel::http::{File, IntoResponse, Middleware, Next, Request, Response, client};
use laravel::routing::{Params, RouteGroup, Router};
use laravel::time::ToSpan as _;
use serde_json::{Map, Value, json};

use crate::config::{self, LogViewerConfig, SortingMethod, SortingOrder};
use crate::files::{self, LogFile, LogFolder};
use crate::index::{self, FileReader, LevelCount, MultipleReader, Search};
use crate::logs::{Log, LogType, ParseOptions};
use crate::utils::{bytes_for_humans, php_date};

/// Decides whether a request may open Log Viewer: `LogViewer::auth()` or the `viewLogViewer`
/// gate.
pub type ViewGate = Arc<dyn Fn(&Parts) -> BoxFuture<'_, bool> + Send + Sync>;
/// Decides whether a request may download or delete a file: the `downloadLogFile` and
/// `deleteLogFile` gates.
pub type FileGate = Arc<dyn Fn(&Parts, LogFile) -> BoxFuture<'_, bool> + Send + Sync>;
/// Decides whether a request may download or delete a folder: the `downloadLogFolder` and
/// `deleteLogFolder` gates.
pub type FolderGate = Arc<dyn Fn(&Parts, LogFolder) -> BoxFuture<'_, bool> + Send + Sync>;
/// Adds middleware to Log Viewer's routes: an entry of `middleware` or `api_middleware`.
pub(crate) type GroupMiddleware = Arc<dyn for<'a> Fn(RouteGroup<'a>) -> RouteGroup<'a> + Send + Sync>;

/// The authorization callbacks, registered in the container by the provider.
#[derive(Clone, Default)]
pub struct Gates {
    pub(crate) auth: Option<ViewGate>,
    pub(crate) view_log_viewer: Option<ViewGate>,
    pub(crate) download_log_file: Option<FileGate>,
    pub(crate) delete_log_file: Option<FileGate>,
    pub(crate) download_log_folder: Option<FolderGate>,
    pub(crate) delete_log_folder: Option<FolderGate>,
}

impl Gates {
    /// `Gate::check('downloadLogFile', $file)`: allowed unless a gate is defined.
    pub async fn can_download_file(&self, request: &Parts, file: &LogFile) -> bool {
        match &self.download_log_file {
            Some(gate) => gate(request, file.clone()).await,
            None => true,
        }
    }

    /// `Gate::check('deleteLogFile', $file)`.
    pub async fn can_delete_file(&self, request: &Parts, file: &LogFile) -> bool {
        match &self.delete_log_file {
            Some(gate) => gate(request, file.clone()).await,
            None => true,
        }
    }

    /// `Gate::check('downloadLogFolder', $folder)`.
    pub async fn can_download_folder(&self, request: &Parts, folder: &LogFolder) -> bool {
        match &self.download_log_folder {
            Some(gate) => gate(request, folder.clone()).await,
            None => true,
        }
    }

    /// `Gate::check('deleteLogFolder', $folder)`.
    pub async fn can_delete_folder(&self, request: &Parts, folder: &LogFolder) -> bool {
        match &self.delete_log_folder {
            Some(gate) => gate(request, folder.clone()).await,
            None => true,
        }
    }
}

/// The request's head, which the authorization callbacks get, and the request itself.
fn head(request: Request) -> (Request, Parts) {
    let (parts, body) = request.into_http().into_parts();
    let head = parts.clone();
    (Request::from_http(http::Request::from_parts(parts, body)), head)
}

async fn gates() -> Gates {
    laravel::resolve::<Gates>()
        .await
        .map(|gates| (*gates).clone())
        .unwrap_or_default()
}

/// `AuthorizeLogViewer`: in production with `require_auth_in_production`, a `403` unless an
/// authorization callback is set; otherwise the callback decides.
#[derive(Debug, Clone, Copy, Default)]
pub struct AuthorizeLogViewer;

impl Middleware for AuthorizeLogViewer {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let config = config::current();
        let gates = gates().await;
        let has_gate = gates.view_log_viewer.is_some();
        let has_auth = gates.auth.is_some();
        if config.require_auth_in_production && laravel::config().app.env.is_production() && !has_gate && !has_auth {
            return Err(laravel::abort(403));
        }
        // `LogViewer::auth()`: the callback first, then the gate.
        let (request, parts) = head(request);
        let allowed = match (&gates.auth, &gates.view_log_viewer) {
            (Some(auth), _) => auth(&parts).await,
            (None, Some(gate)) => gate(&parts).await,
            (None, None) => true,
        };
        if !allowed {
            return Err(laravel::abort(403));
        }
        Ok(next.run(request).await)
    }
}

/// `ForwardRequestToHostMiddleware`: a request whose `host` names a remote host is sent to that
/// host's Log Viewer, and its response returned.
#[derive(Debug, Clone, Copy, Default)]
pub struct ForwardRequestToHost;

impl Middleware for ForwardRequestToHost {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let config = config::current();
        let query = QueryString::from(&request);
        let identifier = query.string("host").unwrap_or_default();
        let Some(host) = config
            .hosts
            .iter()
            .find(|host| host.identifier == identifier)
            .and_then(|host| host.host.clone().map(|url| (host.clone(), url)))
        else {
            return Ok(next.run(request).await);
        };
        let (host, base) = host;
        let path = request.path().trim_start_matches('/');
        let action = path.replacen(&config.route_path, "", 1);
        let rest = query.without("host");
        let url = if rest.is_empty() {
            format!("{}{action}", base.trim_end_matches('/'))
        } else {
            format!("{}{action}?{rest}", base.trim_end_matches('/'))
        };

        let uri = request.uri();
        let mut proxy = client::request(request.method().clone(), url)
            .header("X-Forwarded-Host", request.host())
            .header(
                "X-Forwarded-Port",
                uri.port_u16()
                    .unwrap_or(if request.is_secure() { 443 } else { 80 })
                    .to_string(),
            )
            .header("X-Forwarded-Proto", if request.is_secure() { "https" } else { "http" })
            .accept_json();
        for (name, value) in &host.headers {
            proxy = proxy.header(name, value);
        }
        if let Some(token) = &host.token {
            proxy = proxy.token(token);
        } else if let Some((username, password)) = &host.basic_auth {
            proxy = proxy.basic_auth(username, password);
        }
        if !host.verify_server_certificate {
            proxy = proxy.configure_transport(|transport| transport.danger_accept_invalid_certs(true));
        }
        let response = proxy.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
        let mut forwarded = Response::new(response.bytes().clone());
        *forwarded.status_mut() = response.status();
        if let Some(content_type) = response
            .header("content-type")
            .and_then(|value| http::HeaderValue::from_str(value).ok())
        {
            forwarded.headers_mut().insert(http::header::CONTENT_TYPE, content_type);
        }
        Ok(forwarded)
    }
}

/// The query string as PHP reads it: `key=value`, and lists as `key[]=a&key[]=b`.
struct QueryString(Vec<(String, String)>);

impl QueryString {
    fn from(request: &Request) -> Self {
        let raw = request.uri().query().unwrap_or_default();
        Self(form_urlencoded::parse(raw.as_bytes()).into_owned().collect())
    }

    fn string(&self, key: &str) -> Option<String> {
        self.0
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    fn list(&self, key: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(name, _)| {
                name.strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with('[') && rest.ends_with(']'))
            })
            .map(|(_, value)| value.clone())
            .collect()
    }

    fn boolean(&self, key: &str) -> bool {
        matches!(
            self.string(key).as_deref().map(str::to_lowercase).as_deref(),
            Some("1" | "true" | "on" | "yes")
        )
    }

    fn without(&self, key: &str) -> String {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (name, value) in self.0.iter().filter(|(name, _)| name != key) {
            serializer.append_pair(name, value);
        }
        serializer.finish()
    }
}

fn json_response(value: &Value) -> Response {
    let mut response = Response::new(value.to_string());
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

fn success() -> Response {
    json_response(&json!({ "success": true }))
}

fn direction(query: &QueryString) -> SortingOrder {
    if query.string("direction").as_deref() == Some("asc") {
        SortingOrder::Ascending
    } else {
        SortingOrder::Descending
    }
}

fn format_datetime(timestamp: Option<laravel::time::Timestamp>, config: &LogViewerConfig, format: &str) -> Value {
    timestamp.map_or(Value::Null, |timestamp| {
        Value::String(php_date(timestamp, &config.time_zone(), format))
    })
}

/// `LogFileResource`.
async fn file_resource(file: &LogFile, request: &Parts, gates: &Gates) -> Value {
    json!({
        "type": { "value": file.log_type.value, "name": file.log_type.name },
        "identifier": file.identifier,
        "sub_folder": file.sub_folder,
        "sub_folder_identifier": file.sub_folder_identifier(),
        "path": file.path,
        "name": file.name,
        "size": file.size(),
        "size_in_mb": file.size_in_mb(),
        "size_formatted": file.size_formatted(),
        "download_url": laravel::url::route(download_file, file.identifier.clone()).unwrap_or_default(),
        "earliest_timestamp": file.earliest_timestamp(),
        "latest_timestamp": file.latest_timestamp(),
        "can_download": gates.can_download_file(request, file).await,
        "can_delete": gates.can_delete_file(request, file).await,
        "loading": false,
        "selected_for_deletion": false,
    })
}

/// `LogFolderResource`.
async fn folder_resource(folder: &LogFolder, request: &Parts, gates: &Gates) -> Value {
    let mut files = Vec::new();
    for file in &folder.files {
        files.push(file_resource(file, request, gates).await);
    }
    json!({
        "identifier": folder.identifier,
        "path": folder.path,
        "clean_path": folder.clean_path(),
        "is_root": folder.is_root(),
        "earliest_timestamp": folder.earliest_timestamp(),
        "latest_timestamp": folder.latest_timestamp(),
        "download_url": laravel::url::route(download_folder, folder.identifier.clone()).unwrap_or_default(),
        "files": files,
        "can_download": gates.can_download_folder(request, folder).await,
        "can_delete": gates.can_delete_folder(request, folder).await,
        "loading": false,
    })
}

/// `LevelCountResource`.
fn level_count_resource(count: &LevelCount) -> Value {
    json!({
        "level": count.level,
        "level_name": count.name,
        "level_class": count.class,
        "count": count.count,
        "selected": count.selected,
    })
}

/// `LogResource`.
fn log_resource(log: &Log, config: &LogViewerConfig, exclude_full_text: bool) -> Value {
    let levels = log.log_type.levels;
    let mut url = form_urlencoded::Serializer::new(String::new());
    url.append_pair("file", &log.file_identifier)
        .append_pair("query", &format!("log-index:{}", log.index));
    let mut data = json!({
        "index": log.index,
        "file_identifier": log.file_identifier,
        "file_position": log.file_position,
        "level": log.level,
        "level_name": levels.name(&log.level),
        "level_class": levels.class(&log.level),
        "datetime": format_datetime(log.datetime, config, &config.datetime_format),
        "time": format_datetime(log.datetime, config, "H:i:s"),
        "message": log.message,
        "context": log.context,
        "extra": if log.extra.is_empty() { Value::Array(Vec::new()) } else { Value::Object(log.extra.clone()) },
        "url": laravel::url::to(&format!("/{}?{}", config.route_path.trim_matches('/'), url.finish())),
    });
    if !exclude_full_text {
        data["full_text"] = Value::String(log.text.clone());
    }
    data
}

/// `GET {route_path}/api/hosts`: `HostsController::index()`.
async fn hosts() -> laravel::Result<Response> {
    Ok(json_response(&hosts_json(&config::current())))
}

/// `LogViewerHostResource::collection(LogViewer::getHosts())`.
fn hosts_json(config: &LogViewerConfig) -> Value {
    Value::Array(
        config
            .hosts
            .iter()
            .map(|host| {
                let headers: Map<String, Value> = host
                    .headers
                    .iter()
                    .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                    .collect();
                let auth = match (&host.token, &host.basic_auth) {
                    (Some(token), _) => json!({ "token": token }),
                    (None, Some((username, password))) => json!({ "username": username, "password": password }),
                    (None, None) => json!([]),
                };
                json!({
                    "identifier": host.identifier,
                    "name": host.name,
                    "host": host.host,
                    "headers": if headers.is_empty() { json!([]) } else { Value::Object(headers) },
                    "auth": auth,
                    "is_remote": host.is_remote(),
                })
            })
            .collect(),
    )
}

/// `GET {route_path}/api/folders`: `FoldersController::index()`.
async fn folders_index(request: Request) -> laravel::Result<Response> {
    let (request, parts) = head(request);
    let config = config::current();
    let gates = gates().await;
    let query = QueryString::from(&request);
    let mut folders = files::folders(&config);
    files::sort_folders(&mut folders, config.folder_sorting_method, config.folder_sorting_order);
    let order = direction(&query);
    for folder in &mut folders {
        files::sort_files(&mut folder.files, config.file_sorting_method, order);
    }
    let mut body = Vec::new();
    for folder in &folders {
        body.push(folder_resource(folder, &parts, &gates).await);
    }
    Ok(json_response(&Value::Array(body)))
}

/// `GET {route_path}/api/folders/{folder}/download/request`: `FoldersController::requestDownload()`.
async fn folders_request_download(Params(identifier): Params<String>, request: Request) -> laravel::Result<Response> {
    let (_, parts) = head(request);
    let folder = files::folder(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    if !gates().await.can_download_folder(&parts, &folder).await {
        return Err(laravel::abort(403));
    }
    let url = laravel::url::temporary_signed_route(download_folder, 30.minutes(), identifier)?;
    Ok(json_response(&json!({ "url": url })))
}

/// `GET {route_path}/api/folders/{folder}/download`: `FoldersController::download()`, a ZIP of
/// the files the request may download.
async fn download_folder(Params(identifier): Params<String>, request: Request) -> laravel::Result<Response> {
    let (_, parts) = head(request);
    let folder = files::folder(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    let gates = gates().await;
    let name = folder.download_file_name();
    let path = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let zip_file = std::fs::File::create(&path)?;
        let mut zip = zip::ZipWriter::new(zip_file);
        let options = zip::write::SimpleFileOptions::default();
        for file in &folder.files {
            if gates.can_download_file(&parts, file).await {
                zip.start_file(file.name.clone(), options)
                    .map_err(|error| laravel::Error::msg(error.to_string()))?;
                let mut source = std::fs::File::open(&file.path)?;
                std::io::copy(&mut source, &mut zip)?;
            }
        }
        zip.finish()
            .map_err(|error| laravel::Error::msg(format!("Could not save Zip file: {error}")))?;
    }
    Ok(File::download(path).name(name).delete_after_send().into_response())
}

/// `POST {route_path}/api/folders/{folder}/clear-cache`: `FoldersController::clearCache()`.
async fn folders_clear_cache(Params(identifier): Params<String>) -> laravel::Result<Response> {
    let folder = files::folder(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    for file in &folder.files {
        file.clear_cache();
    }
    Ok(success())
}

/// `DELETE {route_path}/api/folders/{folder}`: `FoldersController::delete()`.
async fn folders_delete(Params(identifier): Params<String>, request: Request) -> laravel::Result<Response> {
    let (_, parts) = head(request);
    let Some(folder) = files::folder(&config::current(), &identifier) else {
        return Ok(success());
    };
    let gates = gates().await;
    if !gates.can_delete_folder(&parts, &folder).await {
        return Err(laravel::abort(403));
    }
    for file in &folder.files {
        if gates.can_delete_file(&parts, file).await {
            file.delete()?;
        }
    }
    Ok(success())
}

/// `GET {route_path}/api/files`: `FilesController::index()`.
async fn files_index(request: Request) -> laravel::Result<Response> {
    let (request, parts) = head(request);
    let config = config::current();
    let gates = gates().await;
    let mut files = files::files(&config);
    files::sort_files(
        &mut files,
        config.file_sorting_method,
        direction(&QueryString::from(&request)),
    );
    let mut body = Vec::new();
    for file in &files {
        body.push(file_resource(file, &parts, &gates).await);
    }
    Ok(json_response(&Value::Array(body)))
}

/// `GET {route_path}/api/files/{file}/download/request`: `FilesController::requestDownload()`.
async fn files_request_download(Params(identifier): Params<String>, request: Request) -> laravel::Result<Response> {
    let (_, parts) = head(request);
    let file = files::file(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    if !gates().await.can_download_file(&parts, &file).await {
        return Err(laravel::abort(403));
    }
    let url = laravel::url::temporary_signed_route(download_file, 1.minute(), identifier)?;
    Ok(json_response(&json!({ "url": url })))
}

/// `GET {route_path}/api/files/{file}/download`: `FilesController::download()`.
async fn download_file(Params(identifier): Params<String>) -> laravel::Result<Response> {
    let file = files::file(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    Ok(File::download(file.path).name(file.name).into_response())
}

/// `POST {route_path}/api/files/{file}/clear-cache`: `FilesController::clearCache()`.
async fn files_clear_cache(Params(identifier): Params<String>) -> laravel::Result<Response> {
    let file = files::file(&config::current(), &identifier).ok_or_else(|| laravel::abort(404))?;
    file.clear_cache();
    Ok(success())
}

/// `POST {route_path}/api/clear-cache-all`: `FilesController::clearCacheAll()`.
async fn clear_cache_all() -> laravel::Result<Response> {
    for file in files::files(&config::current()) {
        file.clear_cache();
    }
    Ok(success())
}

/// `DELETE {route_path}/api/files/{file}`: `FilesController::delete()`.
async fn files_delete(Params(identifier): Params<String>, request: Request) -> laravel::Result<Response> {
    let (_, parts) = head(request);
    let Some(file) = files::file(&config::current(), &identifier) else {
        return Ok(success());
    };
    if !gates().await.can_delete_file(&parts, &file).await {
        return Err(laravel::abort(403));
    }
    file.delete()?;
    Ok(success())
}

/// `POST {route_path}/api/delete-multiple-files`: `FilesController::deleteMultipleFiles()`.
async fn delete_multiple_files(request: Request) -> laravel::Result<Response> {
    let (request, parts) = head(request);
    let input: Map<String, Value> = request.parse().unwrap_or_default();
    let config = config::current();
    let gates = gates().await;
    let identifiers: Vec<String> = input
        .get("files")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter_map(|file| file.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    for identifier in identifiers {
        let Some(file) = files::file(&config, &identifier) else {
            continue;
        };
        if gates.can_delete_file(&parts, &file).await {
            file.delete()?;
        }
    }
    Ok(success())
}

/// A page of logs: `LengthAwarePaginator`.
struct Page {
    current: usize,
    per_page: usize,
    total: usize,
    count: usize,
}

impl Page {
    fn last_page(&self) -> usize {
        self.total.div_ceil(self.per_page.max(1)).max(1)
    }

    fn url(&self, path: &str, page: usize) -> String {
        format!("{path}?page={}", page.max(1))
    }

    /// `UrlWindow::make()` and `linkCollection()`.
    fn links(&self, path: &str, on_each_side: usize) -> Vec<Value> {
        let last = self.last_page();
        let range = |from: usize, to: usize| -> Vec<usize> { (from..=to).collect() };
        let elements: Vec<Option<Vec<usize>>> = if last < on_each_side * 2 + 8 {
            vec![Some(range(1, last))]
        } else {
            let window = on_each_side + 4;
            let start = range(1, 2);
            let finish = range(last - 1, last);
            if self.current <= window {
                vec![Some(range(1, window + on_each_side)), None, Some(finish)]
            } else if self.current > last - window {
                vec![
                    Some(start),
                    None,
                    Some(range(
                        last - (window + (on_each_side.max(1) - 1)) + usize::from(on_each_side == 0),
                        last,
                    )),
                ]
            } else {
                vec![
                    Some(start),
                    None,
                    Some(range(self.current - on_each_side, self.current + on_each_side)),
                    None,
                    Some(finish),
                ]
            }
        };
        let mut links = vec![json!({
            "url": self.previous_url(path),
            "label": "&laquo; Previous",
            "active": false,
        })];
        for element in elements {
            match element {
                None => links.push(json!({ "url": null, "label": "...", "active": false })),
                Some(pages) => {
                    for page in pages {
                        links.push(json!({
                            "url": self.url(path, page),
                            "label": page.to_string(),
                            "active": page == self.current,
                        }));
                    }
                }
            }
        }
        links.push(json!({ "url": self.next_url(path), "label": "Next &raquo;", "active": false }));
        links
    }

    fn previous_url(&self, path: &str) -> Value {
        if self.current > 1 {
            Value::String(self.url(path, self.current - 1))
        } else {
            Value::Null
        }
    }

    fn next_url(&self, path: &str) -> Value {
        if self.current < self.last_page() {
            Value::String(self.url(path, self.current + 1))
        } else {
            Value::Null
        }
    }

    fn json(&self, path: &str) -> Value {
        let from = (self.count > 0).then(|| (self.current - 1) * self.per_page + 1);
        json!({
            "current_page": self.current,
            "first_page_url": self.url(path, 1),
            "from": from,
            "last_page": self.last_page(),
            "last_page_url": self.url(path, self.last_page()),
            "links": self.links(path, 3),
            "links_short": self.links(path, 0),
            "next_page_url": self.next_url(path),
            "path": path,
            "per_page": self.per_page,
            "prev_page_url": self.previous_url(path),
            "to": from.map(|from| from + self.count - 1),
            "total": self.total,
        })
    }
}

enum Reader {
    One(Box<FileReader>),
    Many(MultipleReader),
}

impl Reader {
    fn total(&self) -> usize {
        match self {
            Self::One(reader) => reader.total(),
            Self::Many(reader) => reader.total(),
        }
    }

    fn get(&self, skip: usize, limit: usize, options: &ParseOptions) -> Vec<Log> {
        match self {
            Self::One(reader) => reader.get(skip, limit, options),
            Self::Many(reader) => reader.get(skip, limit, options),
        }
    }
}

/// `GET {route_path}/api/logs`: `LogsController::index()`.
async fn logs(request: Request) -> laravel::Result<Response> {
    let (request, parts) = head(request);
    let started = Instant::now();
    let config = config::current();
    let query = QueryString::from(&request);
    let file_identifier = query.string("file").unwrap_or_default();
    let search_text = query.string("query").unwrap_or_default();
    let descending = query.string("direction").as_deref().unwrap_or("desc") == "desc";
    let excluded_levels = query.list("exclude_levels");
    let excluded_types = query.list("exclude_file_types");
    let per_page = query
        .string("per_page")
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(25);
    let mut page = query
        .string("page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let options = ParseOptions {
        strip_extracted_context: config.strip_extracted_context,
        shorter_stack_traces: query.boolean("shorter_stack_traces"),
        stack_trace_excludes: config.shorter_stack_trace_excludes.clone(),
        max_log_size: config.max_log_size,
    };
    let path = request.url();
    let gates = gates().await;

    let file = files::file(&config, &file_identifier);
    let mut file_json = Value::Null;
    let mut columns = Value::Null;
    let mut level_counts = Vec::new();
    let mut logs = Vec::new();
    let mut pagination = Value::Null;
    let mut expand_automatically = false;
    let mut has_more_results = false;
    let mut percent_scanned = 0;

    let reader = match (&file, Search::new(&search_text)) {
        (_, Err(_)) => None,
        (Some(file), Ok(search)) => {
            file_json = file_resource(file, &parts, &gates).await;
            columns = file.log_type.columns();
            if search.only_index().is_some() {
                expand_automatically = true;
            }
            Some((
                Reader::One(Box::new(
                    FileReader::new(file.clone(), search)
                        .except_levels(excluded_levels.clone())
                        .reverse(descending),
                )),
                search_text.clone(),
            ))
        }
        (None, Ok(search)) if !search_text.is_empty() => {
            let files: Vec<LogFile> = files::files(&config)
                .into_iter()
                .filter(|file| !excluded_types.iter().any(|kind| kind == file.log_type.value))
                .collect();
            columns = LogType::default_columns();
            Some((
                Reader::Many(MultipleReader::new(files, &search, &excluded_levels, descending)),
                search_text.clone(),
            ))
        }
        (None, Ok(_)) => None,
    };

    if let Some((reader, search_text)) = reader {
        let deadline = index::scan_deadline();
        match &reader {
            Reader::One(one) => one.scan(config.lazy_scan_chunk_size(), deadline),
            Reader::Many(many) => many.scan(config.lazy_scan_chunk_size(), deadline),
        }
        let single = match (
            &reader,
            Search::new(&search_text).ok().and_then(|search| search.only_index()),
        ) {
            (Reader::One(one), Some(wanted)) => one.log_at_index(wanted, &options),
            _ => None,
        };
        let (found, total) = match single {
            Some(log) => (vec![log], 1),
            None => {
                let total = reader.total();
                let last_page = total.div_ceil(per_page).max(1);
                if last_page < page {
                    page = last_page;
                }
                (reader.get((page - 1) * per_page, per_page, &options), total)
            }
        };
        let counts = match &reader {
            Reader::One(one) => one.level_counts(),
            Reader::Many(many) => many.level_counts(),
        };
        level_counts = counts.iter().map(level_count_resource).collect();
        let exclude_full_text = query.boolean("exclude_full_text");
        logs = found
            .iter()
            .map(|log| log_resource(log, &config, exclude_full_text))
            .collect();
        pagination = Page {
            current: page,
            per_page,
            total,
            count: found.len(),
        }
        .json(&path);
        (has_more_results, percent_scanned) = match &reader {
            Reader::One(one) => (one.requires_scan(), one.percent_scanned()),
            Reader::Many(many) => (many.requires_scan(), many.percent_scanned()),
        };
    }

    Ok(json_response(&json!({
        "file": file_json,
        "levelCounts": level_counts,
        "logs": logs,
        "columns": columns,
        "pagination": pagination,
        "expandAutomatically": expand_automatically,
        "cacheRecentlyCleared": false,
        "hasMoreResults": has_more_results,
        "percentScanned": percent_scanned,
        "performance": {
            "memoryUsage": format!("{:.2} MB", peak_memory_mb()),
            "requestTime": format!("{}ms", started.elapsed().as_millis()),
            "version": env!("CARGO_PKG_VERSION"),
        },
    })))
}

/// `memory_get_peak_usage(true)`: the process's peak resident memory, where Linux reports it.
fn peak_memory_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("VmHWM:"))
                .and_then(|value| value.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
        })
        .map_or(0.0, |kilobytes| kilobytes / 1024.0)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

/// `GET {route_path}/{view?}`: `IndexController`, the UI with its assets inlined.
async fn index_page() -> laravel::Result<Response> {
    let config = config::current();
    if config.api_only {
        return Err(laravel::abort(404));
    }
    let app_name = laravel::config().app.name.clone();
    let variables = json!({
        "headers": {},
        "assets_outdated": false,
        "version": env!("CARGO_PKG_VERSION"),
        "app_name": app_name,
        "path": config.route_path,
        "back_to_system_url": config.back_to_system_url,
        "back_to_system_label": config.back_to_system_label,
        "files_sort_by_time": config.file_sorting_method == SortingMethod::ModifiedTime,
        "max_log_size_formatted": bytes_for_humans(config.max_log_size as u64),
        "show_support_link": config.show_support_link,
        "supports_hosts": true,
        "hosts": hosts_json(&config),
        "per_page_options": config.per_page_options,
        "defaults": {
            "use_local_storage": config.use_local_storage,
            "log_sorting_order": config.log_sorting_order,
            "per_page": config.per_page,
            "theme": config.theme,
            "shorter_stack_traces": config.shorter_stack_traces,
        },
        "root_folder_prefix": config.root_folder_prefix,
    });
    let title = if app_name.is_empty() {
        "Log Viewer".to_owned()
    } else {
        format!("Log Viewer - {}", escape(&app_name))
    };
    // ` nonce="..."` on the page's `<style>` and `<script>` tags when the request has a CSP nonce.
    let nonce = laravel::view::csp_nonce()
        .map(|nonce| format!(" nonce=\"{}\"", escape(&nonce)))
        .unwrap_or_default();
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en" class="h-full">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, user-scalable=no, initial-scale=1.0, maximum-scale=1.0, minimum-scale=1.0">
    <meta http-equiv="X-UA-Compatible" content="ie=edge">
    <meta name="csrf-token" content="{csrf}">
    <link rel="shortcut icon" href="data:image/png;base64,{favicon}">
    <title>{title}</title>
    <style{nonce}>{css}</style>
</head>
<body class="h-full px-3 lg:px-5 bg-gray-100 dark:bg-gray-900">
<div id="log-viewer" class="flex h-full max-h-screen max-w-full">
    <router-view></router-view>
</div>
<script{nonce}>
    window.LogViewer = {variables};
</script>
<script{nonce}>{js}</script>
</body>
</html>
"#,
        csrf = escape(&laravel::session::csrf_token().unwrap_or_default()),
        favicon = *FAVICON_BASE64,
        css = include_str!("../resources/dist/app.css"),
        variables = variables.to_string().replace("</", "<\\/"),
        js = include_str!("../resources/dist/app.js"),
    );
    let mut response = Response::new(html);
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    Ok(response)
}

static FAVICON_BASE64: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| base64_encode(include_bytes!("../resources/dist/img/log-viewer-32.png")));

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        for position in 0..4 {
            if position <= chunk.len() {
                out.push(ALPHABET[((triple >> (18 - position * 6)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn group<'a>(router: &'a mut Router, prefix: &str, domain: Option<&str>) -> RouteGroup<'a> {
    match domain {
        Some(domain) => router.domain(domain).prefix(prefix),
        None => router.prefix(prefix),
    }
}

/// Registers the API under `{route_path}/api` and the UI under `{route_path}`, as
/// `LogViewerServiceProvider::registerRoutes()` does.
pub(crate) fn routes(
    router: &mut Router,
    config: &LogViewerConfig,
    middleware: &[GroupMiddleware],
    api_middleware: &[GroupMiddleware],
) {
    let path = config.route_path.trim_matches('/');
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    };
    let domain = config.route_domain.as_deref();

    let mut api = group(router, &format!("{prefix}/api"), domain);
    for add in api_middleware {
        api = add(api);
    }
    api.middleware(AuthorizeLogViewer).group(|route| {
        route.get("/hosts", hosts);
        route.middleware(ForwardRequestToHost).group(|route| {
            route.get("/folders", folders_index);
            route.get("/folders/{folder}/download/request", folders_request_download);
            route.post("/folders/{folder}/clear-cache", folders_clear_cache);
            route.delete("/folders/{folder}", folders_delete);

            route.get("/files", files_index);
            route.get("/files/{file}/download/request", files_request_download);
            route.post("/files/{file}/clear-cache", files_clear_cache);
            route.delete("/files/{file}", files_delete);

            route.post("/clear-cache-all", clear_cache_all);
            route.post("/delete-multiple-files", delete_multiple_files);

            route.get("/logs", logs);
        });
        route
            .get("/folders/{folder}/download", download_folder)
            .middleware(laravel::http::middleware::ValidateSignature);
        route
            .get("/files/{file}/download", download_file)
            .middleware(laravel::http::middleware::ValidateSignature);
    });

    let mut web = group(router, &prefix, domain);
    for add in middleware {
        web = add(web);
    }
    web.middleware(AuthorizeLogViewer).group(|route| {
        route.get("/", index_page);
        route.get("/{*view}", index_page);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_encode(b"M"), "TQ==");
    }

    #[test]
    fn builds_the_pagination_window() {
        let page = Page {
            current: 1,
            per_page: 10,
            total: 35,
            count: 10,
        };
        let value = page.json("http://localhost/log-viewer/api/logs");
        assert_eq!(value["last_page"], 4);
        assert_eq!(value["from"], 1);
        assert_eq!(value["to"], 10);
        assert_eq!(value["links"].as_array().unwrap().len(), 6);
        assert_eq!(value["prev_page_url"], Value::Null);
        assert_eq!(value["next_page_url"], "http://localhost/log-viewer/api/logs?page=2");

        let many = Page {
            current: 10,
            per_page: 10,
            total: 500,
            count: 10,
        };
        let labels: Vec<String> = many.links("p", 3)[1..]
            .iter()
            .map(|link| link["label"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            labels,
            [
                "1",
                "2",
                "...",
                "7",
                "8",
                "9",
                "10",
                "11",
                "12",
                "13",
                "...",
                "49",
                "50",
                "Next &raquo;"
            ]
        );
    }
}
