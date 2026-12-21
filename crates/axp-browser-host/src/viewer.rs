//! Live `AF_UNIX` `memfd` presentation sideband bridge for visual attachment and human takeover.

use std::time::Instant;

use axp_browser_ipc::WireInputEvent;
use axp_browser_present::{DamageRect, SidebandFrameMeta, SidebandServer, ViewerInputEvent};
use axp_browser_proto::ControlOwner;
use tokio::net::UnixStream;

use crate::adapter::{EngineAdapter, InputResult};
use crate::control::ControlArbiter;
use crate::error::HostError;

/// Metadata returned after transferring tab control to a live visual viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeoverSnapshot {
    /// Control generation assigned to the active human takeover session.
    pub control_generation: u64,
    /// Captured frame width in physical pixels.
    pub width: u32,
    /// Captured frame height in physical pixels.
    pub height: u32,
    /// Byte length of the RGBA8 frame buffer published in the sealed `memfd`.
    pub byte_len: u64,
    /// Elapsed wall-clock time for takeover handoff, capture, and publish in milliseconds.
    pub takeover_ms: u64,
}

/// Seal `rgba` in a Linux `memfd` and transmit it over `SCM_RIGHTS` to the attached viewer.
pub async fn publish_live_frame(
    server: &SidebandServer,
    frame_id: u64,
    viewport_revision: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<u64, HostError> {
    let byte_len = u64::try_from(rgba.len())
        .map_err(|_| HostError::InvalidParams("frame byte length overflows u64".to_string()))?;
    let meta = SidebandFrameMeta {
        frame_id,
        viewport_revision,
        width,
        height,
        damage: DamageRect {
            x: 0,
            y: 0,
            width,
            height,
        },
        byte_len,
        devtools: None,
    };
    server
        .send_frame(&meta, rgba)
        .await
        .map_err(|err| HostError::Ipc(err.to_string()))?;
    Ok(byte_len)
}

/// Transfer control of a live frame to the human viewer, capture the current
/// document without reloading, and publish the sealed `memfd` frame.
///
/// Advances `arbiter` first so agent dispatch is blocked on the host
/// immediately, then syncs the new `control_generation` to `engine` so stale
/// agent actions are rejected at the renderer boundary (`B11`). Any subsequent
/// error in `push_control_generation`, `capture`, or `publish_live_frame`
/// leaves `arbiter` fail-closed in `HumanControl`, requiring retry or
/// [`release_to_agent`].
pub async fn attach_and_takeover<E: EngineAdapter>(
    engine: &E,
    arbiter: &mut ControlArbiter,
    frame_id: u64,
    viewport_revision: u64,
    server: &SidebandServer,
    max_width: u32,
    max_height: u32,
) -> Result<TakeoverSnapshot, HostError> {
    let started = Instant::now();
    let control_generation = arbiter.request_human_control();
    engine.push_control_generation(control_generation).await?;

    let capture = engine.capture(frame_id, max_width, max_height).await?;
    let byte_len = publish_live_frame(
        server,
        frame_id,
        viewport_revision,
        capture.width,
        capture.height,
        &capture.rgba,
    )
    .await?;
    let takeover_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(TakeoverSnapshot {
        control_generation,
        width: capture.width,
        height: capture.height,
        byte_len,
        takeover_ms,
    })
}

/// Release human control back to the agent after the renderer confirms the
/// bumped `control_generation`, keeping `arbiter` fail-closed on sync error.
pub async fn release_to_agent<E: EngineAdapter>(
    engine: &E,
    arbiter: &mut ControlArbiter,
    keep_watching: bool,
) -> Result<u64, HostError> {
    let next_gen = arbiter.control_generation().saturating_add(1);
    engine.push_control_generation(next_gen).await?;
    let control_generation = arbiter.release_human_control(keep_watching);
    Ok(control_generation)
}

/// Host-side session bridge pairing an authenticated [`SidebandServer`] with
/// tab control handoffs and live frame publishing.
pub struct ViewerBridge {
    server: SidebandServer,
}

impl ViewerBridge {
    /// Wrap an already-authenticated [`SidebandServer`].
    #[must_use]
    pub const fn new(server: SidebandServer) -> Self {
        Self { server }
    }

    /// Authenticate an incoming viewer Unix socket via `SO_PEERCRED` and
    /// constant-time `surface_token` matching.
    pub async fn authenticate_viewer(
        stream: UnixStream,
        expected_token: &str,
        expected_uid: u32,
    ) -> Result<Self, HostError> {
        let server = SidebandServer::authenticate_viewer(stream, expected_token, expected_uid)
            .await
            .map_err(|err| HostError::Ipc(err.to_string()))?;
        Ok(Self { server })
    }

    /// Borrow the underlying [`SidebandServer`].
    #[must_use]
    pub const fn server(&self) -> &SidebandServer {
        &self.server
    }

    /// Mutably borrow the underlying [`SidebandServer`].
    pub const fn server_mut(&mut self) -> &mut SidebandServer {
        &mut self.server
    }

    /// Consume the bridge and return its underlying [`SidebandServer`].
    #[must_use]
    pub fn into_inner(self) -> SidebandServer {
        self.server
    }

    /// Publish an RGBA8 frame over the viewer's sealed `memfd` sideband.
    pub async fn publish_frame(
        &self,
        frame_id: u64,
        viewport_revision: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<u64, HostError> {
        publish_live_frame(
            &self.server,
            frame_id,
            viewport_revision,
            width,
            height,
            rgba,
        )
        .await
    }

    /// Perform human takeover, capture the live frame without reloading, and
    /// publish the sealed `memfd` snapshot to the attached viewer.
    pub async fn attach_and_takeover<E: EngineAdapter>(
        &self,
        engine: &E,
        arbiter: &mut ControlArbiter,
        frame_id: u64,
        viewport_revision: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<TakeoverSnapshot, HostError> {
        attach_and_takeover(
            engine,
            arbiter,
            frame_id,
            viewport_revision,
            &self.server,
            max_width,
            max_height,
        )
        .await
    }

    /// Release human control back to the agent and sync the renderer fence.
    pub async fn release_to_agent<E: EngineAdapter>(
        &self,
        engine: &E,
        arbiter: &mut ControlArbiter,
        keep_watching: bool,
    ) -> Result<u64, HostError> {
        release_to_agent(engine, arbiter, keep_watching).await
    }

    /// Receive the next input event or frame acknowledgement from the viewer.
    pub async fn recv_input(&mut self) -> Result<ViewerInputEvent, HostError> {
        self.server
            .recv_input()
            .await
            .map_err(|err| HostError::Ipc(err.to_string()))
    }

    /// Translate and forward a viewer input event when human takeover is active at `expected_generation`.
    pub async fn dispatch_input<E: EngineAdapter>(
        &self,
        engine: &E,
        arbiter: &ControlArbiter,
        frame_id: u64,
        expected_generation: u64,
        event: ViewerInputEvent,
    ) -> Result<Option<InputResult>, HostError> {
        dispatch_viewer_input(engine, arbiter, frame_id, expected_generation, event).await
    }
}

/// Translate a sideband [`ViewerInputEvent`] into an IPC [`WireInputEvent`].
///
/// Returns `Ok(None)` for `AckFrame`, and rejects non-finite wheel deltas or
/// invalid `KeyDown` key lengths (`1..=64` bytes).
pub fn translate_viewer_input(
    event: ViewerInputEvent,
) -> Result<Option<WireInputEvent>, HostError> {
    match event {
        ViewerInputEvent::PointerMove { x, y } => Ok(Some(WireInputEvent::PointerMove { x, y })),
        ViewerInputEvent::PointerDown { x, y, button } => {
            Ok(Some(WireInputEvent::PointerDown { x, y, button }))
        }
        ViewerInputEvent::PointerUp { x, y, button } => {
            Ok(Some(WireInputEvent::PointerUp { x, y, button }))
        }
        ViewerInputEvent::Wheel { dx, dy } => {
            if !dx.is_finite() || !dy.is_finite() {
                return Err(HostError::InvalidParams(
                    "viewer wheel delta must be finite".to_owned(),
                ));
            }
            Ok(Some(WireInputEvent::Wheel { dx, dy }))
        }
        ViewerInputEvent::KeyDown { key } => {
            if key.is_empty() || key.len() > 64 {
                return Err(HostError::InvalidParams(
                    "viewer KeyDown key must be 1..=64 bytes".to_owned(),
                ));
            }
            Ok(Some(WireInputEvent::KeyDown { key }))
        }
        ViewerInputEvent::TextInput { text } => Ok(Some(WireInputEvent::TextInput { text })),
        ViewerInputEvent::AckFrame { .. } => Ok(None),
    }
}

/// Dispatch a viewer input event to `engine` only while human takeover is active
/// and `expected_generation` matches `arbiter.control_generation()`.
pub async fn dispatch_viewer_input<E: EngineAdapter>(
    engine: &E,
    arbiter: &ControlArbiter,
    frame_id: u64,
    expected_generation: u64,
    event: ViewerInputEvent,
) -> Result<Option<InputResult>, HostError> {
    if arbiter.owner() != ControlOwner::Human {
        return Err(HostError::Unauthorized(
            "human takeover not active; viewer input rejected".to_owned(),
        ));
    }
    let live_gen = arbiter.control_generation();
    if live_gen != expected_generation {
        return Err(HostError::StaleControlGeneration {
            expected: live_gen,
            actual: expected_generation,
        });
    }
    let Some(wire_event) = translate_viewer_input(event)? else {
        return Ok(None);
    };
    engine.send_input(frame_id, wire_event).await.map(Some)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;

    use axp_browser_present::{PresentationMode, SidebandClient};
    use axp_browser_proto::ControlOwner;

    use super::*;
    use crate::adapter::InProcessTestAdapter;

    #[tokio::test]
    async fn viewer_bridge_takeover_publishes_sealed_memfd_and_releases() -> Result<(), HostError> {
        let uid = std::fs::metadata("/proc/self")
            .map_err(|e| HostError::Server(e.to_string()))?
            .uid();
        let (host_stream, viewer_stream) =
            UnixStream::pair().map_err(|e| HostError::Ipc(e.to_string()))?;

        let token = "unit-test-surface-token";
        let auth_task = tokio::spawn(async move {
            ViewerBridge::authenticate_viewer(host_stream, token, uid).await
        });

        let mut client = SidebandClient::connect_authenticated(viewer_stream, token)
            .await
            .map_err(|e| HostError::Ipc(e.to_string()))?;
        let mut bridge = auth_task
            .await
            .map_err(|e| HostError::Server(e.to_string()))??;

        let engine = InProcessTestAdapter::new();
        let nav = engine.open_url(1, "http://example.invalid").await?;
        let mut arbiter = ControlArbiter::default();

        let snap = bridge
            .attach_and_takeover(&engine, &mut arbiter, nav.frame_id, 0, 16, 16)
            .await?;
        assert_eq!(snap.control_generation, 1);
        assert_eq!(arbiter.owner(), ControlOwner::Human);
        assert_eq!(arbiter.mode(), PresentationMode::HumanControl);
        assert_eq!(engine.live_control_generation(), 1);
        assert_eq!(
            snap.byte_len,
            u64::from(snap.width) * u64::from(snap.height) * 4
        );
        assert_eq!(
            arbiter.check_agent_dispatch(Some(0)),
            Err(HostError::HumanControlActive { generation: 1 })
        );

        let (meta, fd) = client
            .recv_frame()
            .await
            .map_err(|e| HostError::Ipc(e.to_string()))?;
        assert_eq!(meta.frame_id, nav.frame_id);
        assert_eq!(meta.width, snap.width);
        assert_eq!(meta.height, snap.height);
        assert_eq!(meta.byte_len, snap.byte_len);

        let mut file = std::fs::File::from(fd);
        let mut rgba = Vec::new();
        file.read_to_end(&mut rgba)
            .map_err(|e| HostError::Ipc(e.to_string()))?;
        assert_eq!(rgba.len() as u64, snap.byte_len);
        assert!(rgba.iter().any(|&b| b != 0));

        let ack = ViewerInputEvent::AckFrame {
            frame_id: meta.frame_id,
        };
        client
            .send_input(&ack)
            .await
            .map_err(|e| HostError::Ipc(e.to_string()))?;
        assert_eq!(bridge.recv_input().await?, ack);

        let resumed_gen = bridge
            .release_to_agent(&engine, &mut arbiter, false)
            .await?;
        assert_eq!(resumed_gen, 2);
        assert_eq!(arbiter.owner(), ControlOwner::Agent);
        assert_eq!(arbiter.mode(), PresentationMode::Unwatched);
        assert_eq!(engine.live_control_generation(), 2);
        arbiter.check_agent_dispatch(Some(2))?;
        Ok(())
    }

    #[tokio::test]
    async fn dispatch_viewer_input_fences_owner_and_generation() -> Result<(), HostError> {
        let engine = InProcessTestAdapter::new();
        let nav = engine.open_url(1, "http://example.invalid").await?;
        let mut arbiter = ControlArbiter::default();

        // Reject when agent owns control.
        let agent_err = dispatch_viewer_input(
            &engine,
            &arbiter,
            nav.frame_id,
            0,
            ViewerInputEvent::PointerMove { x: 10, y: 20 },
        )
        .await;
        assert!(matches!(agent_err, Err(HostError::Unauthorized(_))));

        // Take human control (generation 1).
        let human_gen = arbiter.request_human_control();
        let stale_err = dispatch_viewer_input(
            &engine,
            &arbiter,
            nav.frame_id,
            0,
            ViewerInputEvent::PointerMove { x: 10, y: 20 },
        )
        .await;
        assert_eq!(
            stale_err,
            Err(HostError::StaleControlGeneration {
                expected: human_gen,
                actual: 0,
            })
        );

        // AckFrame returns Ok(None).
        assert_eq!(
            dispatch_viewer_input(
                &engine,
                &arbiter,
                nav.frame_id,
                human_gen,
                ViewerInputEvent::AckFrame {
                    frame_id: nav.frame_id
                },
            )
            .await?,
            None
        );

        // Valid events forward cleanly.
        for event in [
            ViewerInputEvent::PointerMove { x: 5, y: 6 },
            ViewerInputEvent::PointerDown {
                x: 5,
                y: 6,
                button: 0,
            },
            ViewerInputEvent::PointerUp {
                x: 5,
                y: 6,
                button: 0,
            },
            ViewerInputEvent::Wheel { dx: 0.0, dy: 24.0 },
            ViewerInputEvent::KeyDown {
                key: "Enter".to_owned(),
            },
            ViewerInputEvent::TextInput {
                text: "ok".to_owned(),
            },
        ] {
            let res =
                dispatch_viewer_input(&engine, &arbiter, nav.frame_id, human_gen, event).await?;
            assert!(res.is_some());
        }

        // Invalid wheel delta and invalid key length are rejected.
        assert!(matches!(
            translate_viewer_input(ViewerInputEvent::Wheel {
                dx: f32::NAN,
                dy: 0.0
            }),
            Err(HostError::InvalidParams(_))
        ));
        assert!(matches!(
            translate_viewer_input(ViewerInputEvent::KeyDown { key: String::new() }),
            Err(HostError::InvalidParams(_))
        ));
        assert!(matches!(
            translate_viewer_input(ViewerInputEvent::KeyDown {
                key: "k".repeat(65)
            }),
            Err(HostError::InvalidParams(_))
        ));
        Ok(())
    }
}
