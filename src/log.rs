//! Logging for norgb.
//!
//! Everything is appended to `%LOCALAPPDATA%\norgb\norgb.log` (rotated
//! before it can grow unbounded). When a console is attached, lines are also
//! printed there; `out()` is console-only output for `--list`/`--status`/`--help`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::win;

const MAX_LOG_SIZE: u64 = 512 * 1024;

struct Logger {
    file: Mutex<Option<File>>,
    console: bool,
    verbose: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Initialise logging. `want_console` should be set for interactive commands;
/// the console is only actually attached when we were launched from one.
/// Returns `true` when console output is possible.
pub fn init(verbose: bool, want_console: bool) -> bool {
    let console = want_console && win::attach_parent_console();
    let _ = LOGGER.set(Logger {
        file: Mutex::new(open_log_file()),
        console,
        verbose,
    });
    console
}

/// Whether output can go to a (parent) console.
pub fn console_attached() -> bool {
    LOGGER.get().map(|l| l.console).unwrap_or(false)
}

pub fn info(msg: &str) {
    log("info ", msg, true, false);
}

pub fn warn(msg: &str) {
    log("WARN ", msg, true, false);
}

pub fn error(msg: &str) {
    log("ERROR", msg, true, false);
}

/// Verbose-only detail; goes to the log file always, console only with -v.
pub fn debug(msg: &str) {
    log("debug", msg, true, true);
}

fn log(level: &str, msg: &str, console_too: bool, verbose_only: bool) {
    let Some(l) = LOGGER.get() else { return };
    if verbose_only && !l.verbose {
        return;
    }
    let line = format!("{} [{}] {}", timestamp(), level, msg);
    if console_too && l.console {
        println!("{line}");
    }
    if let Ok(file) = &mut l.file.lock() {
        if let Some(f) = file.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn open_log_file() -> Option<File> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("norgb");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("norgb.log");
    // Rotate (not delete) so recent history survives; if the file happens to
    // be locked by a viewer, keep appending rather than losing logging.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_LOG_SIZE {
            let backup = dir.join("norgb.old.log");
            if std::fs::rename(&path, backup).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()
}

/// Whether the log file could be opened for this run.
pub fn file_available() -> bool {
    LOGGER
        .get()
        .and_then(|l| l.file.lock().ok())
        .map(|f| f.is_some())
        .unwrap_or(false)
}

/// UTC timestamp, `YYYY-MM-DD HH:MM:SSZ`, computed without any dependencies.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Days since 1970-01-01 to (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970_01_01() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn known_dates_convert() {
        // 2024-01-01 is 19723 days after the epoch (54 years incl. 13 leap days).
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        // 2024 is a leap year, so day 365 later is 2024-12-31.
        assert_eq!(civil_from_days(19_723 + 365), (2024, 12, 31));
    }

    #[test]
    fn timestamp_shape() {
        let ts = timestamp();
        assert_eq!(ts.len(), 20);
        assert!(ts.ends_with('Z'));
        assert_eq!(&ts[4..5], "-");
    }
}
