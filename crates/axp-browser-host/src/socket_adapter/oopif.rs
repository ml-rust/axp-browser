//! Out-of-process iframe helpers for [`SocketPairAdapter`].

use std::sync::atomic::Ordering;

use axp_browser_ipc::HostToRenderer;

use super::adapter::SocketPairAdapter;
use super::wire_codec::expect_navigated;
use crate::adapter::NavigatedState;
use crate::error::HostError;
use crate::oopif_bridge::{CRASHED_SITE_ERROR_HTML, crashed_doc_headers};

impl SocketPairAdapter {
    /// Commit `html` for `url` in a child site process without recursively draining subresources.
    pub(crate) async fn open_url_with_html_direct(
        &self,
        tab_id: u64,
        url: &str,
        html: &str,
    ) -> Result<NavigatedState, HostError> {
        let local_storage_seed = self.load_local_storage_seed(url);
        let reply = self
            .call(HostToRenderer::OpenUrl {
                tab_id,
                url: url.to_owned(),
                html: Some(html.to_owned()),
                local_storage_seed,
            })
            .await?;
        let navigated = expect_navigated(reply)?;
        self.record_frame_nav(&navigated.state).await;
        Ok(navigated.state)
    }

    pub(super) async fn frame_tab_id(&self, frame_id: u64) -> u64 {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map_or(1, |m| m.tab_id)
    }

    pub(super) async fn reap_crashed_oopif_children(&self, parent_frame_id: u64) {
        let Some(bridge) = self.oopif_bridge.as_ref() else {
            return;
        };
        for slot in bridge.reap_crashed_children(parent_frame_id).await {
            let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let hdrs = crashed_doc_headers(&slot);
            let body = CRASHED_SITE_ERROR_HTML.as_bytes();
            let _ = self
                .push_subresource_with_headers(sid, 200, hdrs, body)
                .await;
        }
    }
}
