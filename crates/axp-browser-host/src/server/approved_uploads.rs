//! Bounded retention of verified `O_NOFOLLOW` upload file descriptors.
//!
//! Keeps open `std::fs::File` handles returned by `TransferBroker::open_approved_upload`
//! so consumers reuse the exact verified descriptor instead of re-opening by path.

use std::collections::VecDeque;
use std::fs::File;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Maximum number of verified upload descriptors retained concurrently per server.
pub(crate) const MAX_APPROVED_UPLOADS: usize = 32;

struct ApprovedUploadEntry {
    profile_id: String,
    transfer_id: String,
    filename: String,
    file: File,
}

/// Bounded FIFO map storing verified upload `File` handles keyed by `(profile_id, transfer_id)`.
#[derive(Default)]
pub(crate) struct ApprovedUploadStore {
    entries: VecDeque<ApprovedUploadEntry>,
}

impl ApprovedUploadStore {
    pub(crate) fn insert(
        &mut self,
        profile_id: String,
        transfer_id: String,
        filename: String,
        file: File,
    ) {
        self.entries
            .retain(|e| !(e.profile_id == profile_id && e.transfer_id == transfer_id));
        if self.entries.len() >= MAX_APPROVED_UPLOADS {
            self.entries.pop_front();
        }
        self.entries.push_back(ApprovedUploadEntry {
            profile_id,
            transfer_id,
            filename,
            file,
        });
    }

    pub(crate) fn take_with_name(
        &mut self,
        profile_id: &str,
        transfer_id: &str,
    ) -> Option<(String, File)> {
        let pos = self
            .entries
            .iter()
            .position(|e| e.profile_id == profile_id && e.transfer_id == transfer_id)?;
        self.entries.remove(pos).map(|e| (e.filename, e.file))
    }
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Store a verified `O_NOFOLLOW` upload `File` descriptor scoped to `(profile_id, transfer_id)`.
    pub(crate) fn store_approved_upload(
        &self,
        profile_id: &str,
        transfer_id: &str,
        filename: &str,
        file: File,
    ) {
        if let Ok(mut guard) = self.approved_uploads.lock() {
            guard.insert(
                profile_id.to_owned(),
                transfer_id.to_owned(),
                filename.to_owned(),
                file,
            );
        }
    }

    /// Take and return the verified `O_NOFOLLOW` upload `File` descriptor and filename for
    /// `(profile_id, transfer_id)`.
    pub(crate) async fn take_approved_upload_with_name(
        &self,
        profile_id: &str,
        transfer_id: &str,
    ) -> Option<(String, File)> {
        self.approved_uploads
            .lock()
            .ok()
            .and_then(|mut guard| guard.take_with_name(profile_id, transfer_id))
    }

    /// Take and return the verified `O_NOFOLLOW` upload `File` descriptor for `(profile_id, transfer_id)`.
    ///
    /// Returns `None` if no handle is stored or if `profile_id` does not match the uploader.
    pub async fn take_approved_upload(&self, profile_id: &str, transfer_id: &str) -> Option<File> {
        self.take_approved_upload_with_name(profile_id, transfer_id)
            .await
            .map(|(_, file)| file)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::DirBuilderExt as _;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde_json::json;

    use crate::adapter::InProcessTestAdapter;
    use crate::server::provider::control_transfer::handle_transfer;
    use crate::server::state::{BrowserServerOptions, BrowserServerState};

    #[tokio::test]
    async fn check_upload_retains_verified_fd_scoped_by_profile()
    -> Result<(), Box<dyn std::error::Error>> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root =
            std::env::temp_dir().join(format!("axp-upload-fd-{}-{nonce}", std::process::id()));
        let uploads = root.join("uploads");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&uploads)?;
        std::fs::write(uploads.join("doc.txt"), b"verified-upload-bytes")?;

        let state = Arc::new(BrowserServerState::with_options(
            Arc::new(InProcessTestAdapter::new()),
            BrowserServerOptions {
                transfer_root: Some(root.clone()),
                enforce_agent_grants: false,
                ..BrowserServerOptions::default()
            },
        )?);
        let out = handle_transfer(
            &state,
            &json!({ "action": "check_upload", "rel_path": "doc.txt" }),
        )
        .await?;
        let val: serde_json::Value = serde_json::from_str(&serde_json::to_string(&out.result)?)?;
        let transfer_id = val["transfer_id"]
            .as_str()
            .ok_or("missing transfer_id")?
            .to_owned();

        assert!(
            state
                .take_approved_upload("other-profile", &transfer_id)
                .await
                .is_none()
        );
        let mut file = state
            .take_approved_upload("default", &transfer_id)
            .await
            .ok_or("expected retained upload fd")?;
        let mut contents = String::new();
        file.read_to_string(&mut contents)?;
        assert_eq!(contents, "verified-upload-bytes");
        assert!(
            state
                .take_approved_upload("default", &transfer_id)
                .await
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}
