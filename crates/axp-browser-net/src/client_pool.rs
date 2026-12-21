//! Per-origin HTTP/2 connection pool for [`crate::NetworkClient`].

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use axp_browser_proto::TlsCertSummary;
use bytes::Bytes;
use http::{Method, Request};
use http_body_util::Full;
use hyper::client::conn::http2::SendRequest;

use crate::client_http::send_on_h2_sender;
use crate::client_tls::can_retry_h2_as_h1;
use crate::error::NetError;

const MAX_POOLED_ORIGINS: usize = 64;

type OriginKey = (String, u16);
type H2Sender = SendRequest<Full<Bytes>>;
type H2PoolEntry = (H2Sender, Option<TlsCertSummary>);
type PooledH2Response = (u16, Vec<(String, String)>, Vec<u8>);

/// Bounded per-origin pool of multiplexed HTTP/2 [`SendRequest`] handles.
#[derive(Debug, Default)]
pub(crate) struct H2Pool {
    entries: Mutex<HashMap<OriginKey, H2PoolEntry>>,
}

impl H2Pool {
    /// Construct an empty HTTP/2 connection pool.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Return a cloned live HTTP/2 sender and TLS summary for `(host, port)`, evicting if closed.
    pub(crate) fn try_get(&self, host: &str, port: u16) -> Option<H2PoolEntry> {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (host.to_owned(), port);
        if let Some((sender, tls_summary)) = guard.get(&key) {
            if !sender.is_closed() {
                return Some((sender.clone(), tls_summary.clone()));
            }
            guard.remove(&key);
        }
        None
    }

    /// Store a live HTTP/2 sender and TLS summary for `(host, port)`, evicting stale or excess entries first.
    pub(crate) fn insert(
        &self,
        host: String,
        port: u16,
        sender: H2Sender,
        tls_summary: Option<TlsCertSummary>,
    ) {
        if sender.is_closed() {
            return;
        }
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (host, port);
        if !guard.contains_key(&key) && guard.len() >= MAX_POOLED_ORIGINS {
            guard.retain(|_, (existing, _)| !existing.is_closed());
            if guard.len() >= MAX_POOLED_ORIGINS
                && let Some(evict_key) = guard.keys().next().cloned()
            {
                guard.remove(&evict_key);
            }
        }
        guard.insert(key, (sender, tls_summary));
    }

    /// Remove any pooled HTTP/2 sender for `(host, port)`.
    pub(crate) fn evict(&self, host: &str, port: u16) {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.remove(&(host.to_owned(), port));
    }

    /// Send `request` on a pooled HTTP/2 sender, evicting on transport error.
    ///
    /// Returns `Ok(None)` so the caller falls through to a fresh dial only when the error
    /// occurred pre-send (`ready()`) or the request is safe to retry.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_on_pooled_h2(
        &self,
        host: &str,
        port: u16,
        mut sender: H2Sender,
        method: &Method,
        body: Option<&[u8]>,
        request: Request<Full<Bytes>>,
        max_body_bytes: usize,
    ) -> Result<Option<PooledH2Response>, NetError> {
        match send_on_h2_sender(&mut sender, request, max_body_bytes).await {
            Ok(resp) => Ok(Some(resp)),
            Err(err @ NetError::ResponseTooLarge { .. }) => Err(err),
            Err(err) => {
                self.evict(host, port);
                let pre_send = matches!(
                    &err,
                    NetError::Http(msg) if msg.starts_with("HTTP/2 connection not ready:")
                );
                if pre_send || can_retry_h2_as_h1(method, body, &err) {
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hyper::client::conn::http2;
    use hyper_util::rt::{TokioExecutor, TokioIo};

    use super::*;

    #[tokio::test]
    async fn reuses_live_handle_and_evicts_closed_handle() -> Result<(), NetError> {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let (sender, conn) = http2::handshake(TokioExecutor::new(), TokioIo::new(client_io))
            .await
            .map_err(|err| NetError::Http(format!("h2 handshake failed: {err}")))?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let pool = H2Pool::new();
        assert!(pool.try_get("example.test", 443).is_none());

        pool.insert("example.test".to_owned(), 443, sender, None);
        let first = pool.try_get("example.test", 443);
        let second = pool.try_get("example.test", 443);
        assert!(first.is_some());
        assert!(second.is_some());
        drop(first);
        drop(second);

        drop(server_io);
        let joined = tokio::time::timeout(Duration::from_secs(2), conn_task).await;
        assert!(joined.is_ok());

        assert!(pool.try_get("example.test", 443).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn evict_removes_existing_origin() -> Result<(), NetError> {
        let (client_io, _server_io) = tokio::io::duplex(4096);
        let (sender, conn) = http2::handshake(TokioExecutor::new(), TokioIo::new(client_io))
            .await
            .map_err(|err| NetError::Http(format!("h2 handshake failed: {err}")))?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let pool = H2Pool::new();
        pool.insert("cdn.example.test".to_owned(), 443, sender, None);
        assert!(pool.try_get("cdn.example.test", 443).is_some());

        pool.evict("cdn.example.test", 443);
        assert!(pool.try_get("cdn.example.test", 443).is_none());
        conn_task.abort();
        Ok(())
    }
}
