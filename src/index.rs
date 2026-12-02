//! The log index and the readers: `LogIndex`, `IndexedLogReader` and `MultipleLogReader`.
//!
//! Each file is scanned once into an index of where every log starts, with its time and level,
//! so pages are read by seeking straight to their logs. A search keeps an index of its own. The
//! next scan continues where the last one stopped, so a growing file is only read once. Indices
//! live in the process's memory.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use fancy_regex::Regex;

use crate::files::LogFile;
use crate::logs::{Log, LogType, ParseOptions};

#[derive(Debug, Clone)]
struct Entry {
    index: usize,
    position: u64,
    timestamp: i64,
    level: String,
}

#[derive(Debug, Default)]
struct Index {
    entries: Vec<Entry>,
    last_position: u64,
    last_index: usize,
}

#[derive(Debug, Default)]
struct FileState {
    log_type: Option<LogType>,
    earliest: Option<i64>,
    latest: Option<i64>,
    indices: HashMap<String, Index>,
}

static STORE: LazyLock<Mutex<HashMap<String, FileState>>> = LazyLock::new(Mutex::default);

fn store() -> MutexGuard<'static, HashMap<String, FileState>> {
    STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `LogViewer::lazyScanTimeout()`: one request scans for at most 5 seconds.
const SCAN_TIMEOUT: Duration = Duration::from_secs(5);

/// `LogFile::type()`: the cached type, else a guess from the name, else from the first line.
pub(crate) fn file_type(path: &str, name: &str) -> LogType {
    if let Some(log_type) = store().get(path).and_then(|state| state.log_type) {
        return log_type;
    }
    let guessed = LogType::guess_from_file_name(name).or_else(|| {
        let file = std::fs::File::open(path).ok()?;
        let mut line = Vec::new();
        BufReader::new(file).read_until(b'\n', &mut line).ok()?;
        LogType::guess_from_line(String::from_utf8_lossy(&line).trim())
    });
    match guessed {
        Some(log_type) => {
            store().entry(path.to_owned()).or_default().log_type = Some(log_type);
            log_type
        }
        None => LogType::UNKNOWN,
    }
}

/// The earliest and latest log times seen while scanning the file.
pub(crate) fn metadata(path: &str) -> (Option<i64>, Option<i64>) {
    store()
        .get(path)
        .map_or((None, None), |state| (state.earliest, state.latest))
}

/// `LogFile::clearCache()`.
pub(crate) fn forget(path: &str) {
    store().remove(path);
}

/// A search: `~{query}~iu`, or `log-index:{n}` to show one log.
#[derive(Debug, Clone, Default)]
pub struct Search {
    key: String,
    regex: Option<Regex>,
    only_index: Option<usize>,
}

impl Search {
    /// `setQuery()`. A query that isn't a valid regular expression fails with the reason.
    ///
    /// # Errors
    ///
    /// `InvalidRegularExpression`.
    pub fn new(query: &str) -> Result<Self, String> {
        if let Some(index) = query.strip_prefix("log-index:") {
            let number = index.split(':').next().unwrap_or_default();
            return Ok(Self {
                only_index: Some(php_intval(number)),
                ..Self::default()
            });
        }
        if query.is_empty() {
            return Ok(Self::default());
        }
        let regex = Regex::new(&format!("(?i){query}")).map_err(|error| error.to_string())?;
        Ok(Self {
            key: query.to_owned(),
            regex: Some(regex),
            only_index: None,
        })
    }

    /// The `log-index:{n}` asked for.
    #[must_use]
    pub fn only_index(&self) -> Option<usize> {
        self.only_index
    }

    fn accepts(&self, text: &str) -> bool {
        self.regex
            .as_ref()
            .is_none_or(|regex| regex.is_match(text).unwrap_or(false))
    }
}

fn php_intval(text: &str) -> usize {
    let digits: String = text.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim()
}

/// Reads one file through its index: `IndexedLogReader`.
#[derive(Debug, Clone)]
pub struct FileReader {
    file: LogFile,
    search: Search,
    excluded_levels: Vec<String>,
    descending: bool,
}

impl FileReader {
    /// `$file->logs()->search($query)`.
    #[must_use]
    pub fn new(file: LogFile, search: Search) -> Self {
        Self {
            file,
            search,
            excluded_levels: Vec::new(),
            descending: false,
        }
    }

    /// `exceptLevels()`.
    #[must_use]
    pub fn except_levels(mut self, levels: Vec<String>) -> Self {
        self.excluded_levels = levels;
        self
    }

    /// `reverse()`: newest first.
    #[must_use]
    pub fn reverse(mut self, descending: bool) -> Self {
        self.descending = descending;
        self
    }

    /// The file being read.
    #[must_use]
    pub fn file(&self) -> &LogFile {
        &self.file
    }

    fn with_index<T>(&self, read: impl FnOnce(&Index) -> T) -> T {
        let mut store = store();
        let index = store
            .entry(self.file.path.clone())
            .or_default()
            .indices
            .entry(self.search.key.clone())
            .or_default();
        read(index)
    }

    /// `numberOfNewBytes()`: how much of the file isn't indexed yet.
    #[must_use]
    pub fn number_of_new_bytes(&self) -> i64 {
        let size = i64::try_from(self.file.size()).unwrap_or(i64::MAX);
        let last = self.with_index(|index| index.last_position);
        size - i64::try_from(last).unwrap_or(i64::MAX)
    }

    /// `requiresScan()`.
    #[must_use]
    pub fn requires_scan(&self) -> bool {
        let size = self.file.size();
        let (last, count) = self.with_index(|index| (index.last_position, index.entries.len()));
        if size > 0 && last == 0 && count == 0 {
            return true;
        }
        self.number_of_new_bytes() != 0
    }

    /// `percentScanned()`.
    #[must_use]
    pub fn percent_scanned(&self) -> i64 {
        let size = i64::try_from(self.file.size()).unwrap_or(i64::MAX);
        if size <= 0 {
            return 100;
        }
        100 - self.number_of_new_bytes() * 100 / size
    }

    /// `scan()`: indexes up to `max_bytes` more of the file, or less if the time runs out.
    pub fn scan(&self, max_bytes: u64, deadline: Instant) {
        if !self.requires_scan() {
            return;
        }
        let size = self.file.size();
        let Ok(handle) = std::fs::File::open(&self.file.path) else {
            return;
        };
        let mut store = store();
        let state = store.entry(self.file.path.clone()).or_default();
        let mut earliest = state.earliest;
        let mut latest = state.latest;
        let index = state.indices.entry(self.search.key.clone()).or_default();
        if size < index.last_position {
            // The file shrank, so start over.
            *index = Index::default();
        }

        let mut reader = BufReader::new(handle);
        if reader.seek(SeekFrom::Start(index.last_position)).is_err() {
            return;
        }
        let log_type = self.file.log_type;
        let mut position = index.last_position;
        let mut current_log = String::new();
        let mut current_level = String::new();
        let mut current_timestamp: Option<i64> = None;
        let mut current_index = index.last_index;
        let mut current_position = position;
        let last_position_to_scan = current_position.saturating_add(max_bytes);
        let mut line = Vec::new();

        while current_position < last_position_to_scan && Instant::now() < deadline {
            line.clear();
            let Ok(read) = reader.read_until(b'\n', &mut line) else {
                break;
            };
            if read == 0 {
                break;
            }
            position += read as u64;
            let text = String::from_utf8_lossy(&line);
            if let Some((timestamp, level)) = log_type.matches(text.trim()) {
                if !current_log.is_empty() {
                    if self.search.accepts(&current_log) {
                        index.entries.push(Entry {
                            index: current_index,
                            position: current_position,
                            timestamp: current_timestamp.unwrap_or(0),
                            level: std::mem::take(&mut current_level),
                        });
                    }
                    current_log.clear();
                    current_index += 1;
                }
                current_timestamp = timestamp;
                if let Some(timestamp) = timestamp {
                    earliest = Some(earliest.map_or(timestamp, |earliest| earliest.min(timestamp)));
                    latest = Some(latest.map_or(timestamp, |latest| latest.max(timestamp)));
                }
                current_position = position - read as u64;
                current_level = level;
                current_log.push_str(&text);
            } else if !current_log.is_empty() {
                current_log.push_str(&text);
            }
        }

        if !current_log.is_empty()
            && log_type.matches(first_line(&current_log)).is_some()
            && self.search.accepts(&current_log)
        {
            index.entries.push(Entry {
                index: current_index,
                position: current_position,
                timestamp: current_timestamp.unwrap_or(0),
                level: current_level,
            });
            current_index += 1;
        }
        index.last_index = current_index;
        index.last_position = position;
        state.earliest = earliest;
        state.latest = latest;
    }

    /// `getLevelCounts()`: each level in the index, how many logs have it, and whether it's
    /// shown, sorted by the level's name.
    #[must_use]
    pub fn level_counts(&self) -> Vec<LevelCount> {
        let counts = self.with_index(|index| {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for entry in &index.entries {
                *counts.entry(entry.level.clone()).or_default() += 1;
            }
            counts
        });
        let levels = self.file.log_type.levels;
        let mut counts: Vec<LevelCount> = counts
            .into_iter()
            .map(|(level, count)| LevelCount {
                selected: !self.excluded_levels.contains(&level),
                name: levels.name(&level),
                class: levels.class(&level),
                level,
                count,
            })
            .collect();
        counts.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        counts
    }

    fn selected(&self) -> Vec<(usize, u64)> {
        self.with_index(|index| {
            let mut entries: Vec<&Entry> = index
                .entries
                .iter()
                .filter(|entry| !self.excluded_levels.contains(&entry.level))
                .collect();
            entries.sort_by_key(|entry| (entry.timestamp, entry.index));
            if self.descending {
                entries.reverse();
            }
            entries.iter().map(|entry| (entry.index, entry.position)).collect()
        })
    }

    /// `total()`: the logs shown.
    #[must_use]
    pub fn total(&self) -> usize {
        self.selected().len()
    }

    /// `skip($skip)->get($limit)`.
    #[must_use]
    pub fn get(&self, skip: usize, limit: usize, options: &ParseOptions) -> Vec<Log> {
        self.selected()
            .into_iter()
            .skip(skip)
            .take(limit)
            .filter_map(|(index, position)| self.log_at(index, position, options))
            .collect()
    }

    /// `getLogAtIndex()`.
    #[must_use]
    pub fn log_at_index(&self, wanted: usize, options: &ParseOptions) -> Option<Log> {
        let position = self.with_index(|index| {
            index
                .entries
                .iter()
                .find(|entry| entry.index == wanted)
                .map(|entry| entry.position)
        })?;
        self.log_at(wanted, position, options)
    }

    fn log_at(&self, index: usize, position: u64, options: &ParseOptions) -> Option<Log> {
        let text = self.text_at(position)?;
        if text.is_empty() {
            return None;
        }
        Some(Log::parse(
            self.file.log_type,
            &text,
            &self.file.identifier,
            position,
            index,
            options,
        ))
    }

    /// `getLogTextAtPosition()`.
    fn text_at(&self, position: u64) -> Option<String> {
        let mut reader = BufReader::new(std::fs::File::open(&self.file.path).ok()?);
        reader.seek(SeekFrom::Start(position)).ok()?;
        let mut current = String::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line).ok()? == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            if self.file.log_type.matches(text.trim()).is_some() {
                if !current.is_empty() {
                    break;
                }
            } else if current.is_empty() {
                continue;
            }
            current.push_str(&text);
        }
        Some(current)
    }
}

/// `LevelCount`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelCount {
    /// The level as indexed.
    pub level: String,
    /// The level's name.
    pub name: String,
    /// The level's class.
    pub class: &'static str,
    /// How many logs have it.
    pub count: usize,
    /// Whether it's shown.
    pub selected: bool,
}

/// `SORT_NATURAL`: numbers in names compare by value.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => a.cmp(b),
    }
}

/// Reads several files as one: `MultipleLogReader`, for searching all files.
#[derive(Debug, Clone)]
pub struct MultipleReader {
    readers: Vec<FileReader>,
}

impl MultipleReader {
    /// `$files->logs()->search($query)` with a direction and excluded levels. Files are read
    /// earliest first, or latest first when `descending`.
    #[must_use]
    pub fn new(mut files: Vec<LogFile>, search: &Search, excluded_levels: &[String], descending: bool) -> Self {
        if descending {
            files.sort_by_key(|file| std::cmp::Reverse(file.latest_timestamp()));
        } else {
            files.sort_by_key(LogFile::earliest_timestamp);
        }
        Self {
            readers: files
                .into_iter()
                .map(|file| {
                    FileReader::new(file, search.clone())
                        .except_levels(excluded_levels.to_vec())
                        .reverse(descending)
                })
                .collect(),
        }
    }

    /// `scan()`.
    pub fn scan(&self, chunk: u64, deadline: Instant) {
        for reader in &self.readers {
            if !reader.requires_scan() {
                continue;
            }
            reader.scan(chunk, deadline);
            if Instant::now() > deadline {
                break;
            }
        }
    }

    /// `getLevelCounts()`.
    #[must_use]
    pub fn level_counts(&self) -> Vec<LevelCount> {
        let mut totals: Vec<LevelCount> = Vec::new();
        for reader in &self.readers {
            for count in reader.level_counts() {
                match totals.iter_mut().find(|total| total.level == count.level) {
                    Some(total) => total.count += count.count,
                    None => totals.push(count),
                }
            }
        }
        totals
    }

    /// `total()`.
    #[must_use]
    pub fn total(&self) -> usize {
        self.readers.iter().map(FileReader::total).sum()
    }

    /// `skip($skip)->get($limit)`, across the files in order.
    #[must_use]
    pub fn get(&self, mut skip: usize, mut limit: usize, options: &ParseOptions) -> Vec<Log> {
        let mut logs = Vec::new();
        for reader in &self.readers {
            if limit == 0 {
                break;
            }
            let total = reader.total();
            let skipped = skip.min(total);
            skip -= skipped;
            let found = reader.get(skipped, limit, options);
            limit -= found.len().min(limit);
            logs.extend(found);
        }
        logs
    }

    /// `requiresScan()`.
    #[must_use]
    pub fn requires_scan(&self) -> bool {
        self.readers.iter().any(FileReader::requires_scan)
    }

    /// `percentScanned()`.
    #[must_use]
    pub fn percent_scanned(&self) -> i64 {
        let total: u64 = self.readers.iter().map(|reader| reader.file().size()).sum();
        if total == 0 {
            return 100;
        }
        let missing: i64 = self.readers.iter().map(FileReader::number_of_new_bytes).sum();
        100 - missing * 100 / i64::try_from(total).unwrap_or(i64::MAX)
    }
}

/// When a request's scanning stops.
#[must_use]
pub fn scan_deadline() -> Instant {
    Instant::now() + SCAN_TIMEOUT
}
