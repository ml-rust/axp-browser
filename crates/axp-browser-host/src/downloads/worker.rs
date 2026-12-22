//! Download worker task and streaming response execution helpers.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axp_browser_net::{
    ByteRangeSpec, NetworkRequest, StreamingResponse, extract_download_filename,
    format_if_range_header, parse_response_content_range,
};
use axp_browser_proto::{DownloadProgressEvent, DownloadState, HostEvent};
use tokio::sync::{mpsc, watch};

use super::fs::{
    allocate_unique_part_path, apply_best_effort_quarantine, open_part_file, part_file_len,
    remove_part_file_if_present, verify_path_not_symlink,
};
use super::manager::{
    ControlSignal, TaskContext, emit_state_event, now_epoch_ms, persist_upsert, remove_part_async,
    spawn_blocking_res,
};
use super::store::StoredDownload;
use crate::error::HostError;

const MAX_WRITE_CHUNK_BYTES: usize = 64 * 1024;
const EVENT_THROTTLE_INTERVAL: Duration = Duration::from_millis(100);
const EVENT_THROTTLE_BYTES: u64 = 256 * 1024;
const PERSIST_THROTTLE_INTERVAL: Duration = Duration::from_secs(5);

pub(super) async fn run_download_task(mut ctx: TaskContext) {
    let _permit = tokio::select! {
        biased;
        changed = wait_for_stop(&mut ctx.control_rx) => {
            return handle_stop_signal(&ctx, changed, None, None).await;
        }
        acquired = ctx.semaphore.clone().acquire_owned() => match acquired {
            Ok(p) => p,
            Err(_) => return fail_download(&ctx, "download scheduler closed".to_owned(), false).await,
        }
    };
    let current = *ctx.control_rx.borrow();
    if current != ControlSignal::Run {
        return handle_stop_signal(&ctx, current, None, None).await;
    }
    let Some((record, has_suggested)) = ctx
        .entries
        .lock()
        .await
        .get(&ctx.id)
        .map(|e| (e.record.clone(), e.has_suggested_filename))
    else {
        return;
    };
    let (dest_path, part_path) = (
        PathBuf::from(&record.dest_path),
        PathBuf::from(&record.part_path),
    );
    let (dest_check, part_check) = (dest_path.clone(), part_path.clone());
    let disk_len = match spawn_blocking_res(move || {
        let _ = verify_path_not_symlink(&dest_check)?;
        part_file_len(&part_check)
    })
    .await
    {
        Ok(len) => len,
        Err(err) => return fail_download(&ctx, err.to_string(), true).await,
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
            return handle_stop_signal(&ctx, changed, Some(resume_offset), None).await;
        }
        res = ctx.client.send_stream(&request) => match res {
            Ok(r) => r,
            Err(err) => return fail_download(&ctx, err.to_string(), false).await,
        }
    };
    stream_response_to_part(
        &mut ctx,
        resp,
        dest_path,
        part_path,
        resume_offset,
        &record.url,
        has_suggested,
    )
    .await;
}

#[derive(Clone)]
struct StreamMeta {
    offset: u64,
    total_bytes: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
    content_disposition: Option<String>,
    final_url: String,
    truncate: bool,
}

impl StreamMeta {
    fn clone_with_total(&self, total: u64) -> Self {
        let mut copy = self.clone();
        copy.total_bytes = Some(total);
        copy
    }
}

fn inspect_response_meta(
    resp: &StreamingResponse,
    resume_offset: u64,
    max_download_bytes: u64,
) -> Result<StreamMeta, String> {
    let status = resp.status();
    let etag = resp.header("etag").map(str::to_owned);
    let last_modified = resp.header("last-modified").map(str::to_owned);
    let content_disposition = resp.header("content-disposition").map(str::to_owned);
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
        content_disposition,
        final_url,
        truncate,
    })
}

async fn maybe_apply_content_disposition_path(
    ctx: &TaskContext,
    meta: &StreamMeta,
    request_url: &str,
    dest_path: &mut PathBuf,
    part_path: &mut PathBuf,
    resume_offset: u64,
    has_suggested_filename: bool,
) -> Result<(), HostError> {
    if has_suggested_filename || resume_offset != 0 || !meta.truncate {
        return Ok(());
    }
    let Some(cd) = meta.content_disposition.as_deref() else {
        return Ok(());
    };
    let cd_filename = extract_download_filename(Some(cd), request_url);
    if cd_filename == extract_download_filename(None, request_url) {
        return Ok(());
    }
    let (dir, old_part, name) = (
        ctx.download_dir.clone(),
        part_path.clone(),
        cd_filename.clone(),
    );
    let (new_dest, new_part) = spawn_blocking_res(move || {
        let (new_dest, new_part) = allocate_unique_part_path(&dir, &name)?;
        if new_dest.parent() != new_part.parent() || new_dest.parent() != old_part.parent() {
            remove_part_file_if_present(&new_part);
            return Err(HostError::Storage(
                "download destination directory mismatch".to_owned(),
            ));
        }
        remove_part_file_if_present(&old_part);
        Ok((new_dest, new_part))
    })
    .await?;
    let display_name = new_dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&cd_filename)
        .to_owned();
    (*dest_path, *part_path) = (new_dest, new_part);
    if let Some(entry) = ctx.entries.lock().await.get_mut(&ctx.id) {
        entry.record.filename = display_name;
        entry.record.dest_path = dest_path.display().to_string();
        entry.record.part_path = part_path.display().to_string();
    }
    Ok(())
}

const WRITE_BATCH_BYTES: usize = 256 * 1024;

fn checked_downloaded_bytes(
    offset: u64,
    buf_len: usize,
    chunk_len: usize,
    max_bytes: u64,
) -> Result<u64, String> {
    let total = offset
        .checked_add(u64::try_from(buf_len).unwrap_or(u64::MAX))
        .and_then(|v| v.checked_add(u64::try_from(chunk_len).unwrap_or(u64::MAX)))
        .ok_or_else(|| "download size overflow".to_owned())?;
    if total > max_bytes {
        return Err(format!("download size exceeds limit {max_bytes} bytes"));
    }
    Ok(total)
}

async fn flush_buf_if_nonempty(
    file: std::fs::File,
    offset: u64,
    buf: Vec<u8>,
    max_bytes: u64,
    part_path: &Path,
) -> Result<(std::fs::File, u64), String> {
    if buf.is_empty() {
        return Ok((file, offset));
    }
    write_chunk_blocking(file, buf, offset, max_bytes, part_path).await
}

async fn flush_and_drop_file(mut file: std::fs::File) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = file.flush();
        drop(file);
    })
    .await;
}

async fn write_chunk_blocking(
    mut file: std::fs::File,
    chunk: impl AsRef<[u8]> + Send + 'static,
    mut offset: u64,
    max_bytes: u64,
    part_path: &Path,
) -> Result<(std::fs::File, u64), String> {
    let outcome = tokio::task::spawn_blocking(move || {
        let res = write_bounded_chunk(&mut file, chunk.as_ref(), &mut offset, max_bytes);
        (file, offset, res)
    })
    .await;
    match outcome {
        Ok((returned_file, next_offset, Ok(()))) => Ok((returned_file, next_offset)),
        Ok((returned_file, _, Err(reason))) => {
            flush_and_drop_file(returned_file).await;
            remove_part_async(part_path.to_path_buf()).await;
            Err(reason)
        }
        Err(join_err) => {
            remove_part_async(part_path.to_path_buf()).await;
            Err(format!("download write task failed: {join_err}"))
        }
    }
}

async fn stream_response_to_part(
    ctx: &mut TaskContext,
    mut resp: StreamingResponse,
    mut dest_path: PathBuf,
    mut part_path: PathBuf,
    resume_offset: u64,
    request_url: &str,
    has_suggested_filename: bool,
) {
    let meta = match inspect_response_meta(&resp, resume_offset, ctx.max_download_bytes) {
        Ok(m) => m,
        Err(reason) => return fail_download(ctx, reason, false).await,
    };
    if let Err(err) = maybe_apply_content_disposition_path(
        ctx,
        &meta,
        request_url,
        &mut dest_path,
        &mut part_path,
        resume_offset,
        has_suggested_filename,
    )
    .await
    {
        return fail_download(ctx, err.to_string(), false).await;
    }
    let open_path = part_path.clone();
    let truncate = meta.truncate;
    let file = match spawn_blocking_res(move || open_part_file(&open_path, truncate)).await {
        Ok(f) => f,
        Err(err) => return fail_download(ctx, err.to_string(), false).await,
    };
    let offset = meta.offset;
    update_progress_metadata(ctx, offset, &meta, 0).await;
    let Some((file, next_offset)) =
        pump_download_chunks(ctx, &mut resp, file, offset, &meta, &part_path).await
    else {
        return;
    };
    finalize_completed_download(ctx, file, &dest_path, &part_path, next_offset, &meta).await;
}

async fn pump_download_chunks(
    ctx: &mut TaskContext,
    resp: &mut StreamingResponse,
    mut file: std::fs::File,
    mut offset: u64,
    meta: &StreamMeta,
    part_path: &Path,
) -> Option<(std::fs::File, u64)> {
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BATCH_BYTES);
    let started_at = Instant::now();
    let started_bytes = offset;
    let mut last_emit = Instant::now();
    let mut last_emit_bytes = offset;
    let mut last_persist = Instant::now();
    loop {
        let chunk_res = tokio::select! {
            biased;
            changed = wait_for_stop(&mut ctx.control_rx) => {
                let (f, next) = match flush_buf_if_nonempty(file, offset, buf, ctx.max_download_bytes, part_path).await {
                    Ok(pair) => pair,
                    Err(reason) => { fail_download(ctx, reason, false).await; return None; }
                };
                flush_and_drop_file(f).await;
                handle_stop_signal(ctx, changed, Some(next), Some(meta)).await;
                return None;
            }
            next = resp.next_chunk() => next,
        };
        let chunk = match chunk_res {
            Ok(Some(bytes)) => bytes,
            Ok(None) => break,
            Err(err) => {
                flush_and_drop_file(file).await;
                fail_download(ctx, err.to_string(), false).await;
                return None;
            }
        };
        let downloaded = match checked_downloaded_bytes(
            offset,
            buf.len(),
            chunk.len(),
            ctx.max_download_bytes,
        ) {
            Ok(n) => n,
            Err(reason) => {
                flush_and_drop_file(file).await;
                fail_download(ctx, reason, false).await;
                return None;
            }
        };
        buf.extend_from_slice(&chunk);
        if buf.len() >= WRITE_BATCH_BYTES {
            let batch = std::mem::replace(&mut buf, Vec::with_capacity(WRITE_BATCH_BYTES));
            match write_chunk_blocking(file, batch, offset, ctx.max_download_bytes, part_path).await
            {
                Ok((f, next)) => (file, offset) = (f, next),
                Err(reason) => {
                    fail_download(ctx, reason, false).await;
                    return None;
                }
            }
        }
        let speed_bps = compute_speed_bps(
            downloaded.saturating_sub(started_bytes),
            started_at.elapsed(),
        );
        maybe_emit_progress(
            ctx,
            downloaded,
            meta,
            speed_bps,
            &mut last_emit,
            &mut last_emit_bytes,
            &mut last_persist,
        )
        .await;
    }
    match flush_buf_if_nonempty(file, offset, buf, ctx.max_download_bytes, part_path).await {
        Ok(pair) => Some(pair),
        Err(reason) => {
            fail_download(ctx, reason, false).await;
            None
        }
    }
}

async fn maybe_emit_progress(
    ctx: &mut TaskContext,
    downloaded: u64,
    meta: &StreamMeta,
    speed_bps: u64,
    last_emit: &mut Instant,
    last_emit_bytes: &mut u64,
    last_persist: &mut Instant,
) {
    let should_emit = last_emit.elapsed() >= EVENT_THROTTLE_INTERVAL
        || downloaded.saturating_sub(*last_emit_bytes) >= EVENT_THROTTLE_BYTES;
    let should_persist = last_persist.elapsed() >= PERSIST_THROTTLE_INTERVAL;
    if !(should_emit || should_persist) {
        return;
    }
    let Some(rec) = update_progress_metadata(ctx, downloaded, meta, speed_bps).await else {
        return;
    };
    if should_emit {
        emit_progress_event(&ctx.event_tx, rec.to_progress_event(speed_bps));
        *last_emit = Instant::now();
        *last_emit_bytes = downloaded;
    }
    if should_persist {
        let _ = persist_upsert(&ctx.store, rec).await;
        *last_persist = Instant::now();
    }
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
    let (dest, part, final_url) = (
        dest_path.to_path_buf(),
        part_path.to_path_buf(),
        meta.final_url.clone(),
    );
    let finalize_res = spawn_blocking_res(move || {
        file.flush()
            .and_then(|()| file.sync_all())
            .map_err(|err| HostError::Storage(format!("failed to sync download file: {err}")))?;
        drop(file);
        let _ = verify_path_not_symlink(&dest)?;
        let _ = verify_path_not_symlink(&part)?;
        std::fs::rename(&part, &dest).map_err(|err| {
            HostError::Storage(format!("failed to finalize download file: {err}"))
        })?;
        apply_best_effort_quarantine(&dest, &final_url);
        Ok(())
    })
    .await;
    if let Err(err) = finalize_res {
        return fail_download(ctx, err.to_string(), false).await;
    }
    let done_meta = meta.clone_with_total(final_bytes);
    transition_and_persist(
        ctx,
        DownloadState::Completed,
        Some(final_bytes),
        Some(&done_meta),
        false,
        true,
    )
    .await;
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
    let (state, remove_part) = match signal {
        ControlSignal::Pause | ControlSignal::Run => (DownloadState::Paused, false),
        ControlSignal::Cancel => (DownloadState::Canceled, true),
    };
    transition_and_persist(ctx, state, bytes_received, meta, remove_part, true).await;
}

async fn set_state_and_persist(ctx: &TaskContext, state: DownloadState, bytes_received: u64) {
    transition_and_persist(ctx, state, Some(bytes_received), None, false, false).await;
}

async fn fail_download(ctx: &TaskContext, reason: String, remove_part: bool) {
    transition_and_persist(
        ctx,
        DownloadState::Failed { reason },
        None,
        None,
        remove_part,
        true,
    )
    .await;
}

async fn transition_and_persist(
    ctx: &TaskContext,
    state: DownloadState,
    bytes_received: Option<u64>,
    meta: Option<&StreamMeta>,
    remove_part: bool,
    reset_speed: bool,
) {
    let (record, event, part_to_remove) = {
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
        entry.record.state = state;
        entry.record.updated_at_ms = now_epoch_ms();
        if reset_speed {
            entry.speed_bps = 0;
        }
        let part = remove_part.then(|| PathBuf::from(&entry.record.part_path));
        (
            entry.record.clone(),
            entry.record.to_progress_event(entry.speed_bps),
            part,
        )
    };
    if let Some(part_path) = part_to_remove {
        remove_part_async(part_path).await;
    }
    let _ = persist_upsert(&ctx.store, record).await;
    emit_state_event(&ctx.event_tx, event).await;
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

fn emit_progress_event(tx: &mpsc::Sender<HostEvent>, event: DownloadProgressEvent) {
    let _ = tx.try_send(HostEvent::DownloadUpdated(event));
}

fn compute_speed_bps(bytes: u64, elapsed: Duration) -> u64 {
    bytes.saturating_mul(1000)
        / u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .max(1)
}
