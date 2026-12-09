# Log Viewer for Laravel Rust

`laravel-log-viewer-rs` is a port of [opcodesio/log-viewer](https://github.com/opcodesio/log-viewer) to [Laravel Rust](https://crates.io/crates/laravel-rust). It shows your application's log files in a fast, searchable UI: files grouped into folders, logs with their levels, filters, regular-expression search and pagination, downloads and deleting.

It reads the files Laravel Rust's `daily` channel writes, in both the `text` and `json` formats, PHP Laravel's log format (`[2026-01-01 00:00:00] production.ERROR: …`), so a project running PHP and Rust side by side sees both in one place, and Apache's and Nginx's access and error logs.

> [!NOTE]
> This is a community port maintained by [Rivervo](https://github.com/rivervo). It is not an official package of opcodesio or its author. It follows opcodesio/log-viewer **v3.24.2**: the same UI (the package's compiled Vue app, unchanged), the same JSON API paths and responses, the same settings and gates, with Rust naming. All credit for the design goes to Arunas Skirius and the package's contributors.

- [Installation](#installation)
- [Which logs it shows](#which-logs-it-shows)
- [Configuration](#configuration)
- [Authorization](#authorization)
- [Content Security Policy](#content-security-policy)
- [Remote hosts](#remote-hosts)
- [The JSON API](#the-json-api)
- [Differences from PHP](#differences-from-php)
- [Not yet ported (planned for a later release)](#not-yet-ported-planned-for-a-later-release)
- [License](#license)

> The crate is published as `laravel-log-viewer-rs` (the name `laravel-log-viewer` belongs to another crate); you import it as `laravel_log_viewer`.

## Installation

```shell
cargo add laravel-log-viewer-rs
```

Register the service provider in `src/app.rs`:

```rust,ignore
use laravel_log_viewer::LogViewerServiceProvider;

Application::configure()
    .with_providers(|providers| {
        providers.add(LogViewerServiceProvider::new());
    })
```

Log Viewer is at `/log-viewer`. There are no migrations.

Laravel Rust writes log files only when the `daily` channel is on, so add it to `LOG_CHANNEL` in `.env`:

```ini
LOG_CHANNEL=stderr,daily
```

## Which logs it shows

Files are found in the logs folder, `storage/logs` (or `logging.path`, where the `daily` channel writes), with the `include_files` and `exclude_files` globs. Each file's format is recognised from its name or its first line:

| Type | Files | Levels |
| --- | --- | --- |
| `laravel_rust` | The `daily` channel with `LOG_FORMAT=text`: `laravel.2026-10-04.log` with lines like `2026-10-04T15:02:58.476885Z  INFO request{…}: app::orders: Order shipped order.id=42` | `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` |
| `laravel_rust_json` | The `daily` channel with `LOG_FORMAT=json`: one `{"time":…,"level":…,"message":…,"target":…}` object per line | `trace` to `error` |
| `laravel` | PHP Laravel's `laravel.log` and `laravel-2026-10-04.log` | `DEBUG` to `EMERGENCY` |
| `http_access` | Apache's and Nginx's access logs | the response status |
| `http_error_apache` | Apache's error log | Apache's levels |
| `http_error_nginx` | Nginx's error log | `debug` to `emerg` |

For Laravel Rust logs, the `Target` column shows the module that logged the line. In the text format, the request, command or job spans are the log's context; in the JSON format, every key besides `time`, `level`, `message` and `target` is. A message that spans several lines, such as an error with its causes, is one log. For PHP Laravel logs, JSON context is extracted from the text as in PHP.

Files whose format isn't known are hidden while `hide_unknown_files` is on, as in PHP.

## Configuration

`LogViewerConfig` holds `config/log-viewer.php`'s settings, with the same environment variables (`LOG_VIEWER_ENABLED`, `LOG_VIEWER_API_ONLY`, `LOG_VIEWER_EXCLUDE_IP_FROM_IDENTIFIERS`) and defaults. Change them in `src/app.rs`:

```rust,ignore
use laravel_log_viewer::{FilePattern, LogViewerConfig};

Application::configure()
    .with_config(|config, _| {
        let log_viewer = config.section_mut::<LogViewerConfig>();
        log_viewer.route_path = "logs".to_owned();
        log_viewer.include_files.push(FilePattern::aliased("/var/log/supervisor/*", "Supervisor"));
        log_viewer.exclude_files.push(FilePattern::new("my_secret.log"));
        log_viewer.timezone = Some("Europe/Vilnius".to_owned());
    })
```

| PHP | Rust |
| --- | --- |
| `enabled`, `api_only`, `require_auth_in_production`, `route_domain`, `route_path` | the same names |
| `back_to_system_url` (`APP_URL`), `back_to_system_label`, `timezone`, `datetime_format` | the same names; `datetime_format` takes PHP's `date()` letters, such as `Y-m-d H:i:s` |
| `middleware`, `api_middleware` | the provider's `middleware(..)` and `api_middleware(..)` |
| `hosts` | `hosts: Vec<HostConfig>` |
| `include_files`, `exclude_files` (`'pattern' => 'Alias'`) | `Vec<FilePattern>`: `FilePattern::new("*.log")`, `FilePattern::aliased("/var/log/nginx/*", "Nginx")` |
| `hide_unknown_files`, `shorter_stack_trace_excludes`, `lazy_scan_chunk_size_in_mb`, `strip_extracted_context`, `per_page_options` | the same names |
| `defaults.*` | `use_local_storage`, `folder_sorting_method`, `folder_sorting_order`, `file_sorting_method`, `log_sorting_order`, `per_page`, `theme`, `shorter_stack_traces` |
| `exclude_ip_from_identifiers`, `root_folder_prefix` | the same names |
| `LogViewer::setMaxLogSize()` | `max_log_size` (128 KB) |

Relative patterns are relative to the logs folder; `**` matches any number of folders. The defaults are PHP's: `*.log`, `**/*.log`, `/var/log/httpd/*` as `Apache`, `/var/log/nginx/*` as `Nginx`, and the Homebrew log folders.

The functions `laravel_log_viewer::files()`, `file(..)`, `folders()` and `folder(..)` are `LogViewer::getFiles()`, `getFile()`, `getFilesGroupedByFolder()` and `getFolder()`.

## Authorization

In production, Log Viewer answers `403` to everyone until you say who may open it, as with `require_auth_in_production` in PHP. Other environments are open. PHP's `LogViewer::auth()` and gates are the provider's methods; each callback gets the request's head, `&http::request::Parts`, as in laravel-telescope, laravel-horizon and laravel-pulse, so one helper can serve all four:

```rust,ignore
use axum::extract::FromRequestParts;

LogViewerServiceProvider::new()
    .middleware(laravel::auth::Authenticate)
    .api_middleware(laravel::auth::Authenticate)
    .view_log_viewer(|request| Box::pin(async move {
        let (mut parts, ()) = http::Request::new(()).into_parts();
        parts.headers = request.headers.clone();
        parts.extensions = request.extensions.clone();
        let Ok(auth) = laravel::auth::Auth::<User>::from_request_parts(&mut parts, &()).await else { return false };
        auth.can(AdminPolicy::view_logs, ()).await.unwrap_or(false)
    }))
    .delete_log_file(|_request, file| Box::pin(async move { file.name != "laravel.log" }))
```

| PHP | Rust |
| --- | --- |
| `LogViewer::auth(fn ($request) => …)` | `auth(\|request\| …)` |
| `Gate::define('viewLogViewer', …)` | `view_log_viewer(\|request\| …)` |
| `Gate::define('downloadLogFile', …)`, `deleteLogFile` | `download_log_file(\|request, file\| …)`, `delete_log_file(..)` |
| `Gate::define('downloadLogFolder', …)`, `deleteLogFolder` | `download_log_folder(\|request, folder\| …)`, `delete_log_folder(..)` |

As in PHP, file and folder downloads and deletes are allowed when their gate isn't defined, `auth` is checked before `view_log_viewer`, and the API's file and folder entries carry `can_download` and `can_delete` for the UI.

## Content Security Policy

When the request has a CSP nonce, the UI's `<style>` and `<script>` tags carry it as `nonce="..."`. Without one, they have no `nonce` attribute. The nonce is Laravel Rust's per-request [`laravel::view::csp_nonce()`](https://docs.rs/laravel-rust/latest/laravel/view/fn.csp_nonce.html), which [laravel-csp](https://crates.io/crates/laravel-csp)'s middleware sets, or `laravel::view::use_csp_nonce(..)` in your own middleware. PHP's Log Viewer has no nonce setting. The UI loads nothing from other hosts; its favicon is a `data:` image (`img-src`).

## Remote hosts

A host with a `host` URL is another application running Log Viewer. Choosing it in the UI sends the API requests there, with its headers and bearer token or basic auth, as `ForwardRequestToHostMiddleware` does:

```rust,ignore
use laravel_log_viewer::HostConfig;

let mut staging = HostConfig::remote("staging", "Staging", "https://staging.example.com/log-viewer");
staging.token = Some(std::env::var("LOG_VIEWER_STAGING_TOKEN").unwrap_or_default());
config.section_mut::<LogViewerConfig>().hosts.push(staging);
```

When `hosts` is empty, the provider adds this application as `local`, named after `APP_ENV`, like PHP's default.

## The JSON API

The UI talks to the same endpoints as in PHP, under `{route_path}/api`: `hosts`, `folders`, `folders/{folder}/download/request`, `folders/{folder}/clear-cache`, `DELETE folders/{folder}`, `files`, `files/{file}/download/request`, `files/{file}/clear-cache`, `DELETE files/{file}`, `clear-cache-all`, `delete-multiple-files` and `logs`, plus the signed `folders/{folder}/download` and `files/{file}/download`. The responses have the same fields, so the original UI runs unchanged and API clients written for PHP keep working. `api_only` turns the UI off and keeps the API.

## Differences from PHP

- **Gates are callbacks.** Laravel Rust has typed policies instead of named gates, so `viewLogViewer`, `downloadLogFile`, `deleteLogFile`, `downloadLogFolder` and `deleteLogFolder` are provider methods taking the request (and the file or folder).
- **Middleware.** The UI and the API both run in the `web` group with `AuthorizeLogViewer`, and `ForwardRequestToHost` on the API, as PHP's defaults. Extra middleware is added with `middleware(..)` and `api_middleware(..)`. PHP's `EnsureFrontendRequestsAreStateful` and `api_stateful_domains` aren't needed: the API runs with the session and CSRF protection of the `web` group.
- **Indices live in memory.** PHP keeps log indices in the cache (`cache_driver`, `cache_key_prefix`); here they're kept in the process's memory and rebuilt after a restart. Scanning resumes where it stopped when a file grows, and a file that shrinks is indexed again, as in PHP.
- **Times.** PHP reads times without an offset in the app's time zone. Laravel Rust has no app time zone, so they're read as UTC; `timezone` still sets the zone the UI shows times in.
- **Search** uses the `fancy-regex` engine, case-insensitive like PHP's `~query~iu`; PCRE-only syntax may not be accepted.
- **Folder downloads** are written to a temporary ZIP that's removed once it's sent.
- **Remote hosts.** Digest auth (`auth.digest`) isn't supported by the HTTP client; bearer tokens, basic auth, custom headers and `verify_server_certificate` are.
- **`log-index:{n}`** opens the first log of a file too; PHP's check treats position 0 as missing.
- **The `performance` block** reports the process's peak memory and the request's time, and `version` is this crate's version.
- The release has no `patterns` setting (it was removed in v2); file formats are recognised by the log types above.

## Not yet ported (planned for a later release)

- The Horizon, PHP-FPM, Postgres, Redis and Supervisor log types, and custom log types (`LogViewer::extend()`). Files of those formats are hidden until then, as unknown files are.
- Mail previews in Laravel logs (`extra.mail_preview`).
- Keeping indices in a cache store (`cache_driver`, `cache_key_prefix`), and the `LogFileDeleted` event.
- `LogViewer::resolveHostsUsing()`, `useLogFileClass()`, `useLogReaderClass()` and `setViewLayout()`.
- The `log-viewer:publish` command isn't needed (the UI's assets are built into the crate); `GenerateDummyLogsCommand` isn't ported.

## License

MIT, like the original. See [LICENSE.md](LICENSE.md). The bundled UI (`resources/dist`) is opcodesio/log-viewer's compiled frontend under the same license; `resources/dist/app.js.LICENSE.txt` lists its third-party notices.
