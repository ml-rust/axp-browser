//! Asynchronous download manager streaming responses directly to `.part` files.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axp_browser_net::{
    ByteRangeSpec, NetworkClient, NetworkRequest, StreamingResponse, extract_download_filename,
    format_if_range_header, parse_response_content_range, sanitize_filename,
};
use axp_browser_proto::{DownloadProgressEvent, DownloadState, HostEvent};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};

use super::fs::{
    allocate_unique_part_path, apply_best_effort_quarantine, ensure_download_dir_safe,
    open_part_file, part_file_len, remove_part_file_if_present, resolve_default_download_dir,
    verify_path_not_symlink,
};
use super::store::{DownloadStore, StoredDownload};
use crate::error::HostError;

/// Default maximum permitted size for a single download (4 GiB).
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

const MIN_CONCURRENT_DOWNLOADS: u8 = 1;
const MAX_CONCURRENT_DOWNLOADS: u8 = 8;
const DEFAULT_CONCURRENT_DOWNLOADS: u8 = 4;
const MAX_WRITE_CHUNK_BYTES: usize = 64 * 1024;
const EVENT_THROTTLE_INTERVAL: Duration = Duration::from_millis(100);
const EVENT_THROTTLE_BYTES: u64 = 256 * 1024;
const PERSIST_THROTTLE_INTERVAL: Duration = Duration::from_secs(5);

/// Configuration governing [`DownloadManager`] paths, concurrency, and size limits.
#[derive(Debug, Clone)]
pub struct DownloadManagerConfig {
    /// Directory where completed downloads and `.part` staging files are written.
    pub download_dir: PathBuf,
    /// Maximum concurrent active downloads (clamped to `1..=8`).
    pub max_concurrent: u8,
    /// Maximum permitted byte length for any single download.
    pub max_download_bytes: u64,
}

impl Default for DownloadManagerConfig {
    fn default() -> Self {
        Self {
            download_dir: resolve_default_download_dir(None),
            max_concurrent: DEFAULT_CONCURRENT_DOWNLOADS,
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlSignal {
    Run,
    Pause,
    Cancel,
}

struct DownloadEntry {
    record: StoredDownload,
    speed_bps: u64,
    control_tx: watch::Sender<ControlSignal>,
}

struct TaskContext {
    id: u64,
    max_download_bytes: u64,
    store: Arc<DownloadStore>,
    client: Arc<NetworkClient>,
    event_tx: mpsc::Sender<HostEvent>,
    semaphore: Arc<Semaphore>,
    entries: Arc<Mutex<BTreeMap<u64, DownloadEntry>>>,
    control_rx: watch::Receiver<ControlSignal>,
}

/// Manages concurrent streaming downloads with pause/resume, throttling, and `redb` persistence.
pub struct DownloadManager {
    config: DownloadManagerConfig,
    store: Arc<DownloadStore>,
    client: Arc<NetworkClient>,
    event_tx: mpsc::Sender<HostEvent>,
    semaphore: Arc<Semaphore>,
    entries: Arc<Mutex<BTreeMap<u64, DownloadEntry>>>,
}

impl DownloadManager {
    /// Create a new [`DownloadManager`] loading existing history records from `store`.
    #[must_use]
    pub fn new(
        mut config: DownloadManagerConfig,
        store: DownloadStore,
        client: Arc<NetworkClient>,
        event_tx: mpsc::Sender<HostEvent>,
    ) -> Self {
        config.max_concurrent = config
            .max_concurrent
            .clamp(MIN_CONCURRENT_DOWNLOADS, MAX_CONCURRENT_DOWNLOADS);
        let permits = usize::from(config.max_concurrent);
        let mut initial_entries = BTreeMap::new();
        if let Ok(records) = store.list() {
            for mut record in records {
                if matches!(
                    record.state,
                    DownloadState::Queued | DownloadState::InProgress
                ) {
                    record.state = DownloadState::Paused;
                }
                let (control_tx, _rx) = watch::channel(ControlSignal::Pause);
                initial_entries.insert(
                    record.id,
                    DownloadEntry {
                        record,
                        speed_bps: 0,
                        control_tx,
                    },
                );
            }
        }
        Self {
            config,
            store: Arc::new(store),
            client,
            event_tx,
            semaphore: Arc::new(Semaphore::new(permits)),
            entries: Arc::new(Mutex::new(initial_entries)),
        }
    }

    /// Start a new streaming download from `url` and return its assigned identifier.
    pub async fn start_download(
        &self,
        url: &str,
        suggested_filename: Option<&str>,
    ) -> Result<u64, HostError> {
        validate_download_url(url)?;
        ensure_download_dir_safe(&self.config.download_dir)?;
        let filename = resolve_initial_filename(url, suggested_filename);
        let (dest_path, part_path) =
            allocate_unique_part_path(&self.config.download_dir, &filename)?;
        let id = self.store.allocate_id()?;
        let now_ms = now_epoch_ms();
        let display_name = dest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&filename)
            .to_owned();
        let record = StoredDownload {
            id,
            url: url.to_owned(),
            final_url: None,
            filename: display_name,
            dest_path: dest_path.display().to_string(),
            part_path: part_path.display().to_string(),
            bytes_received: 0,
            total_bytes: None,
            etag: None,
            last_modified: None,
            state: DownloadState::Queued,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        self.store.upsert(&record)?;
        let (control_tx, control_rx) = watch::channel(ControlSignal::Run);
        let event = record.to_progress_event(0);
        {
            let mut entries = self.entries.lock().await;
            entries.insert(
                id,
                DownloadEntry {
                    record,
                    speed_bps: 0,
                    control_tx,
                },
            );
        }
        emit_event(&self.event_tx, event);
        self.spawn_task(id, control_rx);
        Ok(id)
    }

    /// Request pausing an active or queued download.
    pub async fn pause(&self, id: u64) -> Result<(), HostError> {
        let entries = self.entries.lock().await;
        let entry = entries
            .get(&id)
            .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
        match entry.record.state {
            DownloadState::Queued | DownloadState::InProgress => {
                let _ = entry.control_tx.send(ControlSignal::Pause);
                Ok(())
            }
            DownloadState::Paused => Ok(()),
            _ => Err(HostError::InvalidInput(format!(
                "download {id} cannot be paused in its current state"
            ))),
        }
    }

    /// Resume a paused download from its saved byte offset using HTTP Range when supported.
    pub async fn resume(&self, id: u64) -> Result<(), HostError> {
        let (control_rx, event) = {
            let mut entries = self.entries.lock().await;
            let entry = entries
                .get_mut(&id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
            match entry.record.state {
                DownloadState::Queued | DownloadState::InProgress => return Ok(()),
                DownloadState::Paused => {}
                _ => {
                    return Err(HostError::InvalidInput(format!(
                        "download {id} cannot be resumed in its current state"
                    )));
                }
            }
            let _ = verify_path_not_symlink(Path::new(&entry.record.dest_path))?;
            let _ = verify_path_not_symlink(Path::new(&entry.record.part_path))?;
            let (tx, rx) = watch::channel(ControlSignal::Run);
            entry.control_tx = tx;
            entry.record.state = DownloadState::Queued;
            entry.record.updated_at_ms = now_epoch_ms();
            entry.speed_bps = 0;
            self.store.upsert(&entry.record)?;
            (rx, entry.record.to_progress_event(0))
        };
        emit_event(&self.event_tx, event);
        self.spawn_task(id, control_rx);
        Ok(())
    }

    /// Cancel an active, queued, paused, or failed download and remove its `.part` file.
    pub async fn cancel(&self, id: u64) -> Result<(), HostError> {
        let (was_active, part_path, event_opt) = {
            let mut entries = self.entries.lock().await;
            let entry = entries
                .get_mut(&id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
            match entry.record.state {
                DownloadState::Completed => {
                    return Err(HostError::InvalidInput(format!(
                        "download {id} is already completed"
                    )));
                }
                DownloadState::Canceled => return Ok(()),
                DownloadState::Queued | DownloadState::InProgress => {
                    let _ = entry.control_tx.send(ControlSignal::Cancel);
                    (true, PathBuf::from(&entry.record.part_path), None)
                }
                DownloadState::Paused | DownloadState::Failed { .. } => {
                    entry.record.state = DownloadState::Canceled;
                    entry.record.updated_at_ms = now_epoch_ms();
                    entry.speed_bps = 0;
                    self.store.upsert(&entry.record)?;
                    (
                        false,
                        PathBuf::from(&entry.record.part_path),
                        Some(entry.record.to_progress_event(0)),
                    )
                }
            }
        };
        if !was_active {
            remove_part_file_if_present(&part_path);
            if let Some(event) = event_opt {
                emit_event(&self.event_tx, event);
            }
        }
        Ok(())
    }

    /// Retry a failed or canceled download from byte 0.
    pub async fn retry(&self, id: u64) -> Result<(), HostError> {
        let (control_rx, event) = {
            let mut entries = self.entries.lock().await;
            let entry = entries
                .get_mut(&id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
            if !matches!(
                entry.record.state,
                DownloadState::Failed { .. } | DownloadState::Canceled
            ) {
                return Err(HostError::InvalidInput(format!(
                    "download {id} can only be retried from failed or canceled state"
                )));
            }
            let part_path = PathBuf::from(&entry.record.part_path);
            let _ = verify_path_not_symlink(Path::new(&entry.record.dest_path))?;
            let _ = verify_path_not_symlink(&part_path)?;
            remove_part_file_if_present(&part_path);
            let (tx, rx) = watch::channel(ControlSignal::Run);
            entry.control_tx = tx;
            entry.record.bytes_received = 0;
            entry.record.total_bytes = None;
            entry.record.etag = None;
            entry.record.last_modified = None;
            entry.record.state = DownloadState::Queued;
            entry.record.updated_at_ms = now_epoch_ms();
            entry.speed_bps = 0;
            self.store.upsert(&entry.record)?;
            (rx, entry.record.to_progress_event(0))
        };
        emit_event(&self.event_tx, event);
        self.spawn_task(id, control_rx);
        Ok(())
    }

    /// Remove all finished (`Completed`, `Canceled`, `Failed`) downloads from memory and storage.
    pub async fn clear_finished(&self) -> Result<(), HostError> {
        let _ = self.store.clear_finished()?;
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| !entry.record.is_terminal());
        Ok(())
    }

    /// Return a snapshot of all tracked downloads ordered by ascending identifier.
    pub async fn list(&self) -> Vec<DownloadProgressEvent> {
        let entries = self.entries.lock().await;
        entries
            .values()
            .map(|entry| entry.record.to_progress_event(entry.speed_bps))
            .collect()
    }

    fn spawn_task(&self, id: u64, control_rx: watch::Receiver<ControlSignal>) {
        let ctx = TaskContext {
            id,
            max_download_bytes: self.config.max_download_bytes,
            store: Arc::clone(&self.store),
            client: Arc::clone(&self.client),
            event_tx: self.event_tx.clone(),
            semaphore: Arc::clone(&self.semaphore),
            entries: Arc::clone(&self.entries),
            control_rx,
        };
        let _handle = tokio::spawn(run_download_task(ctx));
    }

    #[cfg(test)]
    pub(crate) fn store_write_count(&self) -> u64 {
        self.store.write_count()
    }
}

async fn run_download_task(mut ctx: TaskContext) {
    let permit = tokio::select! {
        biased;
        changed = wait_for_stop(&mut ctx.control_rx) => {
            handle_stop_signal(&ctx, changed, None, None).await;
            return;
        }
        acquired = ctx.semaphore.clone().acquire_owned() => match acquired {
            Ok(p) => p,
            Err(_) => {
                fail_download(&ctx, "download scheduler closed".to_owned(), false).await;
                return;
            }
        }
    };
    let _permit = permit;
    let current = *ctx.control_rx.borrow();
    if current != ControlSignal::Run {
        handle_stop_signal(&ctx, current, None, None).await;
        return;
    }
    let Some(record) = ctx
        .entries
        .lock()
        .await
        .get(&ctx.id)
        .map(|e| e.record.clone())
    else {
        return;
    };
    let part_path = PathBuf::from(&record.part_path);
    let dest_path = PathBuf::from(&record.dest_path);
    let disk_len = match verify_path_not_symlink(&dest_path).and_then(|_| part_file_len(&part_path))
    {
        Ok(len) => len,
        Err(err) => {
            fail_download(&ctx, err.to_string(), true).await;
            return;
        }
    };
    let resume_offset = if record.bytes_received > 0 && disk_len > 0 {
        record.bytes_received.min(disk_len)
    } else {
        0
    };
    let request = build_download_request(&record, resume_offset);
    set_state_and_persist(&ctx, DownloadState::InProgress, resume_offset).await;
    let resp = tokio::select! {
        biased;
        changed = wait_for_stop(&mut ctx.control_rx) => {
            handle_stop_signal(&ctx, changed, Some(resume_offset), None).await;
            return;
        }
        res = ctx.client.send_stream(&request) => match res {
            Ok(resp) => resp,
            Err(err) => {
                fail_download(&ctx, err.to_string(), false).await;
                return;
            }
        }
    };
    stream_response_to_part(&mut ctx, resp, &dest_path, &part_path, resume_offset).await;
}

struct StreamMeta {
    offset: u64,
    total_bytes: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
    final_url: String,
    truncate: bool,
}

fn inspect_response_meta(
    resp: &StreamingResponse,
    resume_offset: u64,
    max_download_bytes: u64,
) -> Result<StreamMeta, String> {
    let status = resp.status();
    let etag = resp.header("etag").map(str::to_owned);
    let last_modified = resp.header("last-modified").map(str::to_owned);
    let final_url = resp.final_url().to_owned();
    let (offset, total_bytes, truncate) = if status == 206 && resume_offset > 0 {
        let cr = parse_response_content_range(resp.headers())
            .map_err(|err| format!("invalid Content-Range header: {err}"))?
            .ok_or_else(|| "missing Content-Range header for 206 response".to_owned())?;
        if cr.start != resume_offset {
            return Err(format!(
                "mismatched Content-Range start offset: expected {resume_offset}, got {}",
                cr.start
            ));
        }
        (resume_offset, cr.total, false)
    } else if status == 200 {
        let total = resp
            .header("content-length")
            .and_then(|v| v.trim().parse::<u64>().ok());
        (0, total, true)
    } else {
        return Err(format!("unexpected HTTP status {status}"));
    };
    if let Some(total) = total_bytes
        && total > max_download_bytes
    {
        return Err(format!(
            "download size {total} exceeds limit {max_download_bytes}"
        ));
    }
    Ok(StreamMeta {
        offset,
        total_bytes,
        etag,
        last_modified,
        final_url,
        truncate,
    })
}

async fn stream_response_to_part(
    ctx: &mut TaskContext,
    mut resp: StreamingResponse,
    dest_path: &Path,
    part_path: &Path,
    resume_offset: u64,
) {
    let meta = match inspect_response_meta(&resp, resume_offset, ctx.max_download_bytes) {
        Ok(m) => m,
        Err(reason) => return fail_download(ctx, reason, false).await,
    };
    let mut file = match open_part_file(part_path, meta.truncate) {
        Ok(f) => f,
        Err(err) => return fail_download(ctx, err.to_string(), false).await,
    };
    let mut offset = meta.offset;
    let started_at = Instant::now();
    let started_bytes = offset;
    let mut last_emit = Instant::now();
    let mut last_emit_bytes = offset;
    let mut last_persist = Instant::now();
    update_progress_metadata(ctx, offset, &meta, 0).await;
    loop {
        let chunk_res = tokio::select! {
            biased;
            changed = wait_for_stop(&mut ctx.control_rx) => {
                let _ = file.flush();
                drop(file);
                handle_stop_signal(ctx, changed, Some(offset), Some(&meta)).await;
                return;
            }
            next = resp.next_chunk() => next,
        };
        let chunk = match chunk_res {
            Ok(Some(bytes)) => bytes,
            Ok(None) => break,
            Err(err) => {
                let _ = file.flush();
                drop(file);
                return fail_download(ctx, err.to_string(), false).await;
            }
        };
        if let Err(reason) =
            write_bounded_chunk(&mut file, &chunk, &mut offset, ctx.max_download_bytes)
        {
            drop(file);
            remove_part_file_if_present(part_path);
            return fail_download(ctx, reason, false).await;
        }

        let speed_bps =
            compute_speed_bps(offset.saturating_sub(started_bytes), started_at.elapsed());
        let should_emit = last_emit.elapsed() >= EVENT_THROTTLE_INTERVAL
            || offset.saturating_sub(last_emit_bytes) >= EVENT_THROTTLE_BYTES;
        let should_persist = last_persist.elapsed() >= PERSIST_THROTTLE_INTERVAL;

        if should_emit || should_persist {
            let record = update_progress_metadata(ctx, offset, &meta, speed_bps).await;
            if let Some(rec) = record {
                if should_emit {
                    emit_event(&ctx.event_tx, rec.to_progress_event(speed_bps));
                    last_emit = Instant::now();
                    last_emit_bytes = offset;
                }
                if should_persist {
                    let _ = ctx.store.upsert(&rec);
                    last_persist = Instant::now();
                }
            }
        }
    }

    finalize_completed_download(ctx, file, dest_path, part_path, offset, &meta).await;
}

fn write_bounded_chunk(
    file: &mut std::fs::File,
    chunk: &[u8],
    offset: &mut u64,
    max_download_bytes: u64,
) -> Result<(), String> {
    for slice in chunk.chunks(MAX_WRITE_CHUNK_BYTES) {
        let len = u64::try_from(slice.len()).unwrap_or(u64::MAX);
        let next = offset
            .checked_add(len)
            .ok_or_else(|| "download size overflow".to_owned())?;
        if next > max_download_bytes {
            return Err(format!(
                "download size exceeds limit {max_download_bytes} bytes"
            ));
        }
        file.write_all(slice)
            .map_err(|err| format!("failed to write download chunk: {err}"))?;
        *offset = next;
    }
    Ok(())
}

async fn finalize_completed_download(
    ctx: &TaskContext,
    mut file: std::fs::File,
    dest_path: &Path,
    part_path: &Path,
    final_bytes: u64,
    meta: &StreamMeta,
) {
    if let Err(err) = file.flush().and_then(|()| file.sync_all()) {
        return fail_download(ctx, format!("failed to sync download file: {err}"), false).await;
    }
    drop(file);
    if let Err(err) =
        verify_path_not_symlink(dest_path).and_then(|_| verify_path_not_symlink(part_path))
    {
        return fail_download(ctx, err.to_string(), false).await;
    }
    if let Err(err) = std::fs::rename(part_path, dest_path) {
        return fail_download(
            ctx,
            format!("failed to finalize download file: {err}"),
            false,
        )
        .await;
    }
    apply_best_effort_quarantine(dest_path, &meta.final_url);
    let (record, event) = {
        let mut entries = ctx.entries.lock().await;
        let Some(entry) = entries.get_mut(&ctx.id) else {
            return;
        };
        entry.record.bytes_received = final_bytes;
        entry.record.total_bytes = Some(final_bytes);
        apply_stream_meta(&mut entry.record, meta);
        entry.record.state = DownloadState::Completed;
        entry.record.updated_at_ms = now_epoch_ms();
        entry.speed_bps = 0;
        (entry.record.clone(), entry.record.to_progress_event(0))
    };
    let _ = ctx.store.upsert(&record);
    emit_event(&ctx.event_tx, event);
}

async fn wait_for_stop(rx: &mut watch::Receiver<ControlSignal>) -> ControlSignal {
    loop {
        let current = *rx.borrow_and_update();
        if current != ControlSignal::Run {
            return current;
        }
        if rx.changed().await.is_err() {
            return ControlSignal::Cancel;
        }
    }
}

async fn handle_stop_signal(
    ctx: &TaskContext,
    signal: ControlSignal,
    bytes_received: Option<u64>,
    meta: Option<&StreamMeta>,
) {
    let (record, event) = {
        let mut entries = ctx.entries.lock().await;
        let Some(entry) = entries.get_mut(&ctx.id) else {
            return;
        };
        if let Some(bytes) = bytes_received {
            entry.record.bytes_received = bytes;
        }
        if let Some(m) = meta {
            apply_stream_meta(&mut entry.record, m);
        }
        entry.record.updated_at_ms = now_epoch_ms();
        entry.speed_bps = 0;
        entry.record.state = match signal {
            ControlSignal::Pause | ControlSignal::Run => DownloadState::Paused,
            ControlSignal::Cancel => {
                remove_part_file_if_present(Path::new(&entry.record.part_path));
                DownloadState::Canceled
            }
        };
        (entry.record.clone(), entry.record.to_progress_event(0))
    };
    let _ = ctx.store.upsert(&record);
    emit_event(&ctx.event_tx, event);
}

async fn set_state_and_persist(ctx: &TaskContext, state: DownloadState, bytes_received: u64) {
    let (record, event) = {
        let mut entries = ctx.entries.lock().await;
        let Some(entry) = entries.get_mut(&ctx.id) else {
            return;
        };
        entry.record.state = state;
        entry.record.bytes_received = bytes_received;
        entry.record.updated_at_ms = now_epoch_ms();
        (
            entry.record.clone(),
            entry.record.to_progress_event(entry.speed_bps),
        )
    };
    let _ = ctx.store.upsert(&record);
    emit_event(&ctx.event_tx, event);
}

async fn fail_download(ctx: &TaskContext, reason: String, remove_part: bool) {
    let (record, event) = {
        let mut entries = ctx.entries.lock().await;
        let Some(entry) = entries.get_mut(&ctx.id) else {
            return;
        };
        if remove_part {
            remove_part_file_if_present(Path::new(&entry.record.part_path));
        }
        entry.record.state = DownloadState::Failed { reason };
        entry.record.updated_at_ms = now_epoch_ms();
        entry.speed_bps = 0;
        (entry.record.clone(), entry.record.to_progress_event(0))
    };
    let _ = ctx.store.upsert(&record);
    emit_event(&ctx.event_tx, event);
}

fn apply_stream_meta(record: &mut StoredDownload, meta: &StreamMeta) {
    if meta.total_bytes.is_some() {
        record.total_bytes = meta.total_bytes;
    }
    record.final_url = Some(meta.final_url.clone());
    if let Some(etag) = &meta.etag {
        record.etag = Some(etag.clone());
    }
    if let Some(lm) = &meta.last_modified {
        record.last_modified = Some(lm.clone());
    }
}

async fn update_progress_metadata(
    ctx: &TaskContext,
    offset: u64,
    meta: &StreamMeta,
    speed_bps: u64,
) -> Option<StoredDownload> {
    let mut entries = ctx.entries.lock().await;
    let entry = entries.get_mut(&ctx.id)?;
    entry.record.bytes_received = offset;
    apply_stream_meta(&mut entry.record, meta);
    entry.record.updated_at_ms = now_epoch_ms();
    entry.speed_bps = speed_bps;
    Some(entry.record.clone())
}

fn build_download_request(record: &StoredDownload, resume_offset: u64) -> NetworkRequest {
    let mut req = NetworkRequest::get(&record.url);
    if resume_offset > 0 {
        req.headers.push(
            ByteRangeSpec::Explicit {
                start: resume_offset,
                end: None,
            }
            .to_header(),
        );
        if let Some(validator) = record.etag.as_deref().or(record.last_modified.as_deref())
            && let Ok(if_range) = format_if_range_header(validator)
        {
            req.headers.push(if_range);
        }
    }
    req
}

fn resolve_initial_filename(url: &str, suggested_filename: Option<&str>) -> String {
    if let Some(suggested) = suggested_filename
        && let Ok(clean) = sanitize_filename(suggested)
    {
        return clean;
    }
    extract_download_filename(None, url)
}

fn validate_download_url(raw: &str) -> Result<(), HostError> {
    let parsed = url::Url::parse(raw)
        .map_err(|err| HostError::InvalidInput(format!("invalid url: {err}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(HostError::InvalidInput(format!(
            "unsupported download scheme: {other}"
        ))),
    }
}

fn emit_event(tx: &mpsc::Sender<HostEvent>, event: DownloadProgressEvent) {
    let _ = tx.try_send(HostEvent::DownloadUpdated(event));
}

fn compute_speed_bps(bytes: u64, elapsed: Duration) -> u64 {
    let ms = u64::try_from(elapsed.as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    bytes.saturating_mul(1000) / ms
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use axp_browser_net::{IpFilterPolicy, NetworkClientConfig, sha256_hex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "axp-browser-dl-mgr-{label}-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn loopback_client() -> Arc<NetworkClient> {
        let cfg = NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            request_timeout: Duration::from_secs(15),
            ..NetworkClientConfig::default()
        };
        Arc::new(NetworkClient::new(cfg).expect("loopback client"))
    }

    fn deterministic_payload(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| u8::try_from((i * 31 + 17) % 251).unwrap_or(0))
            .collect()
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = vec![0u8; 4096];
        let mut total = 0usize;
        loop {
            let n = stream.read(&mut buf[total..]).await.expect("read req");
            if n == 0 {
                break;
            }
            total += n;
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf[..total]).to_string()
    }

    fn parse_range_start(req: &str) -> Option<usize> {
        for line in req.lines() {
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("range")
                && let Some(rest) = val.trim().strip_prefix("bytes=")
                && let Some((start, _)) = rest.split_once('-')
            {
                return start.trim().parse::<usize>().ok();
            }
        }
        None
    }

    async fn wait_for_state(
        mgr: &DownloadManager,
        id: u64,
        predicate: impl Fn(&DownloadState) -> bool,
    ) -> DownloadProgressEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = mgr.list().await.into_iter().find(|e| e.id == id)
                && predicate(&ev.state)
            {
                return ev;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for download state"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    #[tokio::test]
    async fn streams_loopback_and_verifies_sha256() {
        let payload = deterministic_payload(512 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let _req = read_http_request(&mut stream).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(header.as_bytes())
                .await
                .expect("write hdr");
            for chunk in body.chunks(32 * 1024) {
                stream.write_all(chunk).await.expect("write chunk");
            }
        });

        let dir = temp_dir("stream-sha");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 2,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let url = format!("http://{addr}/payload.bin");
        let id = mgr
            .start_download(&url, Some("payload.bin"))
            .await
            .expect("start");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        assert_eq!(done.bytes_received, payload.len() as u64);
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(sha256_hex(&saved), expected_sha);
        // Only Queued + InProgress + Completed writes (plus 0 periodic writes <5s).
        assert!(mgr.store_write_count() <= 4);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pause_and_resume_with_http_206_partial_content() {
        let payload = deterministic_payload(256 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();
        let saw_range = Arc::new(AtomicBool::new(false));
        let saw_range_srv = Arc::clone(&saw_range);

        let server = tokio::spawn(async move {
            // First request: slow stream so caller can pause mid-transfer.
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let _r1 = read_http_request(&mut s1).await;
            let h1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s1.write_all(h1.as_bytes()).await;
            for chunk in body.chunks(16 * 1024) {
                if s1.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            drop(s1);

            // Second request: serve 206 Partial Content from Range offset.
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let r2 = read_http_request(&mut s2).await;
            let start = parse_range_start(&r2).unwrap_or(0);
            if start > 0 && r2.to_ascii_lowercase().contains("if-range: \"resume-v1\"") {
                saw_range_srv.store(true, Ordering::SeqCst);
            }
            let slice = &body[start..];
            let end = body.len().saturating_sub(1);
            let h2 = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\n",
                slice.len(),
                body.len()
            );
            s2.write_all(h2.as_bytes()).await.expect("write h2");
            s2.write_all(slice).await.expect("write slice");
        });

        let dir = temp_dir("resume-206");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 1,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let id = mgr
            .start_download(&format!("http://{addr}/big.bin"), Some("big.bin"))
            .await
            .expect("start");
        wait_for_state(&mgr, id, |s| matches!(s, DownloadState::InProgress)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        mgr.pause(id).await.expect("pause");
        let paused = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Paused)).await;
        assert!(paused.bytes_received > 0 && paused.bytes_received < payload.len() as u64);

        mgr.resume(id).await.expect("resume");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        assert!(saw_range.load(Ordering::SeqCst));
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(sha256_hex(&saved), expected_sha);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_falls_back_to_200_truncate_and_restarts() {
        let payload = deterministic_payload(192 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();

        let server = tokio::spawn(async move {
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let _r1 = read_http_request(&mut s1).await;
            let h1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"old\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s1.write_all(h1.as_bytes()).await;
            for chunk in body.chunks(16 * 1024) {
                if s1.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            drop(s1);

            // Second request ignores Range and returns 200 OK full body.
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let _r2 = read_http_request(&mut s2).await;
            let h2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"new\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            s2.write_all(h2.as_bytes()).await.expect("write h2");
            s2.write_all(&body).await.expect("write full body");
        });

        let dir = temp_dir("resume-200");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 1,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let id = mgr
            .start_download(&format!("http://{addr}/fallback.bin"), Some("fallback.bin"))
            .await
            .expect("start");
        wait_for_state(&mgr, id, |s| matches!(s, DownloadState::InProgress)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        mgr.pause(id).await.expect("pause");
        let paused = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Paused)).await;
        assert!(paused.bytes_received > 0);

        mgr.resume(id).await.expect("resume");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(saved.len(), payload.len());
        assert_eq!(sha256_hex(&saved), expected_sha);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
