//! Log files and folders: `LogFile`, `LogFolder`, their collections, and how
//! `LogViewerService::getFiles()` finds files with `include_files` and `exclude_files`.

use std::path::{Path, PathBuf};

use crate::config::{LogViewerConfig, SortingMethod, SortingOrder};
use crate::index;
use crate::logs::LogType;
use crate::utils::{bytes_for_humans, local_ip, short_md5};

/// A log file: `LogFile`.
#[derive(Debug, Clone)]
pub struct LogFile {
    /// The file's real path.
    pub path: String,
    /// The file name.
    pub name: String,
    /// The identifier the API uses: a short hash of the path and the file name.
    pub identifier: String,
    /// The folder the UI groups the file under: its directory, or the pattern's alias.
    pub sub_folder: String,
    /// The path as shown, with the alias instead of the directory when there is one.
    pub display_path: String,
    /// The file's format.
    pub log_type: LogType,
    exclude_ip: bool,
}

impl LogFile {
    /// `new LogFile($path, null, $pathAlias)`.
    #[must_use]
    pub fn new(path: &str, alias: Option<&str>, config: &LogViewerConfig) -> Self {
        let name = Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let exclude_ip = config.exclude_ip_from_identifiers;
        let identifier = if exclude_ip {
            format!("{}-{name}", short_md5(path, 8))
        } else {
            format!("{}-{name}", short_md5(&format!("{}:{path}", local_ip()), 8))
        };
        let (sub_folder, display_path) = match alias.filter(|alias| !alias.is_empty()) {
            Some(alias) => (alias.to_owned(), format!("{alias}/{name}")),
            None => (
                path.replace(&name, "").trim_end_matches('/').to_owned(),
                path.to_owned(),
            ),
        };
        let log_type = index::file_type(path, &name);
        Self {
            path: path.to_owned(),
            name,
            identifier,
            sub_folder,
            display_path,
            log_type,
            exclude_ip,
        }
    }

    /// `size()`.
    #[must_use]
    pub fn size(&self) -> u64 {
        std::fs::metadata(&self.path)
            .map(|metadata| metadata.len())
            .unwrap_or(0)
    }

    /// `sizeInMB()`.
    #[must_use]
    pub fn size_in_mb(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let size = self.size() as f64;
        size / 1024.0 / 1024.0
    }

    /// `sizeFormatted()`.
    #[must_use]
    pub fn size_formatted(&self) -> String {
        bytes_for_humans(self.size())
    }

    /// `mtime()`, in seconds since the epoch.
    #[must_use]
    pub fn mtime(&self) -> i64 {
        std::fs::metadata(&self.path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
            .unwrap_or(0)
    }

    /// `earliestTimestamp()`: the earliest log's time once scanned, else the modified time.
    #[must_use]
    pub fn earliest_timestamp(&self) -> i64 {
        index::metadata(&self.path).0.unwrap_or_else(|| self.mtime())
    }

    /// `latestTimestamp()`: the latest log's time once scanned, else the modified time.
    #[must_use]
    pub fn latest_timestamp(&self) -> i64 {
        index::metadata(&self.path).1.unwrap_or_else(|| self.mtime())
    }

    /// `subFolderIdentifier()`.
    #[must_use]
    pub fn sub_folder_identifier(&self) -> String {
        folder_identifier(&self.sub_folder, self.exclude_ip)
    }

    /// `clearCache()`: forgets the file's indices.
    pub fn clear_cache(&self) {
        index::forget(&self.path);
    }

    /// `delete()`: forgets the indices and removes the file.
    ///
    /// # Errors
    ///
    /// When the file can't be removed.
    pub fn delete(&self) -> std::io::Result<()> {
        self.clear_cache();
        std::fs::remove_file(&self.path)
    }
}

fn folder_identifier(path: &str, exclude_ip: bool) -> String {
    if exclude_ip {
        short_md5(path, 8)
    } else {
        short_md5(&format!("{}:{path}", local_ip()), 8)
    }
}

/// A folder of log files: `LogFolder`.
#[derive(Debug, Clone)]
pub struct LogFolder {
    /// The folder's path, or the alias of its files.
    pub path: String,
    /// The identifier the API uses.
    pub identifier: String,
    /// The folder's files.
    pub files: Vec<LogFile>,
    base: String,
    root_prefix: String,
}

impl LogFolder {
    /// `isRoot()`: whether this is the logs folder itself.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.path.is_empty() || self.path == self.base.trim_end_matches('/')
    }

    /// `cleanPath()`: the path with the logs folder as `root` and the home folder as `~`.
    #[must_use]
    pub fn clean_path(&self) -> String {
        if self.is_root() {
            return self.root_prefix.clone();
        }
        let mut folder = self.path.replace(&self.base, &format!("{}/", self.root_prefix));
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            folder = folder.replace(&home, "~");
        }
        folder
    }

    /// `earliestTimestamp()`.
    #[must_use]
    pub fn earliest_timestamp(&self) -> i64 {
        self.files.iter().map(LogFile::earliest_timestamp).min().unwrap_or(0)
    }

    /// `latestTimestamp()`.
    #[must_use]
    pub fn latest_timestamp(&self) -> i64 {
        self.files.iter().map(LogFile::latest_timestamp).max().unwrap_or(0)
    }

    /// `downloadFileName()`.
    #[must_use]
    pub fn download_file_name(&self) -> String {
        let clean: String = self
            .clean_path()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' })
            .collect();
        format!("{}.zip", clean.trim_start_matches('_'))
    }
}

/// `LogViewer::basePathForLogs()`: the folder Laravel Rust's `daily` channel writes to,
/// `storage/logs` unless `logging.path` says otherwise, with a trailing `/`.
#[must_use]
pub fn base_path_for_logs() -> String {
    let config = laravel::config();
    let path = config.app.base_path.join(&config.logging.path);
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let mut path = path.to_string_lossy().into_owned();
    if !path.ends_with('/') {
        path.push('/');
    }
    path
}

fn matching(pattern: &str, base: &str) -> Vec<String> {
    let pattern = if pattern.starts_with('/') {
        pattern.to_owned()
    } else {
        format!("{}{pattern}", glob::Pattern::escape(base))
    };
    let options = glob::MatchOptions {
        require_literal_leading_dot: true,
        ..glob::MatchOptions::new()
    };
    let Ok(paths) = glob::glob_with(&pattern, options) else {
        return Vec::new();
    };
    paths
        .filter_map(Result::ok)
        .filter_map(|path: PathBuf| std::fs::canonicalize(path).ok())
        .filter(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// `LogViewer::getFiles()`.
#[must_use]
pub fn files(config: &LogViewerConfig) -> Vec<LogFile> {
    let base = base_path_for_logs();
    let mut collected: Vec<(String, Option<String>)> = Vec::new();
    for pattern in &config.include_files {
        for path in matching(&pattern.pattern, &base) {
            if !collected.iter().any(|(seen, _)| *seen == path) {
                collected.push((path, pattern.alias.clone()));
            }
        }
    }
    for pattern in &config.exclude_files {
        let excluded = matching(&pattern.pattern, &base);
        collected.retain(|(path, _)| !excluded.contains(path));
    }
    collected.reverse();

    collected
        .iter()
        .map(|(path, alias)| LogFile::new(path, alias.as_deref(), config))
        .filter(|file| !config.hide_unknown_files || !file.log_type.is_unknown())
        .collect()
}

/// `LogViewer::getFile()`: by identifier, or else by file name.
#[must_use]
pub fn file(config: &LogViewerConfig, identifier: &str) -> Option<LogFile> {
    if identifier.is_empty() {
        return None;
    }
    let files = files(config);
    files
        .iter()
        .find(|file| file.identifier == identifier)
        .or_else(|| files.iter().find(|file| file.name == identifier))
        .cloned()
}

/// `LogViewer::getFilesGroupedByFolder()`.
#[must_use]
pub fn folders(config: &LogViewerConfig) -> Vec<LogFolder> {
    let base = base_path_for_logs();
    let mut folders: Vec<LogFolder> = Vec::new();
    for file in files(config) {
        if let Some(folder) = folders.iter_mut().find(|folder| folder.path == file.sub_folder) {
            folder.files.push(file);
        } else {
            folders.push(LogFolder {
                identifier: folder_identifier(&file.sub_folder, config.exclude_ip_from_identifiers),
                path: file.sub_folder.clone(),
                files: vec![file],
                base: base.clone(),
                root_prefix: config.root_folder_prefix.clone(),
            });
        }
    }
    folders
}

/// `LogViewer::getFolder()`: by identifier or path; an empty identifier is the root folder.
#[must_use]
pub fn folder(config: &LogViewerConfig, identifier: &str) -> Option<LogFolder> {
    folders(config).into_iter().find(|folder| {
        (identifier.is_empty() && folder.is_root()) || folder.identifier == identifier || folder.path == identifier
    })
}

/// `LogFileCollection::sortUsing()`.
pub fn sort_files(files: &mut [LogFile], method: SortingMethod, order: SortingOrder) {
    match (method, order) {
        (SortingMethod::ModifiedTime, SortingOrder::Ascending) => {
            files.sort_by_key(LogFile::earliest_timestamp);
        }
        (SortingMethod::ModifiedTime, SortingOrder::Descending) => {
            files.sort_by_key(|file| std::cmp::Reverse(file.latest_timestamp()));
        }
        (SortingMethod::Alphabetical, SortingOrder::Ascending) => files.sort_by(|a, b| a.name.cmp(&b.name)),
        (SortingMethod::Alphabetical, SortingOrder::Descending) => files.sort_by(|a, b| b.name.cmp(&a.name)),
    }
}

/// `LogFolderCollection::sortUsing()`.
pub fn sort_folders(folders: &mut [LogFolder], method: SortingMethod, order: SortingOrder) {
    match (method, order) {
        (SortingMethod::ModifiedTime, SortingOrder::Ascending) => {
            folders.sort_by_key(LogFolder::earliest_timestamp);
        }
        (SortingMethod::ModifiedTime, SortingOrder::Descending) => {
            folders.sort_by_key(|folder| std::cmp::Reverse(folder.latest_timestamp()));
        }
        (SortingMethod::Alphabetical, order) => folders.sort_by(|a, b| match (a.is_root(), b.is_root()) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ if order == SortingOrder::Ascending => a.clean_path().cmp(&b.clean_path()),
            _ => b.clean_path().cmp(&a.clean_path()),
        }),
    }
}
