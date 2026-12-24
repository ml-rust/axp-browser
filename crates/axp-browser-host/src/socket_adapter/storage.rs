//! Per-origin `localStorage` persistence helpers for [`SocketPairAdapter`].

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES;
use axp_browser_net::PartitionedStorage;

use super::adapter::{LOCAL_STORAGE_KEY, SocketPairAdapter};
use super::net_bridge::{format_origin, parse_origin};

impl SocketPairAdapter {
    fn storage_target(&self, url: &str) -> Option<(&PartitionedStorage, String)> {
        Some((
            self.web_storage.as_deref()?,
            format_origin(&parse_origin(url)?),
        ))
    }

    fn read_storage(
        &self,
        s: &PartitionedStorage,
        origin: &str,
    ) -> Result<BTreeMap<String, String>, ()> {
        let bytes = match s.get(&self.profile_id, origin, LOCAL_STORAGE_KEY) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(BTreeMap::new()),
            Err(_) => {
                self.storage_errors.fetch_add(1, Ordering::Relaxed);
                return Err(());
            }
        };
        serde_json::from_slice(&bytes).map_err(|_| {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        })
    }

    pub(super) fn cookie_snapshot_lines(&self, url: &str) -> Option<Vec<String>> {
        let jar = self.cookie_jar.as_ref()?;
        let origin = format_origin(&parse_origin(url)?);
        let guard = jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(guard.document_cookie_snapshot(&self.profile_id, &origin, &origin))
    }

    pub(super) fn apply_script_cookie_writes(&self, writes: &[(String, String)]) {
        if writes.is_empty() {
            return;
        }
        let Some(jar) = self.cookie_jar.as_ref() else {
            return;
        };
        let mut guard = jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (doc_url, raw) in writes {
            let Some(origin) = parse_origin(doc_url).as_ref().map(format_origin) else {
                continue;
            };
            let default_path = url::Url::parse(doc_url)
                .ok()
                .map(|u| {
                    let p = u.path();
                    if !p.starts_with('/') {
                        "/".to_owned()
                    } else {
                        match p.rfind('/') {
                            Some(0) | None => "/".to_owned(),
                            Some(idx) => p[..idx].to_owned(),
                        }
                    }
                })
                .unwrap_or_else(|| "/".to_owned());
            if let Some(cookie) =
                axp_browser_net::Cookie::parse_set_cookie_with_default_path(raw, &default_path)
            {
                let _ = guard.set_cookie_from_script(&self.profile_id, &origin, &origin, cookie);
            }
        }
    }

    pub(super) fn load_local_storage_seed(&self, url: &str) -> Vec<(String, String)> {
        let mut seed: Vec<(String, String)> = match self.storage_target(url) {
            Some((storage, origin)) => self
                .read_storage(storage, &origin)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            None => Vec::new(),
        };
        if let Some(lines) = self.cookie_snapshot_lines(url)
            && !lines.is_empty()
        {
            seed.push(("\0axp_cookie_sync".to_owned(), "1".to_owned()));
            for (idx, line) in lines.into_iter().enumerate() {
                seed.push((format!("\0axp_cookie_in:{idx}"), line));
            }
        }
        seed
    }

    pub(super) fn persist_local_storage_writes(
        &self,
        url: &str,
        writes: Vec<(String, Option<String>)>,
    ) {
        if writes.is_empty() {
            return;
        }
        let mut cookie_writes = Vec::new();
        let mut ls_writes = Vec::new();
        for (key, value) in writes {
            if key.starts_with("\0axp_cookie_w:") {
                if let Some(payload) = value
                    && let Some((doc_url, raw)) = payload.split_once('\t')
                {
                    cookie_writes.push((doc_url.to_owned(), raw.to_owned()));
                }
            } else {
                ls_writes.push((key, value));
            }
        }
        self.apply_script_cookie_writes(&cookie_writes);
        if ls_writes.is_empty() {
            return;
        }
        let Some((storage, origin)) = self.storage_target(url) else {
            return;
        };
        let Ok(mut entries) = self.read_storage(storage, &origin) else {
            return;
        };
        for (key, value) in ls_writes.into_iter().take(MAX_LOCAL_STORAGE_WRITES) {
            if let Some(val) = value {
                entries.insert(key, val);
            } else {
                entries.remove(&key);
            }
        }
        let profile = &self.profile_id;
        let ok = if entries.is_empty() {
            storage.remove(profile, &origin, LOCAL_STORAGE_KEY).is_ok()
        } else {
            serde_json::to_vec(&entries)
                .is_ok_and(|b| storage.set(profile, &origin, LOCAL_STORAGE_KEY, &b).is_ok())
        };
        if !ok {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}
