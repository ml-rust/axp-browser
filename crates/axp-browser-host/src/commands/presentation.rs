//! Presentation attach/detach commands preserving live tabs, frames, and document epochs.

use crate::adapter::EngineAdapter;
use crate::commands::envelope::BrowserCommandService;
use crate::error::HostError;

/// Active presentation mode for the browser host window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationMode {
    /// Headless virtual mode with no attached visual presentation surface.
    HeadlessVirtual,
    /// Headless offscreen surface attached for deterministic rendering and capture.
    OffscreenAttached,
    /// Interactive graphical viewer window attached.
    GraphicalAttached,
}

/// Result returned after attaching a presentation surface to a live window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachPresentationResult {
    /// Identifier of the attached window.
    pub window_id: u64,
    /// Resulting active [`PresentationMode`].
    pub mode: PresentationMode,
    /// Live active tab identifier in `window_id`, if any.
    pub active_tab_id: Option<u64>,
    /// Root frame identifier of the active tab, if any.
    pub active_frame_id: Option<u64>,
    /// Document epoch of the active tab, if any.
    pub active_document_epoch: Option<u64>,
    /// Measured presentation viewport width in logical pixels.
    pub viewport_width: u32,
    /// Measured presentation viewport height in logical pixels.
    pub viewport_height: u32,
    /// Authoritative host state revision after attach.
    pub revision: u64,
}

/// Result returned after detaching a presentation surface from a live window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachPresentationResult {
    /// Identifier of the detached window.
    pub window_id: u64,
    /// Resulting active [`PresentationMode`] (always [`PresentationMode::HeadlessVirtual`]).
    pub mode: PresentationMode,
    /// Number of open tabs preserved across detach.
    pub preserved_tab_count: usize,
    /// Authoritative host state revision after detach.
    pub revision: u64,
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Attach a presentation surface to an existing live window without creating tabs,
    /// navigating, or reloading.
    pub async fn attach_presentation(
        &self,
        window_id: u64,
        mode: PresentationMode,
        width: u32,
        height: u32,
        token: &str,
    ) -> Result<AttachPresentationResult, HostError> {
        if token.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "presentation attach token must be non-empty".to_owned(),
            ));
        }
        if width == 0 || height == 0 {
            return Err(HostError::InvalidParams(format!(
                "presentation viewport dimensions must be positive, got {width}x{height}"
            )));
        }

        let active_tab_id = self.state.active_tab_id(window_id);
        let (active_frame_id, active_document_epoch) = {
            let tabs = self.state.tabs.lock().await;
            let live_tab = active_tab_id.and_then(|id| tabs.get(&id));
            (
                live_tab.map(|tab| tab.root_frame_id),
                live_tab.map(|tab| tab.document_epoch),
            )
        };

        self.state.set_measured_viewport(width, height, true);
        self.state
            .set_presentation_state(mode, Some(token.to_owned()))?;
        let revision = self.state.next_rev();

        Ok(AttachPresentationResult {
            window_id,
            mode,
            active_tab_id,
            active_frame_id,
            active_document_epoch,
            viewport_width: width,
            viewport_height: height,
            revision,
        })
    }

    /// Detach any attached presentation surface while preserving all live tabs and engine frames.
    pub async fn detach_presentation(
        &self,
        window_id: u64,
    ) -> Result<DetachPresentationResult, HostError> {
        let preserved_tab_count = self.state.tabs.lock().await.len();
        self.state
            .set_presentation_state(PresentationMode::HeadlessVirtual, None)?;
        self.state.with_ui_state(|ui| {
            let (width, height) = ui.viewport();
            ui.set_measured_viewport(width, height, false);
        })?;
        let revision = self.state.next_rev();

        Ok(DetachPresentationResult {
            window_id,
            mode: PresentationMode::HeadlessVirtual,
            preserved_tab_count,
            revision,
        })
    }

    /// Return the current host [`PresentationMode`].
    #[must_use]
    pub fn presentation_mode(&self) -> PresentationMode {
        self.state.presentation_mode()
    }
}
