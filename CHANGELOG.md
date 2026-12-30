# Changelog

All notable changes to this package are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

## 0.7.0 — 2026-12-30

- Requires laravel-rust 0.7 (`laravel-rust = "0.7"`). There is no release of this crate for laravel-rust 0.6; it moves straight from laravel-rust 0.5 to 0.7. The log viewer uses none of the APIs 0.6 and 0.7 changed, so its code doesn't change. Applications follow the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.7.0/docs/upgrade.md).

## 0.6.0 — 2026-12-24

- Requires laravel-rust 0.5 (`laravel-rust = "0.5"`). No code changes: the crate uses none of the APIs 0.5 changed; see the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.5.0/docs/upgrade.md) for the application side.
- Dependencies: zip 9.10 (#5).

## 0.5.0 — 2026-12-17

- Requires laravel-rust 0.4 (`laravel-rust = "0.4"`). The log viewer uses none of the APIs 0.4 changed, so its code doesn't change. Thanks @MElkmeshi (#4). Applications follow the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.4.0/docs/upgrade.md).
- Dependencies: indexmap 2.15, tokio 1.54.2 (lockfile).

## 0.4.1 — 2026-12-10

- Updated `fancy-regex` to 0.21.

## 0.4.0 — 2026-12-09

- Requires laravel-rust 0.3 (`laravel-rust = "0.3"`; unified database API without sqlx, CSRF mismatches answered with 403). The crate uses no database or CSRF API, so its own code doesn't change.
- The README's authorization example reads the request's `Auth` through its public `FromRequestParts` extractor, since laravel-rust 0.3 made `Auth::of` crate-private.

## 0.3.0 — 2026-12-04

- Requires laravel-rust 0.2. Its `laravel::db::migrations!` macro is now declared at module level (`laravel::db::migrations!(fn migrations = "...");`), so applications on laravel-rust 0.1 stay on the previous release.
- zip 9 (#1), fancy-regex 0.20 (#2).

## 0.2.0 — 2026-12-02

- **Breaking:** the authorization callbacks (`auth`, `view_log_viewer`, `download_log_file`, `delete_log_file`, `download_log_folder`, `delete_log_folder`) and `Gates::can_*` get the request's head, `&http::request::Parts`, instead of `&laravel::http::Request`, as laravel-telescope, laravel-horizon and laravel-pulse do. One callback can now serve all four dashboards, and `laravel::auth::Auth::<User>::of(request)` works in it. To upgrade, read headers with `request.headers` and the user with `Auth::<User>::of(request)` (`Request::user()` and `Request::can()` aren't available on `Parts`; `Auth::user()` and `Auth::can()` are).
- The UI's `<style>` and `<script>` tags carry the request's Content Security Policy nonce (`laravel::view::csp_nonce()`, which laravel-csp sets) as `nonce="..."`, so a nonce-based policy no longer blocks them. Without a nonce, the page is unchanged.

## 0.1.0 — 2026-12-02

First release, following opcodesio/log-viewer v3.24.2.
