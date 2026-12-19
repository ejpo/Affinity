//! Small append-only log files, one per program:
//!
//! - the helper writes `helper.log` in its Program Files folder, which only
//!   administrators can change and everyone can read;
//! - the app writes `app.log` in `%LOCALAPPDATA%\AffinityTool`.
//!
//! Lines written before `set_file` are kept in memory (up to a limit) and
//! written out once a file is set, so a command can log from its first line
//! even though it only learns later whether its folder is safe to write to.
//! Writing never fails loudly: a log that can't be written is skipped.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Past this size the log is moved to `<name>.old.log` (replacing the
/// previous one) and a new one is started.
const MAX_BYTES: u64 = 512 * 1024;
/// Lines kept in memory until a file is set.
const EARLY_LINES: usize = 200;

enum Target {
    Pending(Vec<String>),
    File(PathBuf),
}

static TARGET: Mutex<Target> = Mutex::new(Target::Pending(Vec::new()));

/// Write to `path` from now on, including any lines logged so far.
pub fn set_file(path: PathBuf) {
    let mut target = TARGET.lock().unwrap_or_else(|e| e.into_inner());
    let early = match std::mem::replace(&mut *target, Target::File(path.clone())) {
        Target::Pending(lines) => lines,
        Target::File(_) => Vec::new(),
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    append(&path, &early);
}

/// Stop writing to the file (lines go back to memory). For when the file's
/// folder is being removed.
pub fn detach() {
    *TARGET.lock().unwrap_or_else(|e| e.into_inner()) = Target::Pending(Vec::new());
}

/// The file being written to, once set.
pub fn file() -> Option<PathBuf> {
    match &*TARGET.lock().unwrap_or_else(|e| e.into_inner()) {
        Target::File(p) => Some(p.clone()),
        Target::Pending(_) => None,
    }
}

/// Log one line, prefixed with the local time and this process's ID.
pub fn write(message: &str) {
    let line = format!("{} [{}] {}", timestamp(), std::process::id(), message.replace(['\r', '\n'], " "));
    let mut target = TARGET.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *target {
        Target::Pending(lines) => {
            if lines.len() < EARLY_LINES {
                lines.push(line);
            }
        }
        Target::File(path) => append(path, &[line]),
    }
}

fn append(path: &Path, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let old = path.with_extension("old.log");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(path, &old);
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else { return };
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push_str("\r\n");
    }
    let _ = file.write_all(text.as_bytes());
}

fn timestamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_early_lines_then_appends_and_rotates() {
        let dir = std::env::temp_dir().join(format!("affinity-log-test-{}", std::process::id()));
        let path = dir.join("test.log");
        let _ = std::fs::remove_dir_all(&dir);

        write("before the file is set");
        set_file(path.clone());
        write("after");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("before the file is set") && text.contains("after"), "{text}");
        assert!(text.lines().all(|l| l.contains(&format!("[{}]", std::process::id()))));

        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        write("rotated");
        assert!(path.with_extension("old.log").exists());
        assert!(std::fs::read_to_string(&path).unwrap().contains("rotated"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
