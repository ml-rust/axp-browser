//! Persistent and in-memory double-keyed RFC 9111 HTTP cache store.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use redb::{Database, ReadableTable, TableDefinition, backends::InMemoryBackend};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::byte_range::{has_range_header, is_partial_content};
use crate::error::NetError;
use crate::http_cache::policy::{
    CacheControl, collect_header_values, compute_freshness_lifetime, is_cacheable_status,
    joined_header_value, vary_has_wildcard, vary_matches,
};
use crate::transfer::digest_to_hex;

const CACHE_ENTRIES: TableDefinition<&str, &[u8]> = TableDefinition::new("http_cache_entries");
const CACHE_META: TableDefinition<&str, u64> = TableDefinition::new("http_cache_meta");
const META_TOTAL_BYTES: &str = "total_bytes";
const META_NEXT_SEQ: &str = "next_seq";

/// Double-keyed cache identifier partitioned by `(profile_id, top_site, url)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HttpCacheKey {
    /// Browser profile identifier.
    pub profile_id: String,
    /// Top-level schemeful site string used for cache partitioning.
    pub top_site: String,
    /// Normalized request URL.
    pub url: String,
}

impl HttpCacheKey {
    /// Construct a new double-keyed cache identifier.
    #[must_use]
    pub fn new(
        profile_id: impl Into<String>,
        top_site: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            profile_id: profile_id.into(),
            top_site: top_site.into(),
            url: url.into(),
        }
    }

    fn hash_hex(&self) -> String {
        let mut hasher = Sha256::new();
        for part in [&self.profile_id, &self.top_site, &self.url] {
            let len = (part.len() as u64).to_be_bytes();
            hasher.update(len);
            hasher.update(part.as_bytes());
        }
        digest_to_hex(&hasher.finalize())
    }
}

/// Cached HTTP response payload and headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedResponse {
    /// Cached HTTP status code.
    pub status: u16,
    /// Cached response headers.
    pub headers: Vec<(String, String)>,
    /// Cached response body bytes.
    pub body: Vec<u8>,
}

/// Conditional request validator headers derived from a cached response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RevalidationHeaders {
    /// `If-None-Match` value copied from the cached `ETag` header.
    pub if_none_match: Option<String>,
    /// `If-Modified-Since` value copied from the cached `Last-Modified` header.
    pub if_modified_since: Option<String>,
}

/// Result of querying [`HttpCache::lookup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheLookup {
    /// No matching cache entry is available.
    Miss,
    /// Entry is fresh and can be served directly without network I/O.
    Fresh(CachedResponse),
    /// Entry is stale within `stale-while-revalidate` and may be served while revalidating.
    StaleWhileRevalidate {
        /// Cached response usable immediately.
        response: CachedResponse,
        /// Validator headers for background revalidation.
        revalidation: RevalidationHeaders,
    },
    /// Entry requires conditional revalidation before being served.
    MustRevalidate {
        /// Stored response to reuse if the server returns `304 Not Modified`.
        response: CachedResponse,
        /// Validator headers for the conditional request.
        revalidation: RevalidationHeaders,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntryMeta {
    profile_id: String,
    origin: String,
    status: u16,
    headers: Vec<(String, String)>,
    stored_req_headers: Vec<(String, String)>,
    vary: Option<String>,
    created_at_secs: u64,
    freshness_lifetime_secs: u64,
    stale_while_revalidate_secs: u64,
    no_cache: bool,
    must_revalidate: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    body_len: u64,
    last_access_seq: u64,
}

impl CacheEntryMeta {
    fn revalidation(&self) -> RevalidationHeaders {
        RevalidationHeaders {
            if_none_match: self.etag.clone(),
            if_modified_since: self.last_modified.clone(),
        }
    }
}

enum CacheBodyBackend {
    Disk { body_dir: PathBuf },
    Memory(HashMap<String, Vec<u8>>),
}

/// Double-keyed RFC 9111 HTTP cache backed by `redb` metadata and atomic body files.
pub struct HttpCache {
    db: Database,
    backend: CacheBodyBackend,
    max_bytes: u64,
    total_bytes: u64,
    next_seq: u64,
    recent_access_seqs: HashMap<String, u64>,
    temp_counter: u64,
}

impl std::fmt::Debug for HttpCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpCache")
            .field("max_bytes", &self.max_bytes)
            .field("total_bytes", &self.total_bytes)
            .field("next_seq", &self.next_seq)
            .finish_non_exhaustive()
    }
}

impl HttpCache {
    /// Open or create a persistent cache under `dir` (`http_cache.redb` + `http_cache/`).
    pub fn open(dir: &Path, max_bytes: u64) -> Result<Self, NetError> {
        ensure_private_dir(dir)?;
        let db_path = dir.join("http_cache.redb");
        reject_symlink(&db_path)?;
        let body_dir = dir.join("http_cache");
        ensure_private_dir(&body_dir)?;

        let db = Database::create(&db_path).map_err(map_db_err)?;
        let (total_bytes, next_seq) = init_cache_tables(&db)?;
        Ok(Self {
            db,
            backend: CacheBodyBackend::Disk { body_dir },
            max_bytes,
            total_bytes,
            next_seq,
            recent_access_seqs: HashMap::new(),
            temp_counter: 0,
        })
    }

    /// Create a disposable in-memory cache with zero disk files.
    pub fn in_memory(max_bytes: u64) -> Result<Self, NetError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(map_db_err)?;
        let (total_bytes, next_seq) = init_cache_tables(&db)?;
        Ok(Self {
            db,
            backend: CacheBodyBackend::Memory(HashMap::new()),
            max_bytes,
            total_bytes,
            next_seq,
            recent_access_seqs: HashMap::new(),
            temp_counter: 0,
        })
    }

    /// Return total cached body bytes currently tracked.
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Return the configured maximum body byte budget.
    #[must_use]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Look up `key` at `now_secs`, checking `Vary` and freshness directives.
    pub fn lookup(
        &mut self,
        key: &HttpCacheKey,
        req_headers: &[(String, String)],
        now_secs: u64,
    ) -> Result<CacheLookup, NetError> {
        if has_range_header(req_headers) {
            return Ok(CacheLookup::Miss);
        }
        let req_cc = CacheControl::parse(&collect_header_values(req_headers, "cache-control"));
        if req_cc.no_store {
            return Ok(CacheLookup::Miss);
        }

        let hash = key.hash_hex();
        let Some(meta) = self.read_meta(&hash)? else {
            return Ok(CacheLookup::Miss);
        };
        if !vary_matches(meta.vary.as_deref(), &meta.stored_req_headers, req_headers) {
            return Ok(CacheLookup::Miss);
        }
        let Some(body) = self.read_body(&hash)? else {
            self.remove_entry(&hash, meta.body_len)?;
            return Ok(CacheLookup::Miss);
        };

        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        self.recent_access_seqs.insert(hash, seq);

        let response = CachedResponse {
            status: meta.status,
            headers: meta.headers.clone(),
            body,
        };
        Ok(classify_freshness(&meta, &req_cc, response, now_secs))
    }

    /// Store a response in the cache if status, `Cache-Control`, `Vary`, and size allow it.
    ///
    /// Returns `Ok(true)` if the entry was stored, or `Ok(false)` if skipped.
    #[allow(clippy::too_many_arguments)]
    pub fn store(
        &mut self,
        key: &HttpCacheKey,
        origin: &str,
        req_headers: &[(String, String)],
        status: u16,
        resp_headers: &[(String, String)],
        body: &[u8],
        now_secs: u64,
    ) -> Result<bool, NetError> {
        let body_len = u64::try_from(body.len()).map_err(|_| NetError::Storage {
            message: "cache body length exceeds u64".to_owned(),
        })?;
        if body_len > self.max_bytes
            || is_partial_content(status)
            || has_range_header(req_headers)
            || resp_headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-range"))
            || !is_cacheable_status(status)
        {
            return Ok(false);
        }

        let req_cc = CacheControl::parse(&collect_header_values(req_headers, "cache-control"));
        let resp_cc = CacheControl::parse(&collect_header_values(resp_headers, "cache-control"));
        if req_cc.no_store || resp_cc.no_store {
            return Ok(false);
        }

        let vary = joined_header_value(resp_headers, "vary");
        if vary_has_wildcard(vary.as_deref()) {
            return Ok(false);
        }

        let hash = key.hash_hex();
        let old_len = self.read_meta(&hash)?.map_or(0, |m| m.body_len);
        self.write_body_atomic(&hash, body)?;

        let seq = self.next_seq;
        let next_seq = seq.saturating_add(1);
        let meta = CacheEntryMeta {
            profile_id: key.profile_id.clone(),
            origin: origin.to_owned(),
            status,
            headers: resp_headers.to_vec(),
            stored_req_headers: req_headers.to_vec(),
            vary,
            created_at_secs: now_secs,
            freshness_lifetime_secs: compute_freshness_lifetime(&resp_cc, resp_headers, now_secs),
            stale_while_revalidate_secs: resp_cc.stale_while_revalidate.unwrap_or(0),
            no_cache: resp_cc.no_cache,
            must_revalidate: resp_cc.must_revalidate,
            etag: joined_header_value(resp_headers, "etag"),
            last_modified: joined_header_value(resp_headers, "last-modified"),
            body_len,
            last_access_seq: seq,
        };

        let next_total = self
            .total_bytes
            .saturating_sub(old_len)
            .saturating_add(body_len);
        if let Err(err) = self.write_meta(&hash, &meta, next_total, next_seq) {
            if old_len == 0 {
                self.delete_body(&hash);
            }
            return Err(err);
        }
        self.total_bytes = next_total;
        self.next_seq = next_seq;
        self.recent_access_seqs.remove(&hash);
        self.evict_if_over_budget()?;
        Ok(true)
    }

    /// Merge headers from a `304 Not Modified` response into the cached entry and return it.
    pub fn apply_304(
        &mut self,
        key: &HttpCacheKey,
        req_headers: &[(String, String)],
        resp_headers: &[(String, String)],
        now_secs: u64,
    ) -> Result<Option<CachedResponse>, NetError> {
        if has_range_header(req_headers) {
            return Ok(None);
        }
        let hash = key.hash_hex();
        let Some(mut meta) = self.read_meta(&hash)? else {
            return Ok(None);
        };
        if !vary_matches(meta.vary.as_deref(), &meta.stored_req_headers, req_headers) {
            return Ok(None);
        }
        let Some(body) = self.read_body(&hash)? else {
            self.remove_entry(&hash, meta.body_len)?;
            return Ok(None);
        };

        merge_304_headers(&mut meta.headers, resp_headers);
        let resp_cc = CacheControl::parse(&collect_header_values(&meta.headers, "cache-control"));
        if resp_cc.no_store {
            self.remove_entry(&hash, meta.body_len)?;
            return Ok(Some(CachedResponse {
                status: meta.status,
                headers: meta.headers,
                body,
            }));
        }

        meta.vary = joined_header_value(&meta.headers, "vary");
        meta.created_at_secs = now_secs;
        meta.freshness_lifetime_secs =
            compute_freshness_lifetime(&resp_cc, &meta.headers, now_secs);
        meta.stale_while_revalidate_secs = resp_cc.stale_while_revalidate.unwrap_or(0);
        meta.no_cache = resp_cc.no_cache;
        meta.must_revalidate = resp_cc.must_revalidate;
        meta.etag = joined_header_value(&meta.headers, "etag");
        meta.last_modified = joined_header_value(&meta.headers, "last-modified");
        let seq = self.next_seq;
        let next_seq = seq.saturating_add(1);
        meta.last_access_seq = seq;
        self.write_meta(&hash, &meta, self.total_bytes, next_seq)?;
        self.next_seq = next_seq;
        self.recent_access_seqs.remove(&hash);

        Ok(Some(CachedResponse {
            status: meta.status,
            headers: meta.headers,
            body,
        }))
    }

    /// Remove all cached entries for `(profile_id, origin)` and unlink their body files.
    pub fn clear_origin(&mut self, profile_id: &str, origin: &str) -> Result<usize, NetError> {
        let to_remove = self.collect_matching_entries(profile_id, origin)?;
        if to_remove.is_empty() {
            return Ok(0);
        }
        let count = to_remove.len();
        let mut freed = 0u64;
        let write_txn = self.db.begin_write().map_err(map_txn_err)?;
        {
            let mut entries = write_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
            let mut meta_tbl = write_txn.open_table(CACHE_META).map_err(map_table_err)?;
            for (hash, body_len) in &to_remove {
                let _ = entries.remove(hash.as_str()).map_err(map_storage_err)?;
                freed = freed.saturating_add(*body_len);
            }
            let next_total = self.total_bytes.saturating_sub(freed);
            meta_tbl
                .insert(META_TOTAL_BYTES, next_total)
                .map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        self.total_bytes = self.total_bytes.saturating_sub(freed);
        for (hash, _) in to_remove {
            self.recent_access_seqs.remove(&hash);
            self.delete_body(&hash);
        }
        Ok(count)
    }

    fn read_meta(&self, hash: &str) -> Result<Option<CacheEntryMeta>, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
        let Some(guard) = table.get(hash).map_err(map_storage_err)? else {
            return Ok(None);
        };
        let meta = serde_json::from_slice(guard.value()).map_err(|err| NetError::Storage {
            message: format!("corrupt http cache metadata: {err}"),
        })?;
        Ok(Some(meta))
    }

    fn write_meta(
        &self,
        hash: &str,
        meta: &CacheEntryMeta,
        total_bytes: u64,
        next_seq: u64,
    ) -> Result<(), NetError> {
        let bytes = serde_json::to_vec(meta).map_err(|err| NetError::Json(err.to_string()))?;
        let write_txn = self.db.begin_write().map_err(map_txn_err)?;
        {
            let mut entries = write_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
            let mut meta_tbl = write_txn.open_table(CACHE_META).map_err(map_table_err)?;
            entries
                .insert(hash, bytes.as_slice())
                .map_err(map_storage_err)?;
            meta_tbl
                .insert(META_TOTAL_BYTES, total_bytes)
                .map_err(map_storage_err)?;
            meta_tbl
                .insert(META_NEXT_SEQ, next_seq)
                .map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(())
    }

    fn remove_entry(&mut self, hash: &str, body_len: u64) -> Result<(), NetError> {
        let next_total = self.total_bytes.saturating_sub(body_len);
        let write_txn = self.db.begin_write().map_err(map_txn_err)?;
        {
            let mut entries = write_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
            let mut meta_tbl = write_txn.open_table(CACHE_META).map_err(map_table_err)?;
            let _ = entries.remove(hash).map_err(map_storage_err)?;
            meta_tbl
                .insert(META_TOTAL_BYTES, next_total)
                .map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        self.total_bytes = next_total;
        self.recent_access_seqs.remove(hash);
        self.delete_body(hash);
        Ok(())
    }

    fn collect_matching_entries(
        &self,
        profile_id: &str,
        origin: &str,
    ) -> Result<Vec<(String, u64)>, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
        let mut matched = Vec::new();
        for item in table.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            if let Ok(meta) = serde_json::from_slice::<CacheEntryMeta>(v.value())
                && meta.profile_id == profile_id
                && meta.origin == origin
            {
                matched.push((k.value().to_owned(), meta.body_len));
            }
        }
        Ok(matched)
    }

    fn evict_if_over_budget(&mut self) -> Result<(), NetError> {
        if self.total_bytes <= self.max_bytes {
            return Ok(());
        }
        let mut candidates = self.list_lru_candidates()?;
        candidates.sort_by_key(|(seq, _, _)| *seq);

        let mut victims = Vec::new();
        let mut projected = self.total_bytes;
        for (_, hash, len) in candidates {
            if projected <= self.max_bytes {
                break;
            }
            projected = projected.saturating_sub(len);
            victims.push((hash, len));
        }

        for (hash, len) in victims {
            self.remove_entry(&hash, len)?;
        }
        Ok(())
    }

    fn list_lru_candidates(&self) -> Result<Vec<(u64, String, u64)>, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
        let mut out = Vec::new();
        for item in table.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            if let Ok(meta) = serde_json::from_slice::<CacheEntryMeta>(v.value()) {
                let effective_seq = self
                    .recent_access_seqs
                    .get(k.value())
                    .copied()
                    .map_or(meta.last_access_seq, |recent| {
                        recent.max(meta.last_access_seq)
                    });
                out.push((effective_seq, k.value().to_owned(), meta.body_len));
            }
        }
        Ok(out)
    }

    fn read_body(&self, hash: &str) -> Result<Option<Vec<u8>>, NetError> {
        match &self.backend {
            CacheBodyBackend::Memory(map) => Ok(map.get(hash).cloned()),
            CacheBodyBackend::Disk { body_dir } => {
                let path = body_dir.join(hash);
                reject_symlink(&path)?;
                match fs::read(&path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(err) => Err(NetError::Io {
                        message: format!("failed to read cache body `{hash}`: {err}"),
                    }),
                }
            }
        }
    }

    fn write_body_atomic(&mut self, hash: &str, body: &[u8]) -> Result<(), NetError> {
        match &mut self.backend {
            CacheBodyBackend::Memory(map) => {
                map.insert(hash.to_owned(), body.to_vec());
                Ok(())
            }
            CacheBodyBackend::Disk { body_dir } => {
                self.temp_counter = self.temp_counter.saturating_add(1);
                let tmp_name = format!("{hash}.{}.{}.tmp", std::process::id(), self.temp_counter);
                let tmp_path = body_dir.join(tmp_name);
                let dest_path = body_dir.join(hash);

                let mut file = create_private_temp_file(&tmp_path)?;
                let write_res =
                    file.write_all(body)
                        .and_then(|()| file.sync_all())
                        .map_err(|err| NetError::Io {
                            message: format!("failed to write cache body temp file: {err}"),
                        });
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp_path, &dest_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(NetError::Io {
                        message: format!("failed to publish cache body `{hash}`: {err}"),
                    });
                }
                Ok(())
            }
        }
    }

    fn delete_body(&mut self, hash: &str) {
        match &mut self.backend {
            CacheBodyBackend::Memory(map) => {
                map.remove(hash);
            }
            CacheBodyBackend::Disk { body_dir } => {
                let path = body_dir.join(hash);
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn classify_freshness(
    meta: &CacheEntryMeta,
    req_cc: &CacheControl,
    response: CachedResponse,
    now_secs: u64,
) -> CacheLookup {
    if meta.no_cache || req_cc.no_cache {
        return CacheLookup::MustRevalidate {
            response,
            revalidation: meta.revalidation(),
        };
    }
    let age = now_secs.saturating_sub(meta.created_at_secs);
    if age < meta.freshness_lifetime_secs {
        return CacheLookup::Fresh(response);
    }
    let swr_end = meta
        .freshness_lifetime_secs
        .saturating_add(meta.stale_while_revalidate_secs);
    if !meta.must_revalidate && meta.stale_while_revalidate_secs > 0 && age < swr_end {
        return CacheLookup::StaleWhileRevalidate {
            response,
            revalidation: meta.revalidation(),
        };
    }
    CacheLookup::MustRevalidate {
        response,
        revalidation: meta.revalidation(),
    }
}

fn merge_304_headers(cached: &mut Vec<(String, String)>, incoming: &[(String, String)]) {
    let mut replaced_names: Vec<String> = Vec::new();
    for (name, _) in incoming {
        let lower = name.to_ascii_lowercase();
        if !replaced_names.contains(&lower) {
            replaced_names.push(lower);
        }
    }
    cached.retain(|(name, _)| !replaced_names.contains(&name.to_ascii_lowercase()));
    cached.extend(incoming.iter().cloned());
}

fn init_cache_tables(db: &Database) -> Result<(u64, u64), NetError> {
    let write_txn = db.begin_write().map_err(map_txn_err)?;
    let (total_bytes, next_seq) = {
        let _ = write_txn.open_table(CACHE_ENTRIES).map_err(map_table_err)?;
        let meta_tbl = write_txn.open_table(CACHE_META).map_err(map_table_err)?;
        let total = meta_tbl
            .get(META_TOTAL_BYTES)
            .map_err(map_storage_err)?
            .map_or(0, |g| g.value());
        let seq = meta_tbl
            .get(META_NEXT_SEQ)
            .map_err(map_storage_err)?
            .map_or(1, |g| g.value());
        (total, seq)
    };
    write_txn.commit().map_err(map_commit_err)?;
    Ok((total_bytes, next_seq))
}

fn ensure_private_dir(path: &Path) -> Result<(), NetError> {
    reject_symlink(path)?;
    if !path.exists() {
        fs::create_dir_all(path).map_err(|err| NetError::Io {
            message: format!("failed to create cache dir `{}`: {err}", path.display()),
        })?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(path, perms).map_err(|err| NetError::Io {
            message: format!("failed to chmod cache dir `{}`: {err}", path.display()),
        })?;
    }
    Ok(())
}

fn reject_symlink(path: &Path) -> Result<(), NetError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(NetError::SymlinkRejected {
            path: path.display().to_string(),
        });
    }
    Ok(())
}

fn create_private_temp_file(path: &Path) -> Result<fs::File, NetError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).map_err(|err| NetError::Io {
        message: format!("failed to create cache temp file: {err}"),
    })
}

fn map_db_err(err: redb::DatabaseError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

fn map_txn_err(err: redb::TransactionError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

fn map_table_err(err: redb::TableError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

fn map_storage_err(err: redb::StorageError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

fn map_commit_err(err: redb::CommitError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_key_isolation_and_lru_eviction() -> Result<(), NetError> {
        let mut cache = HttpCache::in_memory(10)?;
        let k1 = HttpCacheKey::new("p1", "https://a.test", "https://cdn.test/x.js");
        let k2 = HttpCacheKey::new("p1", "https://b.test", "https://cdn.test/x.js");
        let hdrs = vec![("cache-control".to_owned(), "max-age=60".to_owned())];

        assert!(cache.store(&k1, "https://cdn.test:443", &[], 200, &hdrs, b"12345", 100)?);
        assert!(matches!(cache.lookup(&k2, &[], 101)?, CacheLookup::Miss));
        assert!(cache.store(&k2, "https://cdn.test:443", &[], 200, &hdrs, b"67890", 102)?);

        // Touch k1 so k2 becomes LRU.
        assert!(matches!(
            cache.lookup(&k1, &[], 103)?,
            CacheLookup::Fresh(_)
        ));

        let k3 = HttpCacheKey::new("p1", "https://c.test", "https://cdn.test/y.js");
        assert!(cache.store(&k3, "https://cdn.test:443", &[], 200, &hdrs, b"abcde", 104)?);
        assert!(matches!(cache.lookup(&k2, &[], 105)?, CacheLookup::Miss));
        assert!(matches!(
            cache.lookup(&k1, &[], 105)?,
            CacheLookup::Fresh(_)
        ));
        Ok(())
    }

    #[test]
    fn oversized_body_and_no_store_are_skipped() -> Result<(), NetError> {
        let mut cache = HttpCache::in_memory(4)?;
        let key = HttpCacheKey::new("p1", "https://a.test", "https://a.test/big");
        let ok_hdrs = vec![("cache-control".to_owned(), "max-age=60".to_owned())];
        assert!(!cache.store(&key, "https://a.test:443", &[], 200, &ok_hdrs, b"12345", 10)?);

        let ns_hdrs = vec![("cache-control".to_owned(), "no-store".to_owned())];
        assert!(!cache.store(&key, "https://a.test:443", &[], 200, &ns_hdrs, b"12", 10)?);
        Ok(())
    }

    #[test]
    fn apply_304_refreshes_metadata_and_returns_body() -> Result<(), NetError> {
        let mut cache = HttpCache::in_memory(1024)?;
        let key = HttpCacheKey::new("p1", "https://a.test", "https://a.test/data");
        let hdrs = vec![
            ("cache-control".to_owned(), "max-age=10".to_owned()),
            ("etag".to_owned(), "\"v1\"".to_owned()),
        ];
        assert!(cache.store(&key, "https://a.test:443", &[], 200, &hdrs, b"payload", 100)?);
        match cache.lookup(&key, &[], 120)? {
            CacheLookup::MustRevalidate { revalidation, .. } => {
                assert_eq!(revalidation.if_none_match.as_deref(), Some("\"v1\""));
            }
            other => panic!("expected MustRevalidate, got {other:?}"),
        }

        let resp_304 = vec![
            ("cache-control".to_owned(), "max-age=60".to_owned()),
            ("etag".to_owned(), "\"v1\"".to_owned()),
        ];
        let refreshed = cache.apply_304(&key, &[], &resp_304, 120)?;
        assert_eq!(refreshed.map(|r| r.body), Some(b"payload".to_vec()));
        assert!(matches!(
            cache.lookup(&key, &[], 150)?,
            CacheLookup::Fresh(_)
        ));
        Ok(())
    }

    #[test]
    fn partial_content_206_does_not_corrupt_full_cache_entry() -> Result<(), NetError> {
        let mut cache = HttpCache::in_memory(1024)?;
        let key = HttpCacheKey::new("p1", "https://a.test", "https://a.test/video.mp4");
        let full_hdrs = vec![("cache-control".to_owned(), "max-age=60".to_owned())];
        assert!(cache.store(
            &key,
            "https://a.test:443",
            &[],
            200,
            &full_hdrs,
            b"0123456789",
            100
        )?);

        let range_req = vec![("Range".to_owned(), "bytes=0-3".to_owned())];
        assert!(matches!(
            cache.lookup(&key, &range_req, 101)?,
            CacheLookup::Miss
        ));

        let partial_hdrs = vec![
            ("cache-control".to_owned(), "max-age=60".to_owned()),
            ("content-range".to_owned(), "bytes 0-3/10".to_owned()),
        ];
        assert!(!cache.store(
            &key,
            "https://a.test:443",
            &range_req,
            206,
            &partial_hdrs,
            b"0123",
            102,
        )?);

        match cache.lookup(&key, &[], 103)? {
            CacheLookup::Fresh(resp) => {
                assert_eq!(resp.status, 200);
                assert_eq!(resp.body, b"0123456789");
            }
            other => panic!("expected full Fresh entry, got {other:?}"),
        }

        // Status 200 carrying Content-Range must also be rejected.
        assert!(!cache.store(
            &key,
            "https://a.test:443",
            &[],
            200,
            &partial_hdrs,
            b"0123",
            104,
        )?);

        // Range request must not refresh or return a cached entry on 304.
        let resp_304 = vec![("cache-control".to_owned(), "max-age=60".to_owned())];
        assert!(cache.apply_304(&key, &range_req, &resp_304, 105)?.is_none());
        Ok(())
    }
}
