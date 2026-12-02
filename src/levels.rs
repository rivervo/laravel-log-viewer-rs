//! Log levels: `LaravelLogLevel`, `HttpStatusCodeLevel`, `NginxStatusLevel`, the levels of
//! Laravel Rust's `tracing` logs, and `LevelClass`.

/// Which set of levels a log type uses: the `$levelClass` of a log class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelKind {
    /// `LaravelLogLevel`: `DEBUG` to `EMERGENCY`.
    Laravel,
    /// The `tracing` levels Laravel Rust writes: `TRACE`, `DEBUG`, `INFO`, `WARN` and `ERROR`.
    Tracing,
    /// `HttpStatusCodeLevel`: a response status.
    HttpStatus,
    /// `NginxStatusLevel`: `debug` to `emerg`.
    Nginx,
}

impl LevelKind {
    /// `getName()`.
    #[must_use]
    pub fn name(self, value: &str) -> String {
        match self {
            Self::Laravel | Self::Tracing if value.is_empty() => "None".to_owned(),
            Self::Laravel | Self::Tracing => capitalize(&value.to_lowercase()),
            Self::HttpStatus => value.to_owned(),
            Self::Nginx => match value {
                "warn" => "Warning".to_owned(),
                "crit" => "Critical".to_owned(),
                "emerg" => "Emergency".to_owned(),
                other => capitalize(other),
            },
        }
    }

    /// `getClass()`: `success`, `notice`, `info`, `warning`, `danger` or `none`.
    #[must_use]
    pub fn class(self, value: &str) -> &'static str {
        match self {
            Self::Laravel => match value {
                "DEBUG" | "INFO" => "info",
                "NOTICE" => "notice",
                "WARNING" => "warning",
                "ERROR" | "CRITICAL" | "ALERT" | "EMERGENCY" => "danger",
                _ => "none",
            },
            Self::Tracing => match value.to_uppercase().as_str() {
                "TRACE" | "DEBUG" | "INFO" => "info",
                "WARN" | "WARNING" => "warning",
                "ERROR" => "danger",
                _ => "none",
            },
            Self::HttpStatus => match value.parse::<i64>().unwrap_or(0) {
                code if code < 250 => "notice",
                code if code < 300 => "success",
                code if code < 400 => "info",
                code if code < 500 => "warning",
                code if code < 600 => "danger",
                _ => "none",
            },
            Self::Nginx => match value {
                "debug" | "info" | "notice" => "info",
                "warn" => "warning",
                "error" | "crit" | "alert" | "emerg" => "danger",
                _ => "none",
            },
        }
    }
}

fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default()
}

/// The values of `LaravelLogLevel`, without `None`.
pub(crate) const LARAVEL_LEVELS: [&str; 8] = [
    "DEBUG",
    "INFO",
    "NOTICE",
    "WARNING",
    "ERROR",
    "CRITICAL",
    "ALERT",
    "EMERGENCY",
];
