//! Streaming HTTPS update client with manifest verification, anti-rollback, and atomic staging.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use axp_browser_net::{NetworkClient, NetworkClientConfig, NetworkRequest, StreamingResponse};
use axp_browser_proto::{HostEvent, check_path_not_symlink, unique_temp_path};
use ring::digest::{Context, SHA256};
use tokio::sync::mpsc::Sender;

use crate::error::HostError;
use crate::updater::{
    UpdateManifest, is_newer_version, validate_update_url, verify_digest_hex_constant_time,
    verify_manifest_with_keyring,
};

const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Maximum permitted size for a downloaded update artifact (512 MiB).
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

/// Configuration for [`UpdateClient`].
#[derive(Debug, Clone)]
pub struct UpdateClientConfig {
    /// Directory where `.part` downloads and verified staged artifacts are stored.
    pub updates_dir: PathBuf,
    /// HTTPS URL pointing to the signed [`UpdateManifest`] JSON document.
    pub manifest_url: String,
    /// Trusted Ed25519 signing keyring as `(key_id, raw_key_bytes)` pairs.
    pub public_keys: Vec<(String, [u8; 32])>,
}

/// Asynchronous updater that fetches, verifies, and atomically stages signed releases.
pub struct UpdateClient {
    config: UpdateClientConfig,
    client: NetworkClient,
    #[cfg(test)]
    allow_insecure_test_url: bool,
}

impl UpdateClient {
    /// Construct an [`UpdateClient`] using the default SSRF-enforcing [`NetworkClient`].
    pub fn new(config: UpdateClientConfig) -> Result<Self, HostError> {
        let client = NetworkClient::new(NetworkClientConfig::default()).map_err(|err| {
            HostError::Server(format!("failed to initialize update client: {err}"))
        })?;
        Ok(Self {
            config,
            client,
            #[cfg(test)]
            allow_insecure_test_url: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(config: UpdateClientConfig, client: NetworkClient) -> Self {
        Self {
            config,
            client,
            allow_insecure_test_url: true,
        }
    }

    fn allow_loopback_http(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_insecure_test_url
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Check for an update and stream a verified artifact into `updates_dir`.
    ///
    /// Returns `Ok(None)` immediately with zero network calls when `check_for_updates` is `false`,
    /// or when the manifest version is not newer than `current_version` on the same channel.
    pub async fn check_and_stage(
        &self,
        current_version: &str,
        current_channel: &str,
        check_for_updates: bool,
        event_tx: Option<&Sender<HostEvent>>,
    ) -> Result<Option<PathBuf>, HostError> {
        if !check_for_updates {
            return Ok(None);
        }
        let allow_loopback = self.allow_loopback_http();
        validate_update_url(&self.config.manifest_url, "manifest_url", allow_loopback)?;

        let manifest = self.fetch_manifest().await?;
        let key_refs: Vec<(&str, [u8; 32])> = self
            .config
            .public_keys
            .iter()
            .map(|(id, key)| (id.as_str(), *key))
            .collect();
        self.verify_manifest(&manifest, &key_refs)?;

        let allow_channel_switch = manifest.channel != current_channel;
        if !is_newer_version(&manifest.version, current_version, allow_channel_switch)? {
            return Ok(None);
        }

        validate_version_filename(&manifest.version)?;
        let safe_version = &manifest.version;
        let updates_dir = self.config.updates_dir.clone();
        run_blocking("create updates directory", move || {
            ensure_not_symlink(&updates_dir, "updates_dir")?;
            std::fs::create_dir_all(&updates_dir).map_err(|err| {
                HostError::Storage(format!("failed to create updates directory: {err}"))
            })?;
            ensure_not_symlink(&updates_dir, "updates_dir")
        })
        .await?;

        let part_path =
            unique_temp_path(&self.config.updates_dir, &format!("update-{safe_version}-"));
        let ext = artifact_extension(&manifest.artifact_url);
        let final_path = self
            .config
            .updates_dir
            .join(format!("verified-{safe_version}.{ext}"));
        let part_check = part_path.clone();
        let final_check = final_path.clone();
        run_blocking("check staging paths", move || {
            ensure_not_symlink(&part_check, "part_path")?;
            ensure_not_symlink(&final_check, "final_path")
        })
        .await?;

        if let Err(err) = self.stream_and_verify_artifact(&manifest, &part_path).await {
            let rm_path = part_path.clone();
            let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(&rm_path)).await;
            return Err(err);
        }

        let src_path = part_path.clone();
        let dst_path = final_path.clone();
        run_blocking("finalize staged update artifact", move || {
            std::fs::rename(&src_path, &dst_path).map_err(|err| {
                let _ = std::fs::remove_file(&src_path);
                HostError::Storage(format!("failed to finalize staged update artifact: {err}"))
            })
        })
        .await?;

        if let Some(tx) = event_tx {
            let _ = tx
                .send(HostEvent::UpdateReady {
                    version: manifest.version,
                    channel: manifest.channel,
                })
                .await;
        }
        Ok(Some(final_path))
    }

    fn verify_manifest(
        &self,
        manifest: &UpdateManifest,
        keys: &[(&str, [u8; 32])],
    ) -> Result<(), HostError> {
        #[cfg(test)]
        if self.allow_insecure_test_url {
            return crate::updater::verify_manifest_with_keyring_allow_loopback(manifest, keys);
        }
        verify_manifest_with_keyring(manifest, keys)
    }

    async fn fetch_manifest(&self) -> Result<UpdateManifest, HostError> {
        let req = NetworkRequest::get(&self.config.manifest_url);
        let mut resp =
            self.client.send_stream(&req).await.map_err(|err| {
                HostError::Server(format!("failed to fetch update manifest: {err}"))
            })?;
        validate_update_url(resp.final_url(), "manifest_url", self.allow_loopback_http())?;
        ensure_http_success(&resp, "update manifest")?;
        let bytes = read_bounded_body(&mut resp, MAX_MANIFEST_BYTES).await?;
        serde_json::from_slice(&bytes).map_err(|err| {
            HostError::InvalidInput(format!("update manifest JSON is invalid: {err}"))
        })
    }

    async fn stream_and_verify_artifact(
        &self,
        manifest: &UpdateManifest,
        part_path: &Path,
    ) -> Result<(), HostError> {
        let req = NetworkRequest::get(&manifest.artifact_url);
        let mut resp = self.client.send_stream(&req).await.map_err(|err| {
            HostError::Server(format!("failed to download update artifact: {err}"))
        })?;
        validate_update_url(resp.final_url(), "artifact_url", self.allow_loopback_http())?;
        ensure_http_success(&resp, "update artifact")?;

        let open_path = part_path.to_path_buf();
        let mut file = run_blocking("create .part file", move || {
            ensure_not_symlink(&open_path, "part_path")?;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&open_path)
                .map_err(|err| HostError::Storage(format!("failed to create .part file: {err}")))
        })
        .await?;
        let mut hasher = Context::new(&SHA256);
        let mut total_bytes: u64 = 0;

        while let Some(chunk) = resp
            .next_chunk()
            .await
            .map_err(|err| HostError::Server(format!("error streaming update artifact: {err}")))?
        {
            let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            total_bytes = total_bytes.checked_add(chunk_len).ok_or_else(|| {
                HostError::Storage("update artifact exceeds maximum allowed size".to_owned())
            })?;
            if total_bytes > MAX_ARTIFACT_BYTES {
                return Err(HostError::Storage(format!(
                    "update artifact exceeds maximum allowed size ({MAX_ARTIFACT_BYTES} bytes)"
                )));
            }
            hasher.update(&chunk);
            file = run_blocking("write update .part file", move || {
                file.write_all(&chunk).map_err(|err| {
                    HostError::Storage(format!("failed writing update .part file: {err}"))
                })?;
                Ok(file)
            })
            .await?;
        }

        run_blocking("sync update .part file", move || {
            file.flush().map_err(|err| {
                HostError::Storage(format!("failed flushing update .part file: {err}"))
            })?;
            file.sync_all().map_err(|err| {
                HostError::Storage(format!("failed syncing update .part file: {err}"))
            })?;
            drop(file);
            Ok(())
        })
        .await?;

        let digest = hasher.finish();
        verify_digest_hex_constant_time(digest.as_ref(), &manifest.sha256_hex)
    }
}

fn ensure_http_success(resp: &StreamingResponse, label: &str) -> Result<(), HostError> {
    let status = resp.status();
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(HostError::Server(format!(
            "{label} request returned HTTP {status}"
        )))
    }
}

async fn run_blocking<T, F>(label: &'static str, f: F) -> Result<T, HostError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, HostError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| HostError::Storage(format!("{label} task failed: {err}")))?
}

async fn read_bounded_body(
    resp: &mut StreamingResponse,
    max_bytes: usize,
) -> Result<Vec<u8>, HostError> {
    let initial_cap = resp
        .header("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&len| len <= max_bytes)
        .unwrap_or(0);
    let mut out = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .next_chunk()
        .await
        .map_err(|err| HostError::Server(format!("error reading update manifest: {err}")))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(HostError::InvalidInput(
                "update manifest exceeds maximum allowed size".to_owned(),
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn ensure_not_symlink(path: &Path, label: &str) -> Result<(), HostError> {
    check_path_not_symlink(path)
        .map_err(|err| HostError::Storage(format!("{label} rejected: {err}")))?;
    Ok(())
}

fn validate_version_filename(version: &str) -> Result<(), HostError> {
    if version.is_empty()
        || version.trim() != version
        || version.contains("..")
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(HostError::InvalidInput(
            "update manifest version is unsafe as a filename".to_owned(),
        ));
    }
    Ok(())
}

fn artifact_extension(artifact_url: &str) -> &'static str {
    let path = url::Url::parse(artifact_url)
        .ok()
        .map(|u| u.path().to_owned())
        .unwrap_or_default();
    if path.ends_with(".tar.gz") {
        "tar.gz"
    } else if path.ends_with(".tar.zst") {
        "tar.zst"
    } else if path.ends_with(".zip") {
        "zip"
    } else {
        "bin"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::encode_hex;
    use crate::updater::canonical_manifest_payload;
    use axp_browser_net::IpFilterPolicy;
    use ring::digest::digest;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_client(updates_dir: PathBuf, manifest_url: String, pub_key: [u8; 32]) -> UpdateClient {
        let net_cfg = NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            ..NetworkClientConfig::default()
        };
        let net = NetworkClient::new(net_cfg).unwrap();
        let cfg = UpdateClientConfig {
            updates_dir,
            manifest_url,
            public_keys: vec![("test-key".to_owned(), pub_key)],
        };
        UpdateClient::new_for_test(cfg, net)
    }

    fn make_manifest(
        seed: [u8; 32],
        version: &str,
        artifact_url: String,
        sha256_hex: String,
    ) -> (UpdateManifest, [u8; 32]) {
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let pub_key: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();
        let mut manifest = UpdateManifest {
            version: version.to_owned(),
            channel: "stable".to_owned(),
            platform: "x86_64-unknown-linux-gnu".to_owned(),
            artifact_url,
            sha256_hex,
            published_at: "2026-12-22T00:00:00Z".to_owned(),
            signature_hex: String::new(),
            key_id: "test-key".to_owned(),
        };
        let payload = canonical_manifest_payload(&manifest);
        manifest.signature_hex = encode_hex(kp.sign(&payload).as_ref());
        (manifest, pub_key)
    }

    async fn spawn_one_shot_server(
        routes: Vec<(String, Vec<u8>)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for _ in 0..routes.len() {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = routes
                    .iter()
                    .find(|(p, _)| p == path)
                    .map(|(_, b)| b.as_slice())
                    .unwrap_or(b"");
                let status = if routes.iter().any(|(p, _)| p == path) {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(body).await;
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn disabled_update_check_makes_zero_network_calls() {
        let dir = std::env::temp_dir().join(format!("axp-upd-off-{}", std::process::id()));
        let client = test_client(
            dir.clone(),
            "http://127.0.0.1:1/unreachable.json".to_owned(),
            [0u8; 32],
        );
        let result = client.check_and_stage("0.1.0", "stable", false, None).await;
        assert_eq!(result.unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn streaming_sha256_mismatch_deletes_part_file() {
        let dir = std::env::temp_dir().join(format!("axp-upd-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let expected_sha = encode_hex(digest(&SHA256, b"good-artifact-bytes").as_ref());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let manifest_url = format!("http://{addr}/manifest.json");
        let artifact_url = format!("http://{addr}/artifact.tar.gz");
        let (manifest, pub_key) = make_manifest([9u8; 32], "0.2.0", artifact_url, expected_sha);
        let manifest_json = serde_json::to_vec(&manifest).unwrap();
        let routes = [
            ("/manifest.json".to_owned(), manifest_json),
            ("/artifact.tar.gz".to_owned(), b"corrupted-bytes".to_vec()),
        ];
        let server = tokio::spawn(async move {
            for _ in 0..routes.len() {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = routes
                    .iter()
                    .find(|(p, _)| p == path)
                    .map(|(_, b)| b.as_slice())
                    .unwrap_or(b"");
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(body).await;
            }
        });

        let client = test_client(dir.clone(), manifest_url, pub_key);
        let err = client
            .check_and_stage("0.1.0", "stable", true, None)
            .await
            .unwrap_err();
        assert!(matches!(err, HostError::InvalidInput(_)));
        assert!(!dir.join("0.2.0.part").exists());

        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn anti_rollback_rejects_older_or_equal_version() {
        let dir = std::env::temp_dir().join(format!("axp-upd-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let sha = encode_hex(digest(&SHA256, b"artifact").as_ref());
        let (manifest, pub_key) = make_manifest(
            [4u8; 32],
            "0.2.0",
            "http://127.0.0.1:9/unused.tar.gz".to_owned(),
            sha,
        );
        let manifest_json = serde_json::to_vec(&manifest).unwrap();
        let (base, server) =
            spawn_one_shot_server(vec![("/manifest.json".to_owned(), manifest_json)]).await;

        let client = test_client(dir.clone(), format!("{base}/manifest.json"), pub_key);
        let res = client
            .check_and_stage("0.2.0", "stable", true, None)
            .await
            .unwrap();
        assert_eq!(res, None);
        assert!(!dir.join("0.2.0.part").exists());

        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
