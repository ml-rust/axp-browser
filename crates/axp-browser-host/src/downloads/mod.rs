//! Browser download manager, atomic filesystem helpers, and persistent history store.

mod fs;
mod manager;
mod store;
mod worker;

pub use fs::{
    allocate_unique_part_path, apply_best_effort_quarantine, resolve_default_download_dir,
};
pub use manager::{DEFAULT_MAX_DOWNLOAD_BYTES, DownloadManager, DownloadManagerConfig};
pub use store::{DownloadStore, MAX_DOWNLOAD_HISTORY_ENTRIES, StoredDownload};
