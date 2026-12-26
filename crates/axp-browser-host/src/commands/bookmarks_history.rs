//! Authoritative `BrowserStore`-backed bookmark and browsing-history commands.

use axp_browser_store::{StoredBookmark, StoredHistoryEntry};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::commands::tabs::validate_navigation_url_scheme;
use crate::error::HostError;
use crate::server::state_provider::BOOKMARKS_URI;

/// Authoritative outcome returned by [`BrowserCommandService::remove_bookmark`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkRemoveResult {
    /// Target bookmark identifier.
    pub id: String,
    /// Whether a bookmark with `id` existed and was removed (`false` on `dry_run`).
    pub removed: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Authoritative outcome returned by [`BrowserCommandService::clear_bookmarks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearBookmarksResult {
    /// Whether bookmarks were cleared (`false` on `dry_run`).
    pub cleared: bool,
    /// Number of bookmarks removed (`0` on `dry_run`).
    pub removed_count: usize,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Authoritative outcome returned by [`BrowserCommandService::clear_history`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearHistoryResult {
    /// Whether history was cleared (`false` on `dry_run`).
    pub cleared: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// List stored bookmarks, optionally filtered by case-insensitive title/URL substring.
    pub fn list_bookmarks(&self, query: Option<&str>) -> Result<Vec<StoredBookmark>, HostError> {
        let store = self.state.persistent_store().store();
        let out = match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(q) => store.search_bookmarks(q),
            None => store.list_bookmarks(),
        };
        out.map_err(|err| HostError::Storage(err.to_string()))
    }

    /// Validate and persist a new bookmark in `BrowserStore`.
    pub fn add_bookmark(
        &self,
        _actor: &ActorContext,
        url: &str,
        title: Option<&str>,
        folder_id: Option<&str>,
        opts: &ExecOptions,
    ) -> Result<StoredBookmark, HostError> {
        self.check_expected_uri_revision(BOOKMARKS_URI, opts)?;
        let trimmed_url = url.trim();
        validate_navigation_url_scheme(trimmed_url, trimmed_url)?;
        let resolved_title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(trimmed_url)
            .to_owned();
        let folder = folder_id
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(str::to_owned);
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "bookmarks.add",
            &json!({ "url": trimmed_url, "title": resolved_title, "folder_id": folder }),
        );
        if let Some(replayed) = self.lookup_idempotency::<StoredBookmark>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        if opts.dry_run {
            return Ok(StoredBookmark {
                id: "dry-run".to_owned(),
                title: resolved_title,
                url: trimmed_url.to_owned(),
                folder_id: folder,
                order: 0,
                created_at_millis: daily.now_millis(),
            });
        }
        let existing_count = daily
            .store()
            .list_bookmarks()
            .map_or(0, |list| u32::try_from(list.len()).unwrap_or(u32::MAX));
        let bookmark = StoredBookmark {
            id: daily.next_id("bm"),
            title: resolved_title,
            url: trimmed_url.to_owned(),
            folder_id: folder,
            order: existing_count,
            created_at_millis: daily.now_millis(),
        };
        daily
            .store()
            .save_bookmark(&bookmark)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        daily.bump_revision();
        let revision = self.state.next_rev();
        self.state.notify_state_changed(BOOKMARKS_URI, revision);
        self.record_idempotency(opts, digest, &bookmark)?;
        Ok(bookmark)
    }

    /// Remove a bookmark by `id` from `BrowserStore`.
    pub fn remove_bookmark(
        &self,
        _actor: &ActorContext,
        id: &str,
        opts: &ExecOptions,
    ) -> Result<BookmarkRemoveResult, HostError> {
        self.check_expected_uri_revision(BOOKMARKS_URI, opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "bookmarks.remove",
            &json!({ "id": id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<BookmarkRemoveResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        if opts.dry_run {
            let exists = daily
                .store()
                .get_bookmark(id)
                .map_err(|err| HostError::Storage(err.to_string()))?
                .is_some();
            return Ok(BookmarkRemoveResult {
                id: id.to_owned(),
                removed: exists,
                revision: self.state.uri_revision(BOOKMARKS_URI),
                dry_run: true,
            });
        }
        let removed = daily
            .store()
            .remove_bookmark(id)
            .map_err(|err| HostError::Storage(err.to_string()))?
            .is_some();
        let revision = if removed {
            daily.bump_revision();
            let rev = self.state.next_rev();
            self.state.notify_state_changed(BOOKMARKS_URI, rev);
            rev
        } else {
            self.state.uri_revision(BOOKMARKS_URI)
        };
        let result = BookmarkRemoveResult {
            id: id.to_owned(),
            removed,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Remove all bookmarks from `BrowserStore`.
    pub fn clear_bookmarks(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<ClearBookmarksResult, HostError> {
        self.check_expected_uri_revision(BOOKMARKS_URI, opts)?;
        let digest =
            CommandIdempotencyStore::canonical_request_digest("bookmarks.clear", &json!({}));
        if let Some(replayed) = self.lookup_idempotency::<ClearBookmarksResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(ClearBookmarksResult {
                cleared: false,
                removed_count: 0,
                revision: self.state.uri_revision(BOOKMARKS_URI),
                dry_run: true,
            });
        }
        let daily = self.state.persistent_store();
        let store = daily.store();
        let bookmarks = store
            .list_bookmarks()
            .map_err(|err| HostError::Storage(err.to_string()))?;
        let mut removed_count = 0usize;
        for bookmark in &bookmarks {
            if store
                .remove_bookmark(&bookmark.id)
                .map_err(|err| HostError::Storage(err.to_string()))?
                .is_some()
            {
                removed_count += 1;
            }
        }
        daily.bump_revision();
        let revision = self.state.next_rev();
        self.state.notify_state_changed(BOOKMARKS_URI, revision);
        let result = ClearBookmarksResult {
            cleared: true,
            removed_count,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// List browsing history entries, most recent first, with optional substring filter and cap.
    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<StoredHistoryEntry>, HostError> {
        let store = self.state.persistent_store().store();
        let out = match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(q) => store.search_history(q, limit),
            None => store.list_history(limit),
        };
        out.map_err(|err| HostError::Storage(err.to_string()))
    }

    /// Clear all browsing history entries from `BrowserStore`.
    pub fn clear_history(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<ClearHistoryResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest("history.clear", &json!({}));
        if let Some(replayed) = self.lookup_idempotency::<ClearHistoryResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(ClearHistoryResult {
                cleared: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let daily = self.state.persistent_store();
        daily
            .store()
            .clear_history()
            .map_err(|err| HostError::Storage(err.to_string()))?;
        daily.bump_revision();
        let revision = self.state.next_rev();
        let result = ClearHistoryResult {
            cleared: true,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Record a committed navigation visit in `BrowserStore` history
    /// (ignores empty, `about:blank`, and `browsr://` URLs).
    pub(crate) fn record_history_visit(&self, url: &str, title: Option<&str>) {
        let trimmed = url.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("about:blank")
            || trimmed
                .get(..9)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("browsr://"))
        {
            return;
        }
        let daily = self.state.persistent_store();
        let now_ms = daily.now_millis();
        let seq = self.state.revision();
        let entry_id = (now_ms << 16) | (seq & 0xffff);
        let entry = StoredHistoryEntry {
            id: entry_id,
            url: trimmed.to_owned(),
            title: title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(trimmed)
                .to_owned(),
            visited_at_millis: now_ms,
            visit_count: 1,
            closed: false,
        };
        if daily.store().append_history(&entry).is_ok() {
            daily.bump_revision();
        }
    }
}
