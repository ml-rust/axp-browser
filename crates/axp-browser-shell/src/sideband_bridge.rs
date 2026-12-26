//! Background Tokio bridge connecting the `winit` desktop shell to a host presentation sideband.

use std::net::SocketAddr;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use axp_browser_present::{
    DamageRect, TcpSidebandClient, TcpSidebandPacket, TcpSidebandReader, TcpSidebandWriter,
    ViewerInputEvent, validate_canvas_budget,
};
#[cfg(target_os = "linux")]
use axp_browser_present::{
    SealedMemfdMap, SidebandClient, SidebandReader, SidebandReceivedPacket, SidebandWriter,
};
use axp_browser_proto::{DevToolsSnapshot, HostEvent};
#[cfg(target_os = "linux")]
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use winit::event_loop::EventLoopProxy;

use crate::error::ShellError;

/// Bounded capacity for outbound viewer input events queued for the sideband thread.
const INPUT_CHANNEL_CAPACITY: usize = 256;

/// Timeout for initial sideband connect and authentication handshakes.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout for sending outbound input events or frame acknowledgements.
const SEND_INPUT_TIMEOUT: Duration = Duration::from_millis(250);

/// Cross-OS endpoint describing how the shell connects to the host presentation sideband.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebandEndpoint {
    /// Local Linux `AF_UNIX` + `memfd` presentation sideband socket path.
    #[cfg(target_os = "linux")]
    Unix(PathBuf),
    /// Loopback TCP presentation sideband address usable on Linux, macOS, and Windows.
    Tcp(SocketAddr),
}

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
        /// Optional live DevTools snapshot associated with this frame.
        devtools: Option<Box<DevToolsSnapshot>>,
    },
    /// A structured host event received over the sideband without a frame payload.
    HostEvent(HostEvent),
    /// Result of an asynchronous native file dialog request.
    FileDialogResult {
        /// Identifier matching the originating file dialog request.
        request_id: u64,
        /// Selected file path, or `None` if canceled.
        path: Option<PathBuf>,
    },
    /// Wake the event loop immediately to drain asynchronous control, settings, or AccessKit queues.
    WakeAsyncFeedback,
    /// The sideband connection closed or encountered an unrecoverable error.
    Disconnected(String),
}

/// Zero-copy sealed `memfd` frame held in a bounded single-slot latest-frame mailbox on Linux.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct LatestMemfdFrame {
    /// Monotonic frame identifier from the host presentation sideband.
    pub frame_id: u64,
    /// Frame width in physical pixels.
    pub width: u32,
    /// Frame height in physical pixels.
    pub height: u32,
    /// Clamped dirty rectangle covered by this frame.
    pub damage: DamageRect,
    /// Zero-copy read-only `memfd` mapping holding the RGBA8 pixel bytes.
    pub map: Arc<SealedMemfdMap>,
    /// Optional live DevTools snapshot associated with this frame.
    pub devtools: Option<Box<DevToolsSnapshot>>,
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for LatestMemfdFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LatestMemfdFrame")
            .field("frame_id", &self.frame_id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("damage", &self.damage)
            .field("byte_len", &self.map.as_slice().len())
            .field("has_devtools", &self.devtools.is_some())
            .finish()
    }
}

#[cfg(target_os = "linux")]
impl LatestMemfdFrame {
    /// Borrow the underlying zero-copy RGBA8 pixel bytes.
    #[must_use]
    pub fn as_rgba_slice(&self) -> &[u8] {
        self.map.as_slice()
    }
}

/// Bounded single-slot latest-frame mailbox holding at most one [`LatestMemfdFrame`] on Linux.
#[cfg(target_os = "linux")]
pub type LatestMemfdSlot = Arc<Mutex<Option<LatestMemfdFrame>>>;

/// Store `frame` into `slot`, overwriting any unconsumed stale frame.
///
/// Returns `true` when an older unconsumed frame was replaced.
#[cfg(target_os = "linux")]
pub fn store_latest_memfd_frame(slot: &LatestMemfdSlot, frame: LatestMemfdFrame) -> bool {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.replace(frame).is_some()
}

/// Take the latest pending [`LatestMemfdFrame`] from `slot`, leaving the slot empty.
#[cfg(target_os = "linux")]
#[must_use]
pub fn take_latest_memfd_frame(slot: &LatestMemfdSlot) -> Option<LatestMemfdFrame> {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.take()
}

/// Handle to the background sideband client thread bridging frames and input events.
pub struct SidebandBridgeHandle {
    input_tx: Option<mpsc::Sender<ViewerInputEvent>>,
    shutdown_tx: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
    #[cfg(target_os = "linux")]
    latest_memfd: LatestMemfdSlot,
}

impl SidebandBridgeHandle {
    /// Spawn a background single-threaded Tokio bridge connecting to `endpoint`
    /// and forwarding decoded frames to `proxy`.
    pub fn spawn_endpoint(
        endpoint: SidebandEndpoint,
        surface_token: String,
        proxy: EventLoopProxy<ShellUserEvent>,
    ) -> Result<Self, ShellError> {
        let (input_tx, input_rx) = mpsc::channel(INPUT_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shutdown_tx_worker = shutdown_tx.clone();
        #[cfg(target_os = "linux")]
        let latest_memfd: LatestMemfdSlot = Arc::new(Mutex::new(None));
        #[cfg(target_os = "linux")]
        let latest_memfd_worker = Arc::clone(&latest_memfd);

        let thread = std::thread::Builder::new()
            .name("axp-sideband-bridge".to_owned())
            .spawn(move || {
                run_bridge_thread(
                    endpoint,
                    surface_token,
                    input_rx,
                    shutdown_tx_worker,
                    shutdown_rx,
                    proxy,
                    #[cfg(target_os = "linux")]
                    latest_memfd_worker,
                );
            })
            .map_err(|err| ShellError::Present(format!("spawn sideband bridge failed: {err}")))?;

        Ok(Self {
            input_tx: Some(input_tx),
            shutdown_tx,
            thread: Some(thread),
            #[cfg(target_os = "linux")]
            latest_memfd,
        })
    }

    /// Take the latest zero-copy `memfd` frame received on Linux, if any.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn take_latest_memfd_frame(&self) -> Option<LatestMemfdFrame> {
        take_latest_memfd_frame(&self.latest_memfd)
    }

    /// Clone a handle to the bounded single-slot latest-frame mailbox on Linux.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn latest_memfd_slot(&self) -> LatestMemfdSlot {
        Arc::clone(&self.latest_memfd)
    }

    /// Spawn a Linux `AF_UNIX` sideband bridge for `socket_path`.
    #[cfg(target_os = "linux")]
    pub fn spawn(
        socket_path: PathBuf,
        surface_token: String,
        proxy: EventLoopProxy<ShellUserEvent>,
    ) -> Result<Self, ShellError> {
        Self::spawn_endpoint(SidebandEndpoint::Unix(socket_path), surface_token, proxy)
    }

    /// Queue a [`ViewerInputEvent`] without blocking the UI thread.
    ///
    /// Returns `false` if the bounded channel is full or the bridge thread has stopped.
    #[must_use]
    pub fn send_input(&self, event: ViewerInputEvent) -> bool {
        self.input_tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(event).is_ok())
    }
}

impl Drop for SidebandBridgeHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        drop(self.input_tx.take());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

enum ConnectedClient {
    #[cfg(target_os = "linux")]
    Unix(SidebandClient),
    Tcp(TcpSidebandClient),
}

enum ConnectedReader {
    #[cfg(target_os = "linux")]
    Unix(SidebandReader),
    Tcp(TcpSidebandReader),
}

enum ConnectedWriter {
    #[cfg(target_os = "linux")]
    Unix(SidebandWriter),
    Tcp(TcpSidebandWriter),
}

impl ConnectedClient {
    fn into_split(self) -> (ConnectedReader, ConnectedWriter) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(client) => {
                let (reader, writer) = client.into_split();
                (ConnectedReader::Unix(reader), ConnectedWriter::Unix(writer))
            }
            Self::Tcp(client) => {
                let (reader, writer) = client.into_split();
                (ConnectedReader::Tcp(reader), ConnectedWriter::Tcp(writer))
            }
        }
    }
}

impl ConnectedWriter {
    async fn send_input(&mut self, event: &ViewerInputEvent) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(writer) => writer.send_input(event).await.map_err(|e| e.to_string()),
            Self::Tcp(writer) => writer.send_input(event).await.map_err(|e| e.to_string()),
        }
    }
}

enum ReceivedPacket {
    Frame {
        frame_id: u64,
        event: ShellUserEvent,
    },
    Event(HostEvent),
}

impl ConnectedReader {
    async fn recv_packet(
        &mut self,
        #[cfg(target_os = "linux")] latest_memfd: &LatestMemfdSlot,
    ) -> Result<ReceivedPacket, String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(reader) => match reader.recv_packet().await.map_err(|e| e.to_string())? {
                SidebandReceivedPacket::Frame(meta, fd) => {
                    let expected = validate_canvas_budget(meta.width, meta.height)
                        .map_err(|err| format!("invalid frame dimensions: {err}"))?;
                    let expected_len = usize::try_from(expected)
                        .map_err(|_| "frame byte length overflow".to_owned())?;
                    let map = Arc::new(
                        SealedMemfdMap::from_fd(fd, expected_len)
                            .map_err(|err| format!("memfd map failed: {err}"))?,
                    );
                    let _overwrote_stale = store_latest_memfd_frame(
                        latest_memfd,
                        LatestMemfdFrame {
                            frame_id: meta.frame_id,
                            width: meta.width,
                            height: meta.height,
                            damage: meta.damage,
                            map,
                            devtools: meta.devtools.map(Box::new),
                        },
                    );
                    Ok(ReceivedPacket::Frame {
                        frame_id: meta.frame_id,
                        event: ShellUserEvent::Frame {
                            width: meta.width,
                            height: meta.height,
                            damage: meta.damage,
                            rgba: Vec::new(),
                            devtools: None,
                        },
                    })
                }
                SidebandReceivedPacket::Event(event) => Ok(ReceivedPacket::Event(event)),
            },
            Self::Tcp(reader) => match reader.recv_packet().await.map_err(|e| e.to_string())? {
                TcpSidebandPacket::Frame(meta, rgba) => {
                    let _ = validate_canvas_budget(meta.width, meta.height)
                        .map_err(|err| format!("invalid frame dimensions: {err}"))?;
                    Ok(ReceivedPacket::Frame {
                        frame_id: meta.frame_id,
                        event: ShellUserEvent::Frame {
                            width: meta.width,
                            height: meta.height,
                            damage: meta.damage,
                            rgba,
                            devtools: meta.devtools.map(Box::new),
                        },
                    })
                }
                TcpSidebandPacket::Event(event) => Ok(ReceivedPacket::Event(event)),
            },
        }
    }
}

fn run_bridge_thread(
    endpoint: SidebandEndpoint,
    surface_token: String,
    input_rx: mpsc::Receiver<ViewerInputEvent>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    proxy: EventLoopProxy<ShellUserEvent>,
    #[cfg(target_os = "linux")] latest_memfd: LatestMemfdSlot,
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
        endpoint,
        surface_token,
        input_rx,
        shutdown_tx,
        shutdown_rx,
        proxy.clone(),
        #[cfg(target_os = "linux")]
        latest_memfd,
    )) {
        let _ = proxy.send_event(ShellUserEvent::Disconnected(reason));
    }
}

async fn connect_endpoint(
    endpoint: SidebandEndpoint,
    surface_token: &str,
) -> Result<ConnectedClient, String> {
    match endpoint {
        #[cfg(target_os = "linux")]
        SidebandEndpoint::Unix(socket_path) => {
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(&socket_path))
                .await
                .map_err(|_| "sideband connect timed out".to_owned())?
                .map_err(|err| format!("sideband connect failed: {err}"))?;
            let client = tokio::time::timeout(
                CONNECT_TIMEOUT,
                SidebandClient::connect_authenticated(stream, surface_token),
            )
            .await
            .map_err(|_| "sideband auth timed out".to_owned())?
            .map_err(|err| format!("sideband auth failed: {err}"))?;
            Ok(ConnectedClient::Unix(client))
        }
        SidebandEndpoint::Tcp(addr) => {
            let client = tokio::time::timeout(
                CONNECT_TIMEOUT,
                TcpSidebandClient::connect_authenticated(addr, surface_token),
            )
            .await
            .map_err(|_| "tcp sideband connect timed out".to_owned())?
            .map_err(|err| format!("tcp sideband connect failed: {err}"))?;
            Ok(ConnectedClient::Tcp(client))
        }
    }
}

async fn bridge_loop(
    endpoint: SidebandEndpoint,
    surface_token: String,
    mut input_rx: mpsc::Receiver<ViewerInputEvent>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    proxy: EventLoopProxy<ShellUserEvent>,
    #[cfg(target_os = "linux")] latest_memfd: LatestMemfdSlot,
) -> Result<(), String> {
    let client = connect_endpoint(endpoint, &surface_token).await?;
    if *shutdown_rx.borrow() {
        return Ok(());
    }

    let (mut reader, mut writer) = client.into_split();
    let (ack_tx, mut ack_rx) = mpsc::channel::<ViewerInputEvent>(INPUT_CHANNEL_CAPACITY);
    let mut reader_shutdown = shutdown_rx.clone();
    let mut writer_shutdown = shutdown_rx;
    let reader_shutdown_tx = shutdown_tx.clone();
    let writer_shutdown_tx = shutdown_tx;

    let reader_fut = async {
        loop {
            if *reader_shutdown.borrow() {
                return Ok(());
            }
            let packet_res = tokio::select! {
                biased;
                _ = reader_shutdown.changed() => return Ok(()),
                res = reader.recv_packet(
                    #[cfg(target_os = "linux")]
                    &latest_memfd,
                ) => res,
            };
            match packet_res {
                Ok(ReceivedPacket::Frame { frame_id, event }) => {
                    if proxy.send_event(event).is_err() {
                        let _ = reader_shutdown_tx.send(true);
                        return Ok(());
                    }
                    let ack = ViewerInputEvent::AckFrame { frame_id };
                    if ack_tx.send(ack).await.is_err() {
                        return Ok(());
                    }
                }
                Ok(ReceivedPacket::Event(ev)) => {
                    if proxy.send_event(ShellUserEvent::HostEvent(ev)).is_err() {
                        let _ = reader_shutdown_tx.send(true);
                        return Ok(());
                    }
                }
                Err(err) => {
                    if *reader_shutdown.borrow() {
                        return Ok(());
                    }
                    let _ = reader_shutdown_tx.send(true);
                    return Err(format!("sideband recv_packet failed: {err}"));
                }
            }
        }
    };

    let writer_fut = async {
        loop {
            if *writer_shutdown.borrow() {
                return Ok(());
            }
            let (event, label) = tokio::select! {
                biased;
                _ = writer_shutdown.changed() => return Ok(()),
                ack = ack_rx.recv() => match ack {
                    Some(ev) => (ev, "ack"),
                    None => return Ok(()),
                },
                input = input_rx.recv() => match input {
                    Some(ev) => (ev, "send_input"),
                    None => return Ok(()),
                },
            };
            match send_input_bounded(&mut writer, &event, &writer_shutdown, label).await {
                Ok(true) => {}
                Ok(false) => {
                    let _ = writer_shutdown_tx.send(true);
                    return Ok(());
                }
                Err(err) => {
                    let _ = writer_shutdown_tx.send(true);
                    return Err(err);
                }
            }
        }
    };

    let (read_res, write_res) = tokio::join!(reader_fut, writer_fut);
    read_res.and(write_res)
}

async fn send_input_bounded(
    writer: &mut ConnectedWriter,
    event: &ViewerInputEvent,
    shutdown_rx: &watch::Receiver<bool>,
    label: &str,
) -> Result<bool, String> {
    match tokio::time::timeout(SEND_INPUT_TIMEOUT, writer.send_input(event)).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(err)) if !*shutdown_rx.borrow() => Err(format!("sideband {label} failed: {err}")),
        Err(_) if !*shutdown_rx.borrow() => Err(format!("sideband {label} timed out")),
        Ok(Err(_)) | Err(_) => Ok(false),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use axp_browser_present::create_frame_memfd;

    #[test]
    fn latest_memfd_slot_overwrites_unconsumed_stale_frame_without_copy() {
        let slot: LatestMemfdSlot = Arc::new(Mutex::new(None));
        let fd1 = create_frame_memfd(&[1, 2, 3, 4]).expect("memfd 1");
        let map1 = Arc::new(SealedMemfdMap::from_fd(fd1, 4).expect("map 1"));
        let frame1 = LatestMemfdFrame {
            frame_id: 1,
            width: 1,
            height: 1,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            map: map1,
            devtools: None,
        };
        assert!(!store_latest_memfd_frame(&slot, frame1));

        let fd2 = create_frame_memfd(&[9, 8, 7, 6]).expect("memfd 2");
        let map2 = Arc::new(SealedMemfdMap::from_fd(fd2, 4).expect("map 2"));
        let frame2 = LatestMemfdFrame {
            frame_id: 2,
            width: 1,
            height: 1,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            map: map2,
            devtools: None,
        };
        assert!(store_latest_memfd_frame(&slot, frame2));

        let taken = take_latest_memfd_frame(&slot).expect("latest frame present");
        assert_eq!(taken.frame_id, 2);
        assert_eq!(taken.as_rgba_slice(), &[9, 8, 7, 6]);
        assert!(take_latest_memfd_frame(&slot).is_none());
    }
}
