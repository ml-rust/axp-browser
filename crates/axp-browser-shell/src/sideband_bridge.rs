//! Background Tokio bridge connecting the `winit` desktop shell to a host presentation sideband.

use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::thread::JoinHandle;
#[cfg(target_os = "linux")]
use std::time::Duration;

use axp_browser_present::{DamageRect, ViewerInputEvent};
#[cfg(target_os = "linux")]
use axp_browser_present::{SealedMemfdMap, SidebandClient, validate_canvas_budget};
#[cfg(target_os = "linux")]
use tokio::net::UnixStream;
#[cfg(target_os = "linux")]
use tokio::sync::mpsc;
use winit::event_loop::EventLoopProxy;

use crate::error::ShellError;

/// Bounded capacity for outbound viewer input events queued for the sideband thread.
#[cfg(target_os = "linux")]
const INPUT_CHANNEL_CAPACITY: usize = 256;

/// Poll timeout for waiting on the next incoming frame before draining outbound inputs.
#[cfg(target_os = "linux")]
const FRAME_POLL_TIMEOUT: Duration = Duration::from_millis(16);

/// Timeout for initial sideband connect and authentication handshakes.
#[cfg(target_os = "linux")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout for sending outbound input events or frame acknowledgements.
#[cfg(target_os = "linux")]
const SEND_INPUT_TIMEOUT: Duration = Duration::from_millis(250);

/// Custom `winit` user event emitted by [`SidebandBridgeHandle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellUserEvent {
    /// A decoded RGBA8 frame ready for partial damage upload into `GpuCompositor`.
    Frame {
        /// Frame width in physical pixels.
        width: u32,
        /// Frame height in physical pixels.
        height: u32,
        /// Dirty rectangle covered by this frame.
        damage: DamageRect,
        /// Copied RGBA8 pixel bytes.
        rgba: Vec<u8>,
    },
    /// The sideband connection closed or encountered an unrecoverable error.
    Disconnected(String),
}

/// Handle to the background sideband client thread bridging frames and input events.
pub struct SidebandBridgeHandle {
    #[cfg(target_os = "linux")]
    input_tx: Option<mpsc::Sender<ViewerInputEvent>>,
    #[cfg(target_os = "linux")]
    shutdown: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    thread: Option<JoinHandle<()>>,
}

impl SidebandBridgeHandle {
    /// Spawn a background single-threaded Tokio bridge connecting to `socket_path`
    /// and forwarding decoded frames to `proxy`.
    #[cfg(target_os = "linux")]
    pub fn spawn(
        socket_path: PathBuf,
        surface_token: String,
        proxy: EventLoopProxy<ShellUserEvent>,
    ) -> Result<Self, ShellError> {
        let (input_tx, input_rx) = mpsc::channel(INPUT_CHANNEL_CAPACITY);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);

        let thread = std::thread::Builder::new()
            .name("axp-sideband-bridge".to_owned())
            .spawn(move || {
                run_bridge_thread(socket_path, surface_token, input_rx, shutdown_flag, proxy);
            })
            .map_err(|err| ShellError::Present(format!("spawn sideband bridge failed: {err}")))?;

        Ok(Self {
            input_tx: Some(input_tx),
            shutdown,
            thread: Some(thread),
        })
    }

    /// Stub returning an error on non-Linux targets where `memfd` sidebands are unavailable.
    #[cfg(not(target_os = "linux"))]
    pub fn spawn(
        _socket_path: PathBuf,
        _surface_token: String,
        _proxy: EventLoopProxy<ShellUserEvent>,
    ) -> Result<Self, ShellError> {
        Err(ShellError::Present(
            "sideband bridge requires Linux".to_owned(),
        ))
    }

    /// Queue a [`ViewerInputEvent`] without blocking the UI thread.
    ///
    /// Returns `false` if the bounded channel is full or the bridge thread has stopped.
    #[must_use]
    pub fn send_input(&self, event: ViewerInputEvent) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.input_tx
                .as_ref()
                .is_some_and(|tx| tx.try_send(event).is_ok())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = event;
            false
        }
    }
}

impl Drop for SidebandBridgeHandle {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.shutdown.store(true, Ordering::Release);
            drop(self.input_tx.take());
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn run_bridge_thread(
    socket_path: PathBuf,
    surface_token: String,
    input_rx: mpsc::Receiver<ViewerInputEvent>,
    shutdown: Arc<AtomicBool>,
    proxy: EventLoopProxy<ShellUserEvent>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = proxy.send_event(ShellUserEvent::Disconnected(format!(
                "sideband runtime init failed: {err}"
            )));
            return;
        }
    };

    if let Err(reason) = runtime.block_on(bridge_loop(
        socket_path,
        surface_token,
        input_rx,
        shutdown,
        proxy.clone(),
    )) {
        let _ = proxy.send_event(ShellUserEvent::Disconnected(reason));
    }
}

#[cfg(target_os = "linux")]
async fn bridge_loop(
    socket_path: PathBuf,
    surface_token: String,
    mut input_rx: mpsc::Receiver<ViewerInputEvent>,
    shutdown: Arc<AtomicBool>,
    proxy: EventLoopProxy<ShellUserEvent>,
) -> Result<(), String> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(&socket_path))
        .await
        .map_err(|_| "sideband connect timed out".to_owned())?
        .map_err(|err| format!("sideband connect failed: {err}"))?;
    let mut client = tokio::time::timeout(
        CONNECT_TIMEOUT,
        SidebandClient::connect_authenticated(stream, &surface_token),
    )
    .await
    .map_err(|_| "sideband auth timed out".to_owned())?
    .map_err(|err| format!("sideband auth failed: {err}"))?;

    if shutdown.load(Ordering::Acquire) {
        return Ok(());
    }

    while !shutdown.load(Ordering::Acquire) {
        while let Ok(ev) = input_rx.try_recv() {
            if !send_input_bounded(&mut client, &ev, &shutdown, "send_input").await? {
                return Ok(());
            }
        }

        match tokio::time::timeout(FRAME_POLL_TIMEOUT, client.recv_frame()).await {
            Ok(Ok((meta, fd))) => {
                let expected = validate_canvas_budget(meta.width, meta.height)
                    .map_err(|err| format!("invalid frame dimensions: {err}"))?;
                let expected_len = usize::try_from(expected)
                    .map_err(|_| "frame byte length overflow".to_owned())?;
                let mapped = SealedMemfdMap::from_fd(fd, expected_len)
                    .map_err(|err| format!("memfd map failed: {err}"))?;
                let rgba = mapped.as_slice().to_vec();

                if proxy
                    .send_event(ShellUserEvent::Frame {
                        width: meta.width,
                        height: meta.height,
                        damage: meta.damage,
                        rgba,
                    })
                    .is_err()
                {
                    return Ok(());
                }

                let ack = ViewerInputEvent::AckFrame {
                    frame_id: meta.frame_id,
                };
                if !send_input_bounded(&mut client, &ack, &shutdown, "ack").await? {
                    return Ok(());
                }
            }
            Ok(Err(err)) => {
                if shutdown.load(Ordering::Acquire) {
                    return Ok(());
                }
                return Err(format!("sideband recv_frame failed: {err}"));
            }
            Err(_) => {
                // Poll timeout elapsed; loop back to check shutdown and drain pending inputs.
            }
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
async fn send_input_bounded(
    client: &mut SidebandClient,
    event: &ViewerInputEvent,
    shutdown: &AtomicBool,
    label: &str,
) -> Result<bool, String> {
    match tokio::time::timeout(SEND_INPUT_TIMEOUT, client.send_input(event)).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(err)) if !shutdown.load(Ordering::Acquire) => {
            Err(format!("sideband {label} failed: {err}"))
        }
        Err(_) if !shutdown.load(Ordering::Acquire) => Err(format!("sideband {label} timed out")),
        Ok(Err(_)) | Err(_) => Ok(false),
    }
}
