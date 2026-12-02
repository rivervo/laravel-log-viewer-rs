#![doc = include_str!("../README.md")]
#![allow(clippy::module_name_repetitions)]

mod config;
mod files;
mod http;
mod index;
mod levels;
mod logs;
mod provider;
mod utils;

pub use config::{FilePattern, HostConfig, LogViewerConfig, SortingMethod, SortingOrder, Theme};
pub use files::{LogFile, LogFolder, base_path_for_logs};
pub use http::{AuthorizeLogViewer, FileGate, FolderGate, ForwardRequestToHost, Gates, ViewGate};
pub use index::{FileReader, LevelCount, MultipleReader, Search};
pub use levels::LevelKind;
pub use logs::{Log, LogType, ParseOptions};
pub use provider::LogViewerServiceProvider;

/// `LogViewer::getFiles()`: the log files `include_files` and `exclude_files` select.
#[must_use]
pub fn files() -> Vec<LogFile> {
    files::files(&config::current())
}

/// `LogViewer::getFile()`: a file by identifier, or else by name.
#[must_use]
pub fn file(identifier: &str) -> Option<LogFile> {
    files::file(&config::current(), identifier)
}

/// `LogViewer::getFilesGroupedByFolder()`.
#[must_use]
pub fn folders() -> Vec<LogFolder> {
    files::folders(&config::current())
}

/// `LogViewer::getFolder()`.
#[must_use]
pub fn folder(identifier: &str) -> Option<LogFolder> {
    files::folder(&config::current(), identifier)
}
