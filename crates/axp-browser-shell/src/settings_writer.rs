//! Off-UI-thread atomic settings persistence with snapshot coalescing.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};

use axp_browser_proto::{BrowserSettings, check_path_not_symlink};

/// Bounded channel capacity for queued settings writes.
pub const SETTINGS_WRITER_CAPACITY: usize = 16;

const SETTINGS_FILE_NAME: &str = "settings.json";
const SETTINGS_TMP_FILE_NAME: &str = "settings.json.tmp";

/// Callback invoked when settings persistence or queueing encounters an error.
pub type SettingsErrorCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Snapshot write request submitted to [`SettingsWriter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsWriteRequest {
    /// Target browser data directory holding `settings.json`.
    pub data_dir: PathBuf,
    /// Complete settings snapshot to persist atomically.
    pub settings: BrowserSettings,
}

/// Background worker that coalesces and atomically persists [`BrowserSettings`].
pub struct SettingsWriter {
    tx: Option<SyncSender<SettingsWriteRequest>>,
    worker: Option<std::thread::JoinHandle<()>>,
    on_error: Option<SettingsErrorCallback>,
}

impl fmt::Debug for SettingsWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsWriter")
            .field("active", &self.tx.is_some())
            .finish()
    }
}

impl SettingsWriter {
    /// Spawn a dedicated background thread draining bounded [`SettingsWriteRequest`]s.
    pub fn spawn(on_error: Option<SettingsErrorCallback>) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<SettingsWriteRequest>(SETTINGS_WRITER_CAPACITY);
        let worker_error = on_error.clone();
        let worker = std::thread::Builder::new()
            .name("axp-shell-settings-io".to_owned())
            .spawn(move || run_writer_loop(rx, worker_error))
            .map_err(|err| format!("settings writer thread spawn failed: {err}"))?;

        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            on_error,
        })
    }

    /// Enqueue a [`BrowserSettings`] snapshot for off-UI-thread atomic persistence.
    pub fn write(&self, data_dir: PathBuf, settings: BrowserSettings) -> Result<(), String> {
        self.enqueue(SettingsWriteRequest { data_dir, settings })
    }

    /// Enqueue a [`SettingsWriteRequest`] onto the bounded writer channel.
    pub fn enqueue(&self, request: SettingsWriteRequest) -> Result<(), String> {
        let Some(tx) = self.tx.as_ref() else {
            let msg = "settings writer is closed".to_owned();
            report_error(self.on_error.as_ref(), &msg);
            return Err(msg);
        };
        if let Err(err) = tx.try_send(request) {
            let msg = format!("settings writer queue rejected snapshot: {err}");
            report_error(self.on_error.as_ref(), &msg);
            return Err(msg);
        }
        Ok(())
    }
}

impl Drop for SettingsWriter {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Atomically write `settings` to `<data_dir>/settings.json.tmp`, call `sync_all()`,
/// and rename over `<data_dir>/settings.json`.
pub fn write_settings_atomic(data_dir: &Path, settings: &BrowserSettings) -> Result<(), String> {
    if !check_path_not_symlink(data_dir).map_err(|err| err.to_string())? {
        fs::create_dir_all(data_dir)
            .map_err(|err| format!("create settings directory failed: {err}"))?;
    }

    let settings_path = data_dir.join(SETTINGS_FILE_NAME);
    let _ = check_path_not_symlink(&settings_path).map_err(|err| err.to_string())?;

    let tmp_path = data_dir.join(SETTINGS_TMP_FILE_NAME);
    if check_path_not_symlink(&tmp_path).map_err(|err| err.to_string())? {
        fs::remove_file(&tmp_path)
            .map_err(|err| format!("remove stale settings temp file failed: {err}"))?;
    }

    let payload = serde_json::to_vec_pretty(settings)
        .map_err(|err| format!("serialize settings failed: {err}"))?;

    if let Err(err) = write_temp_and_sync(&tmp_path, &payload) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &settings_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("rename settings temp file failed: {err}"));
    }
    Ok(())
}

fn write_temp_and_sync(tmp_path: &Path, payload: &[u8]) -> Result<(), String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(tmp_path)
        .map_err(|err| format!("open settings temp file failed: {err}"))?;
    file.write_all(payload)
        .map_err(|err| format!("write settings temp file failed: {err}"))?;
    file.sync_all()
        .map_err(|err| format!("sync settings temp file failed: {err}"))?;
    Ok(())
}

fn coalesce_requests(requests: Vec<SettingsWriteRequest>) -> Vec<SettingsWriteRequest> {
    let mut coalesced: Vec<SettingsWriteRequest> = Vec::new();
    for req in requests {
        if let Some(existing) = coalesced
            .iter_mut()
            .find(|entry| entry.data_dir == req.data_dir)
        {
            existing.settings = req.settings;
        } else {
            coalesced.push(req);
        }
    }
    coalesced
}

fn run_writer_loop(
    rx: mpsc::Receiver<SettingsWriteRequest>,
    on_error: Option<SettingsErrorCallback>,
) {
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(next) = rx.try_recv() {
            batch.push(next);
        }
        for req in coalesce_requests(batch) {
            if let Err(err) = write_settings_atomic(&req.data_dir, &req.settings) {
                report_error(on_error.as_ref(), &err);
            }
        }
    }
}

fn report_error(callback: Option<&SettingsErrorCallback>, message: &str) {
    if let Some(cb) = callback {
        cb(message.to_owned());
    } else {
        eprintln!("axp-browser settings persistence error: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::{ThemePreference, load_settings};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_dir(label: &str) -> PathBuf {
        let pid = std::process::id();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("axp-shell-settings-writer-{label}-{pid}-{seq}"))
    }

    #[test]
    fn coalesces_superseded_snapshots_per_directory() {
        let dir_a = PathBuf::from("/tmp/a");
        let dir_b = PathBuf::from("/tmp/b");
        let first = BrowserSettings {
            default_zoom_percent: 90,
            ..BrowserSettings::default()
        };
        let second = BrowserSettings {
            default_zoom_percent: 125,
            ..BrowserSettings::default()
        };
        let other = BrowserSettings {
            theme: ThemePreference::Dark,
            ..BrowserSettings::default()
        };

        let out = coalesce_requests(vec![
            SettingsWriteRequest {
                data_dir: dir_a.clone(),
                settings: first,
            },
            SettingsWriteRequest {
                data_dir: dir_b.clone(),
                settings: other.clone(),
            },
            SettingsWriteRequest {
                data_dir: dir_a.clone(),
                settings: second.clone(),
            },
        ]);

        assert_eq!(out.len(), 2);
        assert_eq!(out[0].data_dir, dir_a);
        assert_eq!(out[0].settings, second);
        assert_eq!(out[1].data_dir, dir_b);
        assert_eq!(out[1].settings, other);
    }

    #[test]
    fn writer_persists_latest_snapshot_atomically_on_drop() {
        let dir = unique_dir("persist");
        let errors = Arc::new(Mutex::new(Vec::new()));
        let err_sink = Arc::clone(&errors);
        let cb: SettingsErrorCallback = Arc::new(move |msg| {
            if let Ok(mut guard) = err_sink.lock() {
                guard.push(msg);
            }
        });

        {
            let writer = SettingsWriter::spawn(Some(cb)).expect("spawn writer");
            for zoom in [90u16, 100, 115, 130] {
                let settings = BrowserSettings {
                    default_zoom_percent: zoom,
                    ..BrowserSettings::default()
                };
                writer
                    .write(dir.clone(), settings)
                    .expect("enqueue settings");
            }
        }

        let loaded = load_settings(&dir).expect("load persisted settings");
        assert_eq!(loaded.default_zoom_percent, 130);
        assert!(!dir.join(SETTINGS_TMP_FILE_NAME).exists());
        assert!(errors.lock().expect("lock errors").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_reports_io_error_via_callback() {
        let base = unique_dir("err");
        fs::create_dir_all(&base).expect("create base");
        let not_a_dir = base.join("file-blocker");
        fs::write(&not_a_dir, b"not a directory").expect("write blocker");

        let errors = Arc::new(Mutex::new(Vec::new()));
        let err_sink = Arc::clone(&errors);
        let cb: SettingsErrorCallback = Arc::new(move |msg| {
            if let Ok(mut guard) = err_sink.lock() {
                guard.push(msg);
            }
        });

        {
            let writer = SettingsWriter::spawn(Some(cb)).expect("spawn writer");
            writer
                .write(not_a_dir.clone(), BrowserSettings::default())
                .expect("enqueue");
        }

        let recorded = errors.lock().expect("lock errors");
        assert_eq!(recorded.len(), 1);
        assert!(!recorded[0].is_empty());

        let _ = fs::remove_dir_all(&base);
    }
}
