//! The package's settings: `config/log-viewer.php`.

use laravel::config::Section;
use serde::{Deserialize, Serialize};

/// A file pattern of `include_files` or `exclude_files`, with an optional alias that renames and
/// groups the matching files into one folder in the UI: `'/var/log/nginx/*' => 'Nginx'`.
///
/// Patterns are globs. A relative pattern is relative to the logs folder, and `**` matches any
/// number of folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePattern {
    /// The glob, such as `*.log` or `/var/log/nginx/*`.
    pub pattern: String,
    /// The folder name the files are shown under, such as `Nginx`.
    pub alias: Option<String>,
}

impl FilePattern {
    /// A pattern without an alias: `'*.log'`.
    #[must_use]
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            alias: None,
        }
    }

    /// A pattern whose files are grouped under `alias`: `'/var/log/nginx/*' => 'Nginx'`.
    #[must_use]
    pub fn aliased(pattern: impl Into<String>, alias: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            alias: Some(alias.into()),
        }
    }
}

impl From<&str> for FilePattern {
    fn from(pattern: &str) -> Self {
        Self::new(pattern)
    }
}

/// A Log Viewer instance to show logs of: a key of `hosts`. A host without `host` is this
/// application; one with a `host` URL is a remote application that runs Log Viewer too.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// The key of the host in `hosts`, such as `local` or `staging`.
    pub identifier: String,
    /// The name shown in the host selector.
    pub name: String,
    /// The remote Log Viewer's URL, such as `https://staging.example.com/log-viewer`.
    pub host: Option<String>,
    /// Headers sent to the remote host: `headers`.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// A bearer token for the remote host: `auth.token`.
    pub token: Option<String>,
    /// HTTP basic auth for the remote host: `auth.username` and `auth.password`.
    pub basic_auth: Option<(String, String)>,
    /// Whether to verify the remote host's TLS certificate: `verify_server_certificate`.
    #[serde(default = "yes")]
    pub verify_server_certificate: bool,
}

fn yes() -> bool {
    true
}

impl HostConfig {
    /// This application, named `name`: `'local' => ['name' => ...]`.
    #[must_use]
    pub fn local(identifier: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            identifier: identifier.into(),
            name: name.into(),
            verify_server_certificate: true,
            ..Self::default()
        }
    }

    /// A remote Log Viewer at `url`, such as `https://staging.example.com/log-viewer`.
    #[must_use]
    pub fn remote(identifier: impl Into<String>, name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            host: Some(url.into()),
            ..Self::local(identifier, name)
        }
    }

    /// Whether the host is another application: `Host::isRemote()`.
    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.host.is_some()
    }
}

/// How folders and files are sorted: `SortingMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortingMethod {
    /// `Alphabetical`.
    Alphabetical,
    /// `ModifiedTime`.
    ModifiedTime,
}

/// A sorting direction: `SortingOrder`, `asc` or `desc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortingOrder {
    /// `asc`.
    #[serde(rename = "asc")]
    Ascending,
    /// `desc`.
    #[serde(rename = "desc")]
    Descending,
}

/// The UI's color scheme: `Theme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    /// `System`.
    System,
    /// `Light`.
    Light,
    /// `Dark`.
    Dark,
}

/// The package's settings: `config/log-viewer.php`, with the same environment variables and
/// defaults. Change them in your application's `with_config`:
///
/// ```ignore
/// use laravel_log_viewer::{FilePattern, LogViewerConfig};
///
/// Application::configure()
///     .with_config(|config, _| {
///         let log_viewer = config.section_mut::<LogViewerConfig>();
///         log_viewer.route_path = "logs".to_owned();
///         log_viewer.exclude_files.push(FilePattern::new("my_secret.log"));
///     })
/// ```
#[derive(Debug, Clone, Section)]
pub struct LogViewerConfig {
    /// Whether Log Viewer is reachable at all: `enabled`, `LOG_VIEWER_ENABLED`.
    #[env("LOG_VIEWER_ENABLED", default = true)]
    pub enabled: bool,

    /// Serve only the JSON API, without the UI: `api_only`, `LOG_VIEWER_API_ONLY`.
    #[env("LOG_VIEWER_API_ONLY", default = false)]
    pub api_only: bool,

    /// In production, refuse every request unless an authorization callback is set:
    /// `require_auth_in_production`.
    #[section(default = true)]
    pub require_auth_in_production: bool,

    /// The only domain Log Viewer answers on, or every domain when `None`: `route_domain`.
    pub route_domain: Option<String>,

    /// The path of the UI; the API lives under `{route_path}/api`: `route_path`.
    #[section(default = "log-viewer".to_owned())]
    pub route_path: String,

    /// The URL of the "back to" link, or no link when `None`. Defaults to `APP_URL`:
    /// `back_to_system_url`.
    pub back_to_system_url: Option<String>,

    /// The label of that link, or "Back to {APP_NAME}" when `None`: `back_to_system_label`.
    pub back_to_system_label: Option<String>,

    /// The time zone the UI shows times in, such as `Europe/Vilnius`; UTC when `None`:
    /// `timezone`.
    pub timezone: Option<String>,

    /// How times are shown, in PHP's `date()` format: `datetime_format`.
    #[section(default = "Y-m-d H:i:s".to_owned())]
    pub datetime_format: String,

    /// The hosts in the host selector: `hosts`. The provider adds this application as `local`,
    /// named after `APP_ENV`, when the list is empty.
    #[section(default = Vec::new())]
    pub hosts: Vec<HostConfig>,

    /// The log files to show, as globs relative to the logs folder or absolute: `include_files`.
    #[section(default = default_include_files())]
    pub include_files: Vec<FilePattern>,

    /// Files to hide, which takes precedence over `include_files`: `exclude_files`.
    #[section(default = Vec::new())]
    pub exclude_files: Vec<FilePattern>,

    /// Hide files whose format Log Viewer doesn't know: `hide_unknown_files`.
    #[section(default = true)]
    pub hide_unknown_files: bool,

    /// Stack trace lines containing any of these are folded by the "Shorter stack traces"
    /// option: `shorter_stack_trace_excludes`.
    #[section(default = ["/vendor/symfony/", "/vendor/laravel/framework/", "/vendor/barryvdh/laravel-debugbar/"].map(str::to_owned).to_vec())]
    pub shorter_stack_trace_excludes: Vec<String>,

    /// How many megabytes of a file one request indexes before the UI asks for more:
    /// `lazy_scan_chunk_size_in_mb`.
    #[section(default = 50)]
    pub lazy_scan_chunk_size_in_mb: u64,

    /// Remove the JSON context from a Laravel log's text once it's extracted:
    /// `strip_extracted_context`.
    #[section(default = true)]
    pub strip_extracted_context: bool,

    /// The page sizes the UI offers: `per_page_options`.
    #[section(default = vec![10, 25, 50, 100, 250, 500])]
    pub per_page_options: Vec<u32>,

    /// Keep the user's preferences in the browser's `localStorage`: `defaults.use_local_storage`.
    #[section(default = true)]
    pub use_local_storage: bool,

    /// How folders are sorted: `defaults.folder_sorting_method`.
    #[section(default = SortingMethod::ModifiedTime)]
    pub folder_sorting_method: SortingMethod,

    /// Which way folders are sorted: `defaults.folder_sorting_order`.
    #[section(default = SortingOrder::Descending)]
    pub folder_sorting_order: SortingOrder,

    /// How files are sorted in their folders: `defaults.file_sorting_method`.
    #[section(default = SortingMethod::ModifiedTime)]
    pub file_sorting_method: SortingMethod,

    /// Which way logs are sorted: `defaults.log_sorting_order`.
    #[section(default = SortingOrder::Descending)]
    pub log_sorting_order: SortingOrder,

    /// Logs per page, one of `per_page_options`: `defaults.per_page`.
    #[section(default = 25)]
    pub per_page: u32,

    /// The color scheme: `defaults.theme`.
    #[section(default = Theme::System)]
    pub theme: Theme,

    /// Whether "Shorter stack traces" starts on: `defaults.shorter_stack_traces`.
    #[section(default = false)]
    pub shorter_stack_traces: bool,

    /// Leave the server's IP out of file and folder identifiers, for load-balanced servers that
    /// share storage: `exclude_ip_from_identifiers`, `LOG_VIEWER_EXCLUDE_IP_FROM_IDENTIFIERS`.
    #[env("LOG_VIEWER_EXCLUDE_IP_FROM_IDENTIFIERS", default = false)]
    pub exclude_ip_from_identifiers: bool,

    /// The name the logs folder is shown under: `root_folder_prefix`.
    #[section(default = "root".to_owned())]
    pub root_folder_prefix: String,

    /// Show the link to support the original author: `show_support_link`.
    #[section(default = true)]
    pub show_support_link: bool,

    /// The most bytes of one log the UI shows: `LogViewer::setMaxLogSize()`, 128 KB.
    #[section(default = 131_072)]
    pub max_log_size: usize,
}

fn default_include_files() -> Vec<FilePattern> {
    vec![
        FilePattern::new("*.log"),
        FilePattern::new("**/*.log"),
        FilePattern::aliased("/var/log/httpd/*", "Apache"),
        FilePattern::aliased("/var/log/nginx/*", "Nginx"),
        FilePattern::new("/opt/homebrew/var/log/nginx/*"),
        FilePattern::new("/opt/homebrew/var/log/httpd/*"),
        FilePattern::new("/opt/homebrew/var/log/php-fpm.log"),
        FilePattern::new("/opt/homebrew/var/log/postgres*log"),
        FilePattern::new("/opt/homebrew/var/log/redis*log"),
        FilePattern::new("/opt/homebrew/var/log/supervisor*log"),
    ]
}

impl LogViewerConfig {
    /// `LogViewer::lazyScanChunkSize()`, in bytes.
    #[must_use]
    pub fn lazy_scan_chunk_size(&self) -> u64 {
        self.lazy_scan_chunk_size_in_mb * 1024 * 1024
    }

    /// `LogViewer::timezone()`.
    #[must_use]
    pub fn time_zone(&self) -> laravel::time::tz::TimeZone {
        self.timezone
            .as_deref()
            .and_then(|name| laravel::time::tz::TimeZone::get(name).ok())
            .unwrap_or(laravel::time::tz::TimeZone::UTC)
    }
}

/// The application's settings.
pub(crate) fn current() -> LogViewerConfig {
    laravel::config().get::<LogViewerConfig>().cloned().unwrap_or_default()
}
