use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use log::{LevelFilter, Log, Metadata, Record};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::utils::extensions::MutexExt;

/// When the log file gets larger than this, it is put aside and a new one is started
const MAX_FILE_SIZE: u64 = 512 * 1024;

/// Writes to a file, since a release build has no console. Nothing in here may
/// log or panic.
struct FileLogger {
    level: LevelFilter,
    path: PathBuf,
    file: Mutex<Option<File>>
}

impl FileLogger {
    fn new(level: LevelFilter, path: PathBuf) -> Self {
        let file = Mutex::new(Self::open(&path));
        Self { level, path, file }
    }

    fn open(path: &Path) -> Option<File> {
        OpenOptions::new().create(true).append(true).open(path).ok()
    }
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let now = unsafe { GetLocalTime() };
        let line = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{:<5}] {}\r\n",
            now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds,
            record.level(), record.args()
        );
        let mut file = self.file.lock_no_poison();
        let full = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() > MAX_FILE_SIZE);
        if full {
            // Closed first, Windows doesn't rename open files
            *file = None;
            let _ = fs::rename(&self.path, self.path.with_extension("old.log"));
            *file = Self::open(&self.path);
        }
        if let Some(file) = file.as_mut() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

struct ConsoleLogger(LevelFilter);

impl Log for ConsoleLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.0
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            println!("[{:<5}] {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

struct DebuggerLogger(LevelFilter);

impl Log for DebuggerLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.0
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            debugger::print(format_args!("[{:<5}] {}", record.level(), record.args()))
        }
    }

    fn flush(&self) {}
}

struct CombinedLogger {
    console: ConsoleLogger,
    debugger: DebuggerLogger,
    file: FileLogger
}

impl CombinedLogger {
    pub fn new(console_level: LevelFilter, debugger_level: LevelFilter, file: FileLogger) -> Self {
        Self {
            console: ConsoleLogger(console_level),
            debugger: DebuggerLogger(debugger_level),
            file
        }
    }

    pub fn max_level(&self) -> LevelFilter {
        self.console.0.max(self.debugger.0).max(self.file.level)
    }
}

impl Log for CombinedLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.console.enabled(metadata) || self.debugger.enabled(metadata) || self.file.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        self.console.log(record);
        self.debugger.log(record);
        self.file.log(record);
    }

    fn flush(&self) {
        self.console.flush();
        self.debugger.flush();
    }
}

pub fn init(console_level: LevelFilter, debugger_level: LevelFilter, file_level: LevelFilter, file: PathBuf) -> bool {
    static LOGGER: OnceLock<CombinedLogger> = OnceLock::new();
    if LOGGER.get().is_some() {
        return false;
    }
    let logger = LOGGER.get_or_init(|| CombinedLogger::new(console_level, debugger_level, FileLogger::new(file_level, file)));
    log::set_logger(logger).expect("Failed to set logger");
    log::set_max_level(logger.max_level());
    true
}

mod debugger {
    use std::fmt::{Arguments, Write};

    use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;

    use crate::utils::string::U16TextBuffer;

    pub fn print(args: Arguments<'_>) {
        U16TextBuffer::with_local(move |buffer| {
            buffer.write_fmt(args).expect("Failed to format log string");
            unsafe { OutputDebugStringW(buffer.finish()) }
        })
    }
}
