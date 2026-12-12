//! Crash guard, atomic file writes, rotating log, dan helper membuka folder/file OS.

use chrono::Local;
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
mod win_ffi {
    use core::ffi::c_void;

    pub const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    pub const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
    pub const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        pub fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
}

const MAX_LOG_BYTES: u64 = 1_048_576; // 1 MB
const MAX_BACKUPS: usize = 2;

static LOG_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();
static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn init_log_dir(project_root: &Path) {
    let path = project_root.join(".jimat_crash.log");
    let cell = LOG_PATH.get_or_init(|| Mutex::new(path.clone()));
    if let Ok(mut guard) = cell.lock() {
        *guard = path;
    }
}

fn current_log_path() -> PathBuf {
    if let Some(cell) = LOG_PATH.get()
        && let Ok(guard) = cell.lock()
    {
        return guard.clone();
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".jimat_crash.log")
}

fn rotate_if_needed(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    for idx in (1..=MAX_BACKUPS).rev() {
        let dst = PathBuf::from(format!("{}.{}", path.display(), idx));
        let src = if idx == 1 {
            path.to_path_buf()
        } else {
            PathBuf::from(format!("{}.{}", path.display(), idx - 1))
        };
        if src.exists() {
            let _ = fs::remove_file(&dst);
            let _ = fs::rename(&src, &dst);
        }
    }
}

pub fn write_log(level: &str, tag: &str, message: &str) {
    let _guard = LOG_WRITE_LOCK.lock();
    let log_path = current_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    rotate_if_needed(&log_path);
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
    let line = format!("[{ts}] [{level}] [{tag}] {message}\n");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn log_info(tag: &str, message: &str) {
    write_log("INFO", tag, message);
}

pub fn log_warn(tag: &str, message: &str) {
    write_log("WARN", tag, message);
}

pub fn log_error(tag: &str, message: &str) {
    write_log("ERROR", tag, message);
}

pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Panic tanpa pesan".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let bt = std::backtrace::Backtrace::force_capture();
        log_error("PANIC", &format!("{payload} at {loc}\n{bt}"));
        default_hook(info);
    }));
}

pub fn write_text_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("Gagal membuat folder {}: {e}", parent.display()))?;
    }
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{pid}.{seq}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("jimat")
    );
    let tmp_path = path.with_file_name(tmp_name);
    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("Gagal membuat file sementara {}: {e}", tmp_path.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("Gagal menulis {}: {e}", tmp_path.display()))?;
        let _ = f.sync_all();
    }

    #[cfg(windows)]
    {
        let src_w: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut last_err = None;
        for attempt in 0..5 {
            let ok = unsafe {
                win_ffi::MoveFileExW(
                    src_w.as_ptr(),
                    dst_w.as_ptr(),
                    win_ffi::MOVEFILE_REPLACE_EXISTING | win_ffi::MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok != 0 {
                return Ok(());
            }
            last_err = Some(std::io::Error::last_os_error());
            std::thread::sleep(Duration::from_millis(40 * (attempt + 1)));
        }
        let _ = fs::remove_file(&tmp_path);
        Err(format!(
            "Gagal mengganti {}: {}",
            path.display(),
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ))
    }

    #[cfg(not(windows))]
    {
        let mut last_err = None;
        for attempt in 0..5 {
            match fs::rename(&tmp_path, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(40 * (attempt + 1)));
                }
            }
        }
        let _ = fs::remove_file(&tmp_path);
        Err(format!(
            "Gagal mengganti {}: {}",
            path.display(),
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ))
    }
}

pub fn write_json_atomic<T: Serialize>(path: &Path, data: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(data)
        .map_err(|e| format!("Gagal serialisasi JSON: {e}"))?;
    write_text_atomic(path, &text)
}

pub fn safe_open_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Path tidak ditemukan: {}", path.display()));
    }
    #[cfg(windows)]
    {
        let op_w: Vec<u16> = "open\0".encode_utf16().collect();
        let target_w: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let res = unsafe {
            win_ffi::ShellExecuteW(
                core::ptr::null_mut(),
                op_w.as_ptr(),
                target_w.as_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                win_ffi::SW_SHOWNORMAL,
            )
        };
        if res <= 32 {
            return Err(format!(
                "Gagal membuka {} (ShellExecuteW kode {res})",
                path.display()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        Command::new(opener)
            .arg(path)
            .spawn()
            .map_err(|e| format!("Gagal membuka {}: {e}", path.display()))?;
        Ok(())
    }
}

pub fn prune_directory_cache(dir: &Path, max_files: usize, max_age_days: u64) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((path, modified))
        })
        .collect();

    let now = SystemTime::now();
    let max_age = Duration::from_secs(max_age_days * 86_400);
    let mut removed = 0usize;

    files.retain(|(path, modified)| {
        if let Ok(age) = now.duration_since(*modified)
            && age > max_age
            && fs::remove_file(path).is_ok()
        {
            removed += 1;
            return false;
        }
        true
    });

    if files.len() > max_files {
        files.sort_by_key(|(_, m)| *m);
        let excess = files.len() - max_files;
        for (path, _) in files.into_iter().take(excess) {
            if fs::remove_file(path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}
