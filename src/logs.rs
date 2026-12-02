//! Log types and how each one is recognised and parsed: `LogType`, `LogTypeRegistrar`, `Log`,
//! `LaravelLog`, `HttpAccessLog`, `HttpApacheErrorLog`, `HttpNginxErrorLog`, and the two formats
//! Laravel Rust's `daily` channel writes.

use std::sync::LazyLock;

use fancy_regex::Regex;
use laravel::time::{Timestamp, civil, fmt::strtime, tz::TimeZone};
use serde_json::{Map, Value, json};

use crate::levels::{LARAVEL_LEVELS, LevelKind};

/// A log format: `LogType`. The value is what the API calls the type, such as `laravel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogType {
    /// `LogType::$value`, such as `laravel` or `http_access`.
    pub value: &'static str,
    /// `LogType::name()`, such as `Laravel` or `HTTP Access`.
    pub name: &'static str,
    /// The levels the type's logs have.
    pub levels: LevelKind,
    columns: &'static [(&'static str, &'static str)],
}

const DEFAULT_COLUMNS: &[(&str, &str)] = &[("Datetime", "datetime"), ("Severity", "level"), ("Message", "message")];

impl LogType {
    /// Laravel Rust's `daily` channel in the `text` format: `LOG_FORMAT=text`.
    pub const LARAVEL_RUST: Self = Self {
        value: "laravel_rust",
        name: "Laravel Rust",
        levels: LevelKind::Tracing,
        columns: &[
            ("Severity", "level"),
            ("Datetime", "datetime"),
            ("Target", "extra.target"),
            ("Message", "message"),
        ],
    };
    /// Laravel Rust's `daily` channel in the `json` format: `LOG_FORMAT=json`.
    pub const LARAVEL_RUST_JSON: Self = Self {
        value: "laravel_rust_json",
        name: "Laravel Rust (JSON)",
        levels: LevelKind::Tracing,
        columns: &[
            ("Severity", "level"),
            ("Datetime", "datetime"),
            ("Target", "extra.target"),
            ("Message", "message"),
        ],
    };
    /// `LogType::LARAVEL`: PHP Laravel's Monolog lines, `[2026-01-01 00:00:00] production.ERROR: …`.
    pub const LARAVEL: Self = Self {
        value: "laravel",
        name: "Laravel",
        levels: LevelKind::Laravel,
        columns: &[
            ("Severity", "level"),
            ("Datetime", "datetime"),
            ("Env", "extra.environment"),
            ("Message", "message"),
        ],
    };
    /// `LogType::HTTP_ACCESS`: Apache's and Nginx's access logs.
    pub const HTTP_ACCESS: Self = Self {
        value: "http_access",
        name: "HTTP Access",
        levels: LevelKind::HttpStatus,
        columns: &[("Datetime", "datetime"), ("Status", "level"), ("Request", "message")],
    };
    /// `LogType::HTTP_ERROR_APACHE`.
    pub const HTTP_ERROR_APACHE: Self = Self {
        value: "http_error_apache",
        name: "HTTP Error (Apache)",
        levels: LevelKind::Laravel,
        columns: DEFAULT_COLUMNS,
    };
    /// `LogType::HTTP_ERROR_NGINX`.
    pub const HTTP_ERROR_NGINX: Self = Self {
        value: "http_error_nginx",
        name: "HTTP Error (Nginx)",
        levels: LevelKind::Nginx,
        columns: DEFAULT_COLUMNS,
    };
    /// `LogType::DEFAULT`: a file whose format isn't known.
    pub const UNKNOWN: Self = Self {
        value: "log",
        name: "Unknown",
        levels: LevelKind::Laravel,
        columns: DEFAULT_COLUMNS,
    };

    /// The known types, in the order a file's first line is tried against them. The Laravel Rust
    /// types come first, as `LogViewer::extend()` puts added types first.
    pub const ALL: [Self; 6] = [
        Self::LARAVEL_RUST,
        Self::LARAVEL_RUST_JSON,
        Self::LARAVEL,
        Self::HTTP_ACCESS,
        Self::HTTP_ERROR_APACHE,
        Self::HTTP_ERROR_NGINX,
    ];

    /// The type with this value.
    #[must_use]
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.value == value)
    }

    /// `LogType::isUnknown()`.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        self.value == Self::UNKNOWN.value
    }

    /// The columns the UI shows: `$columns` of the log class.
    #[must_use]
    pub fn columns(&self) -> Value {
        Value::Array(
            self.columns
                .iter()
                .map(|(label, path)| json!({ "label": label, "data_path": path }))
                .collect(),
        )
    }

    /// The columns of the base `Log` class, used when searching all files.
    #[must_use]
    pub fn default_columns() -> Value {
        Self::UNKNOWN.columns()
    }

    /// `LogTypeRegistrar::guessTypeFromFileName()`, for the types this port has.
    #[must_use]
    pub fn guess_from_file_name(name: &str) -> Option<Self> {
        let laravel = name == "laravel.log"
            || name
                .strip_prefix("laravel-")
                .and_then(|rest| rest.strip_suffix(".log"))
                .is_some_and(|middle| !middle.is_empty());
        if laravel {
            Some(Self::LARAVEL)
        } else if name.contains("access") {
            Some(Self::HTTP_ACCESS)
        } else {
            None
        }
    }

    /// `LogTypeRegistrar::guessTypeFromFirstLine()`.
    #[must_use]
    pub fn guess_from_line(line: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.matches(line).is_some())
    }

    /// `Log::matches()`: whether a line starts a log of this type, with the log's timestamp and
    /// level when it does.
    #[must_use]
    pub fn matches(&self, line: &str) -> Option<(Option<i64>, String)> {
        let (regex, datetime_key, level_key, parse): Matcher = match self.value {
            "laravel_rust" => (&RUST_TEXT, "datetime", "level", parse_offset),
            "laravel_rust_json" => (&RUST_JSON, "datetime", "level", parse_offset),
            "laravel" => (&LARAVEL, "datetime", "level", parse_loose),
            "http_access" => (&ACCESS, "datetime", "status_code", parse_access),
            "http_error_apache" => (&APACHE_ERROR, "datetime", "level", parse_apache),
            "http_error_nginx" => (&NGINX_ERROR, "datetime", "level", parse_nginx),
            _ => (&DEFAULT, "datetime", "level", parse_loose),
        };
        let captures = regex.captures(line).ok().flatten()?;
        let timestamp = match captures.name(datetime_key) {
            Some(datetime) => Some(parse(datetime.as_str())?.as_second()),
            None => None,
        };
        let level = captures.name(level_key).map_or("", |level| level.as_str()).to_owned();
        Some((timestamp, level))
    }
}

/// A type's pattern, its datetime and level groups, and how its datetime is read.
type Matcher = (
    &'static Regex,
    &'static str,
    &'static str,
    fn(&str) -> Option<Timestamp>,
);

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("a valid log pattern"));
    };
}

regex!(
    RUST_TEXT,
    r"^(?P<datetime>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2}))\s+(?P<level>TRACE|DEBUG|INFO|WARN|ERROR) (?P<message>.*)$"
);
regex!(
    RUST_JSON,
    r#"^\{"time":"(?P<datetime>[^"]+)","level":"(?P<level>[a-z]+)""#
);
regex!(
    RUST_TEXT_REST,
    r"^(?P<spans>(?:[A-Za-z_][\w.]*(?:\{.*?\})?:)*)\s*(?P<target>[A-Za-z_][\w]*(?:::[A-Za-z_][\w]*)*): (?P<message>.*)$"
);
regex!(DEFAULT, r"^(?P<datetime>[\d\-+ :]+) \[(?P<level>.+)\] (?P<message>.+)$");
regex!(
    LARAVEL,
    r"\[(?P<datetime>[^\]]+)\] (?P<environment>\S+)\.(?P<level>\S+): (?P<message>.*)"
);
static LARAVEL_FULL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?is)^\[(\d{{4}}-\d{{2}}-\d{{2}}[T ]\d{{2}}:\d{{2}}:\d{{2}}\.?(\d{{6}}([\+-]\d\d:\d\d)?)?)\](.*?(\w+)\.|.*?)({})?: ?(.*?)( in [/].*?:[0-9]+)?$",
        LARAVEL_LEVELS.join("|")
    ))
    .expect("a valid log pattern")
});
regex!(
    ACCESS,
    r#"(?P<ip>\S+) (?P<identity>\S+) (?P<remote_user>\S+) \[(?P<datetime>.+)\] "(?P<method>\S+) (?P<path>\S+) (?P<http_version>\S+)"( (?P<status_code>\S+))?( (?P<content_length>\S+))?( "(?P<referrer>[^"]*)")?( "(?P<user_agent>[^"]*)")?"#
);
regex!(
    APACHE_ERROR,
    r"\[(?<datetime>.*?)\]\s\[(?:(?<module>.*?):)?(?<level>.*?)\]\s\[pid\s(?<pid>\d*)\](?:\s\[client\s(?<client>.*?)\])?\s(?<message>.*)"
);
regex!(
    NGINX_ERROR,
    r#"(?ms)^(?P<datetime>[\d+/ :]+) \[(?P<level>.+?)\] .*?: (?P<errormessage>(?:(?!, client: |, server: |, request: |, upstream: |, host: |, referrer: ).)*(?:\n(?![\d/]|\z).*)*?)(?:, client: (?P<client>.+?))?(?:, server: (?P<server>.+?))?(?:, request: "?(?P<request>.+?)"?)?(?:, upstream: "?(?P<upstream>.+?)"?)?(?:, host: "?(?P<host>.+?)"?)?(?:, referrer: "?(?P<referrer>.+?)"?)?$"#
);

/// A moment with an offset, such as `2026-11-25T15:02:58.476885Z`.
fn parse_offset(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

/// `Carbon::parse()` for the formats Laravel writes: with an offset, or a local time read as UTC.
fn parse_loose(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    if let Ok(moment) = text.parse::<Timestamp>() {
        return Some(moment);
    }
    let local = text.parse::<civil::DateTime>().ok()?;
    local
        .to_zoned_datetime(TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}

/// `d/M/Y:H:i:s O`, such as `10/Oct/2000:13:55:36 -0700`.
fn parse_access(text: &str) -> Option<Timestamp> {
    strtime::parse("%d/%b/%Y:%H:%M:%S %z", text).ok()?.to_timestamp().ok()
}

/// `D M d H:i:s.u Y`, such as `Wed Oct 11 14:32:52.123456 2000`, read as UTC.
fn parse_apache(text: &str) -> Option<Timestamp> {
    let local = strtime::parse("%a %b %d %H:%M:%S.%f %Y", text)
        .ok()?
        .to_datetime()
        .ok()?;
    local
        .to_zoned_datetime(TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}

/// `Y/m/d H:i:s`, such as `2026/01/01 10:00:00`, read as UTC.
fn parse_nginx(text: &str) -> Option<Timestamp> {
    let local = strtime::parse("%Y/%m/%d %H:%M:%S", text.trim())
        .ok()?
        .to_datetime()
        .ok()?;
    local
        .to_zoned_datetime(TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}

/// One log entry: `Log` and its subclasses.
#[derive(Debug, Clone)]
pub struct Log {
    /// The log's type.
    pub log_type: LogType,
    /// The log's number in its file, from 0: `$index`.
    pub index: usize,
    /// `$fileIdentifier`.
    pub file_identifier: String,
    /// The byte the log starts at: `$filePosition`.
    pub file_position: u64,
    /// The level as written, such as `ERROR`, `warn` or `404`: `$level`.
    pub level: String,
    /// `$datetime`.
    pub datetime: Option<Timestamp>,
    /// `$message`.
    pub message: String,
    /// `$context`.
    pub context: Value,
    /// `$extra`.
    pub extra: Map<String, Value>,
    /// The full text: `getOriginalText()`.
    pub text: String,
}

/// What parsing depends on besides the text: config and the request's options.
#[derive(Debug, Clone)]
pub struct ParseOptions {
    /// `strip_extracted_context`.
    pub strip_extracted_context: bool,
    /// The request's `shorter_stack_traces`.
    pub shorter_stack_traces: bool,
    /// `shorter_stack_trace_excludes`.
    pub stack_trace_excludes: Vec<String>,
    /// `LogViewer::maxLogSize()`.
    pub max_log_size: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            strip_extracted_context: true,
            shorter_stack_traces: false,
            stack_trace_excludes: Vec::new(),
            max_log_size: 131_072,
        }
    }
}

impl Log {
    /// Parses a log's text: `new $logClass($text, $fileIdentifier, $filePosition, $index)`.
    #[must_use]
    pub fn parse(
        log_type: LogType,
        text: &str,
        file_identifier: &str,
        file_position: u64,
        index: usize,
        options: &ParseOptions,
    ) -> Self {
        let mut log = Self {
            log_type,
            index,
            file_identifier: file_identifier.to_owned(),
            file_position,
            level: String::new(),
            datetime: None,
            message: String::new(),
            context: Value::Array(Vec::new()),
            extra: Map::new(),
            text: text.trim_end().to_owned(),
        };
        match log_type.value {
            "laravel" => log.parse_laravel(options),
            "laravel_rust" => log.parse_rust_text(),
            "laravel_rust_json" => log.parse_rust_json(),
            "http_access" => log.parse_access(),
            "http_error_apache" => log.parse_apache(),
            "http_error_nginx" => log.parse_nginx(),
            _ => log.parse_default(),
        }
        log
    }

    fn parse_default(&mut self) {
        if let Ok(Some(captures)) = DEFAULT.captures(&self.text) {
            self.datetime = captures.name("datetime").and_then(|value| parse_loose(value.as_str()));
            self.level = captures.name("level").map_or("", |value| value.as_str()).to_owned();
            self.message = captures
                .name("message")
                .map_or("", |value| value.as_str())
                .trim()
                .to_owned();
        }
    }

    /// `LaravelLog::parseText()`.
    fn parse_laravel(&mut self, options: &ParseOptions) {
        self.text = self.text.trim_end_matches(['\t', '\n', '\r']).to_owned();
        let length = self.text.len();
        self.extract_contexts(options.strip_extracted_context);
        self.extra.insert("log_size".into(), json!(length));
        self.extra.insert(
            "log_size_formatted".into(),
            json!(crate::utils::bytes_for_humans(length as u64)),
        );

        // `Str::finish($this->text, "\n")`
        let full = if self.text.ends_with('\n') {
            self.text.clone()
        } else {
            format!("{}\n", self.text)
        };
        let (first_line, the_rest) = full.split_once('\n').unwrap_or((&full, ""));
        // A huge first line is matched by its first 1000 characters only.
        let split_at = first_line
            .char_indices()
            .nth(1000)
            .map_or(first_line.len(), |(at, _)| at);
        let (head, tail) = first_line.split_at(split_at);

        let Ok(Some(captures)) = LARAVEL_FULL.captures(head) else {
            self.message = first_line.trim().to_owned();
            return;
        };
        let group = |number: usize| captures.get(number).map_or("", |value| value.as_str());
        self.datetime = parse_loose(group(1));
        let environment = captures.get(5).map(|value| value.as_str().to_owned());
        self.extra.insert(
            "environment".into(),
            environment.clone().map_or(Value::Null, Value::String),
        );
        // `trim(rtrim($matches[4], $environment.'.'))`: rtrim strips any of those characters.
        let strip: Vec<char> = format!("{}.", environment.unwrap_or_default()).chars().collect();
        let middle = group(4).trim_end_matches(|c| strip.contains(&c)).trim().to_owned();
        self.level = group(6).to_uppercase();
        let mut first_line_text = group(7).to_owned();
        if !middle.is_empty() {
            first_line_text = format!("{middle} {first_line_text}");
        }
        self.message = first_line_text.trim().to_owned();
        let mut text = format!("{first_line_text}{}{tail}\n{the_rest}", group(8));

        if options.shorter_stack_traces {
            text = filter_stack_trace(&text, &options.stack_trace_excludes);
            if let Value::Object(context) = &mut self.context {
                for value in context.values_mut() {
                    if let Value::String(string) = value {
                        *string = filter_stack_trace(string, &options.stack_trace_excludes);
                    }
                }
            }
        }

        if text.len() > options.max_log_size {
            text = str_limit(&text, options.max_log_size);
            self.extra.insert("log_text_incomplete".into(), Value::Bool(true));
        }
        self.text = text.trim().to_owned();
    }

    /// `LaravelLog::extractContextsFromFullText()`.
    fn extract_contexts(&mut self, strip: bool) {
        let mut contexts = Vec::new();
        for json_string in json_strings(&self.text) {
            let decoded = serde_json::from_str::<Value>(json_string.trim()).or_else(|error| {
                if error.to_string().contains("control character") {
                    serde_json::from_str::<Value>(&json_string.replace("\r\n", "\\n").replace(['\r', '\n'], "\\n"))
                } else {
                    Err(error)
                }
            });
            if let Ok(value) = decoded {
                contexts.push(value);
                if strip {
                    self.text = self.text.replace(&json_string, "").trim_end().to_owned();
                }
            }
        }
        match contexts.len() {
            0 => {}
            1 => self.context = contexts.remove(0),
            _ => self.context = Value::Array(contexts),
        }
    }

    /// Laravel Rust's `text` lines: `2026-11-25T15:02:58.476885Z  INFO request{…}: target: message`.
    fn parse_rust_text(&mut self) {
        let first_line = self.text.lines().next().unwrap_or_default().to_owned();
        let Ok(Some(captures)) = RUST_TEXT.captures(&first_line) else {
            self.message = first_line.trim().to_owned();
            return;
        };
        self.datetime = captures.name("datetime").and_then(|value| parse_offset(value.as_str()));
        self.level = captures.name("level").map_or("", |value| value.as_str()).to_owned();
        let rest = captures.name("message").map_or("", |value| value.as_str());
        let mut context = Map::new();
        if let Ok(Some(parts)) = RUST_TEXT_REST.captures(rest) {
            let spans = parts
                .name("spans")
                .map_or("", |value| value.as_str())
                .trim_end_matches(':');
            if !spans.is_empty() {
                context.insert("spans".into(), Value::String(spans.to_owned()));
            }
            let target = parts.name("target").map_or("", |value| value.as_str());
            self.extra.insert("target".into(), Value::String(target.to_owned()));
            self.message = parts
                .name("message")
                .map_or("", |value| value.as_str())
                .trim()
                .to_owned();
        } else {
            self.extra.insert("target".into(), Value::Null);
            self.message = rest.trim().to_owned();
        }
        self.context = if context.is_empty() {
            Value::Array(Vec::new())
        } else {
            Value::Object(context)
        };
    }

    /// Laravel Rust's `json` lines: `{"time":"…","level":"info","message":"…","target":"…",…}`.
    fn parse_rust_json(&mut self) {
        let Ok(Value::Object(mut object)) = serde_json::from_str::<Value>(self.text.trim()) else {
            self.message = self.text.lines().next().unwrap_or_default().to_owned();
            return;
        };
        let mut take = |key: &str| match object.shift_remove(key) {
            Some(Value::String(text)) => Some(text),
            Some(other) => Some(other.to_string()),
            None => None,
        };
        self.datetime = take("time").and_then(|time| parse_offset(&time));
        self.level = take("level").unwrap_or_default();
        self.message = take("message").unwrap_or_default();
        self.extra
            .insert("target".into(), take("target").map_or(Value::Null, Value::String));
        self.context = if object.is_empty() {
            Value::Array(Vec::new())
        } else {
            Value::Object(object)
        };
    }

    /// `HttpAccessLog::fillMatches()`.
    fn parse_access(&mut self) {
        let Ok(Some(captures)) = ACCESS.captures(&self.text) else {
            return;
        };
        let text = |name: &str| captures.name(name).map(|value| value.as_str().to_owned());
        let number = |name: &str| {
            captures
                .name(name)
                .map(|value| json!(value.as_str().parse::<i64>().unwrap_or(0)))
                .unwrap_or(Value::Null)
        };
        let string = |name: &str| text(name).map_or(Value::Null, Value::String);
        self.context = json!({
            "ip": string("ip"),
            "identity": string("identity"),
            "remote_user": string("remote_user"),
            "datetime": string("datetime"),
            "method": string("method"),
            "path": string("path"),
            "http_version": string("http_version"),
            "status_code": number("status_code"),
            "content_length": number("content_length"),
            "referrer": string("referrer"),
            "user_agent": string("user_agent"),
        });
        self.datetime = text("datetime").and_then(|datetime| parse_access(&datetime));
        self.level = text("status_code").unwrap_or_default();
        self.message = format!(
            "{} {}",
            text("method").unwrap_or_default(),
            text("path").unwrap_or_default()
        );
    }

    /// `HttpApacheErrorLog::fillMatches()`.
    fn parse_apache(&mut self) {
        let Ok(Some(captures)) = APACHE_ERROR.captures(&self.text) else {
            return;
        };
        let text = |name: &str| captures.name(name).map(|value| value.as_str().to_owned());
        let non_empty = |name: &str| {
            text(name)
                .filter(|value| !value.is_empty())
                .map_or(Value::Null, Value::String)
        };
        self.datetime = text("datetime").and_then(|datetime| parse_apache(&datetime));
        self.level = text("level").unwrap_or_default();
        self.message = text("message").unwrap_or_default();
        self.context = json!({
            "module": non_empty("module"),
            "pid": text("pid").map_or(Value::Null, |pid| json!(pid.parse::<i64>().unwrap_or(0))),
            "client": non_empty("client"),
        });
    }

    /// `HttpNginxErrorLog::fillMatches()`.
    fn parse_nginx(&mut self) {
        let Ok(Some(captures)) = NGINX_ERROR.captures(&self.text) else {
            return;
        };
        let text = |name: &str| captures.name(name).map(|value| value.as_str().to_owned());
        let string = |name: &str| text(name).map_or(Value::Null, Value::String);
        self.datetime = text("datetime").and_then(|datetime| parse_nginx(&datetime));
        self.level = text("level").unwrap_or_default();
        self.message = text("errormessage").unwrap_or_default();
        self.context = json!({
            "client": string("client"),
            "server": string("server"),
            "request": string("request"),
            "host": string("host"),
            "upstream": string("upstream"),
            "referrer": string("referrer"),
        });
    }
}

/// `LaravelLog::getJsonStringsFromFullText()`: every balanced `{…}` or `[…]` run.
fn json_strings(text: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut current = String::new();
    let mut depth: i64 = 0;
    for character in text.chars() {
        if character == '{' || character == '[' {
            depth += 1;
        }
        if depth != 0 {
            current.push(character);
        }
        if character == '}' || character == ']' {
            depth -= 1;
            if depth == 0 {
                strings.push(std::mem::take(&mut current));
            }
        }
    }
    strings
}

/// `LaravelLog::filterStackTrace()`.
fn filter_stack_trace(text: &str, excludes: &[String]) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let placeholder = "    ...";
    let mut lines: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        let exclude = line.starts_with('#') && excludes.iter().any(|pattern| line.contains(pattern.as_str()));
        if exclude {
            if lines.last() != Some(&placeholder) {
                lines.push(placeholder);
            }
        } else {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// `Str::limit()`: at most `bytes` bytes, then `...`.
fn str_limit(text: &str, bytes: usize) -> String {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", text[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laravel(text: &str) -> Log {
        Log::parse(
            LogType::LARAVEL,
            text,
            "laravel.log",
            5200,
            10,
            &ParseOptions::default(),
        )
    }

    #[test]
    fn understands_the_default_laravel_format() {
        let log = laravel("[2022-08-25 11:16:17] local.DEBUG: Example log entry for the level debug");
        assert_eq!(log.index, 10);
        assert_eq!(log.level, "DEBUG");
        assert_eq!(log.extra["environment"], "local");
        assert_eq!(log.datetime.unwrap().to_string(), "2022-08-25T11:16:17Z");
        assert_eq!(log.message, "Example log entry for the level debug");
        assert_eq!(log.text, "Example log entry for the level debug");
        assert_eq!(log.file_position, 5200);
    }

    #[test]
    fn understands_multi_line_logs() {
        let body = "Example log entry for the level debug\nwith multiple lines of content.\ncan contain dumped objects or JSON as well - it's all part of the contents.";
        let log = laravel(&format!("[2022-08-25 11:16:17] local.DEBUG: {body}"));
        assert_eq!(log.message, "Example log entry for the level debug");
        assert_eq!(log.text, body);
    }

    #[test]
    fn extracts_json_from_the_log_text() {
        let json = r#"{"one":1,"two":"two","three":[1,2,3]}"#;
        let body = format!(
            "Example log entry for the level debug\nwith multiple lines of content.\n {json}\ncan contain dumped objects or JSON as well - it's all part of the contents."
        );
        let log = laravel(&format!("[2022-08-25 11:16:17] local.DEBUG: {body}"));
        assert_eq!(log.message, "Example log entry for the level debug");
        assert_eq!(log.text, body.replace(json, "").trim_end());
        assert_eq!(log.context, serde_json::from_str::<Value>(json).unwrap());

        let keep = ParseOptions {
            strip_extracted_context: false,
            ..ParseOptions::default()
        };
        let log = Log::parse(
            LogType::LARAVEL,
            &format!("[2022-08-25 11:16:17] local.DEBUG: {body}"),
            "laravel.log",
            0,
            0,
            &keep,
        );
        assert_eq!(log.text, body);
        assert_eq!(log.context["three"], json!([1, 2, 3]));
    }

    #[test]
    fn understands_microseconds_and_offsets() {
        let log = laravel("[2022-08-25 11:16:17.125000+02:00] local.DEBUG: Example");
        assert_eq!(log.datetime.unwrap().as_second(), 1_661_418_977);
        let log = laravel("[2022-08-25 11:16:17.125000+03:00] local.DEBUG: Example");
        assert_eq!(log.datetime.unwrap().as_second(), 1_661_418_977 - 3600);
    }

    #[test]
    fn handles_text_between_the_timestamp_and_the_level() {
        let log = laravel(
            "[2022-08-25 11:16:17] some additional text [!@#$%^&] and characters // !@#$ local.DEBUG: Example log entry for the level debug",
        );
        let middle = "some additional text [!@#$%^&] and characters // !@#$";
        assert_eq!(log.message, format!("{middle} Example log entry for the level debug"));
        assert_eq!(log.extra["environment"], "local");
        assert_eq!(log.level, "DEBUG");
    }

    #[test]
    fn finds_the_level() {
        for (given, expected) in [
            ("INFO", "INFO"),
            ("ERROR", "ERROR"),
            ("info", "INFO"),
            ("iNfO", "INFO"),
            ("", ""),
        ] {
            let log = laravel(&format!("[2022-08-25 11:16:17] local.{given}: Example"));
            assert_eq!(log.level, expected, "{given}");
        }
    }

    #[test]
    fn shortens_stack_traces() {
        let options = ParseOptions {
            shorter_stack_traces: true,
            stack_trace_excludes: vec!["/vendor/symfony/".into()],
            ..ParseOptions::default()
        };
        let text = "[2022-08-25 11:16:17] local.ERROR: Boom\n#0 /app/a.php(1)\n#1 /vendor/symfony/x.php(2)\n#2 /vendor/symfony/y.php(3)\n#3 /app/b.php(4)";
        let log = Log::parse(LogType::LARAVEL, text, "f", 0, 0, &options);
        assert_eq!(log.text, "Boom\n#0 /app/a.php(1)\n    ...\n#3 /app/b.php(4)");
    }

    #[test]
    fn understands_laravel_rust_text_lines() {
        let line = "2026-11-25T15:02:58.476885Z ERROR request{id=4bf92f method=GET path=/reports}: laravel::errors: No such file or directory (os error 2) type=\"core::io::error::Error\"";
        let (timestamp, level) = LogType::LARAVEL_RUST.matches(line).unwrap();
        assert_eq!(level, "ERROR");
        assert!(timestamp.is_some());
        assert_eq!(LogType::guess_from_line(line), Some(LogType::LARAVEL_RUST));

        let log = Log::parse(LogType::LARAVEL_RUST, line, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.extra["target"], "laravel::errors");
        assert_eq!(log.context["spans"], "request{id=4bf92f method=GET path=/reports}");
        assert!(log.message.starts_with("No such file or directory"));

        let info = "2026-11-25T15:02:58.476885Z  INFO app::orders: Order shipped order.id=42";
        let log = Log::parse(LogType::LARAVEL_RUST, info, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.level, "INFO");
        assert_eq!(log.extra["target"], "app::orders");
        assert_eq!(log.message, "Order shipped order.id=42");
    }

    #[test]
    fn understands_laravel_rust_json_lines() {
        let line = r#"{"time":"2026-11-25T15:02:58.476885Z","level":"warning","message":"Order shipped","target":"app::orders","fields":{"order.id":42}}"#;
        assert_eq!(LogType::guess_from_line(line), Some(LogType::LARAVEL_RUST_JSON));
        let log = Log::parse(LogType::LARAVEL_RUST_JSON, line, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.level, "warning");
        assert_eq!(log.message, "Order shipped");
        assert_eq!(log.extra["target"], "app::orders");
        assert_eq!(log.context["fields"]["order.id"], 42);
        assert_eq!(LevelKind::Tracing.class(&log.level), "warning");
    }

    #[test]
    fn understands_access_logs() {
        let line = r#"8.68.121.11 - - [01/Feb/2023:01:51:42 +0000] "GET /favicon.ico HTTP/2.0" 200 0 "https://example.com/" "Mozilla/5.0""#;
        assert_eq!(LogType::guess_from_line(line), Some(LogType::HTTP_ACCESS));
        let log = Log::parse(LogType::HTTP_ACCESS, line, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.level, "200");
        assert_eq!(log.message, "GET /favicon.ico");
        assert_eq!(log.context["ip"], "8.68.121.11");
        assert_eq!(log.context["status_code"], 200);
        assert_eq!(log.context["referrer"], "https://example.com/");
        assert_eq!(log.datetime.unwrap().to_string(), "2023-02-01T01:51:42Z");
    }

    #[test]
    fn understands_apache_error_logs() {
        let line =
            "[Sun Jul 09 09:17:47.127368 2023] [php:error] [pid 1234] [client 1.2.3.4:5678] PHP Fatal error: boom";
        assert_eq!(LogType::guess_from_line(line), Some(LogType::HTTP_ERROR_APACHE));
        let log = Log::parse(LogType::HTTP_ERROR_APACHE, line, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.level, "error");
        assert_eq!(log.context["module"], "php");
        assert_eq!(log.context["pid"], 1234);
        assert_eq!(log.context["client"], "1.2.3.4:5678");
        assert_eq!(log.message, "PHP Fatal error: boom");
    }

    #[test]
    fn understands_nginx_error_logs() {
        let line = r#"2022/11/07 17:05:11 [error] 1234#1234: *1 open() "/var/www/favicon.ico" failed (2: No such file or directory), client: 127.0.0.1, server: example.com, request: "GET /favicon.ico HTTP/1.1", host: "example.com""#;
        assert_eq!(LogType::guess_from_line(line), Some(LogType::HTTP_ERROR_NGINX));
        let log = Log::parse(LogType::HTTP_ERROR_NGINX, line, "f", 0, 0, &ParseOptions::default());
        assert_eq!(log.level, "error");
        assert_eq!(
            log.message,
            r#"*1 open() "/var/www/favicon.ico" failed (2: No such file or directory)"#
        );
        assert_eq!(log.context["client"], "127.0.0.1");
        assert_eq!(log.context["server"], "example.com");
        assert_eq!(log.context["request"], "GET /favicon.ico HTTP/1.1");
        assert_eq!(log.context["host"], "example.com");
    }
}
