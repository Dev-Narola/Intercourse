//! Local IPC between the background process and its clients (UI, tray, CLI):
//! a named pipe on Windows, a Unix socket elsewhere. Same framing as the
//! network protocol, carrying `IpcRequest` / `IpcReply`.

use std::time::Duration;

use anyhow::{bail, Result};
pub use ic_core::video::FrameAck;
use ic_core::video::VideoWant;
use ic_core::Node;
use ic_proto::framing::{read_frame, read_raw, write_frame};
use ic_proto::ipc::{CameraFeed, IpcReply, IpcRequest, NodeEvent};
use ic_proto::{CameraOpts, ScreenOpts};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, warn};

const NOT_RUNNING: &str = "Intercourse isn't running. Start intercourse.exe (or: intercourse-core run)";

/// Per-user endpoint name, so two Windows users don't share one core.
pub fn default_name() -> String {
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    format!("intercourse-{user}")
}

#[cfg(windows)]
mod imp {
    use super::*;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};

    pub type ClientStream = NamedPipeClient;
    pub type ServerStream = NamedPipeServer;

    const ERROR_PIPE_BUSY: i32 = 231;

    fn path(name: &str) -> String {
        format!(r"\\.\pipe\{name}")
    }

    pub struct Listener {
        path: String,
        next: NamedPipeServer,
    }

    impl Listener {
        /// Fails if another core already owns the pipe (one core per user).
        pub fn bind(name: &str) -> Result<Self> {
            let path = path(name);
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&path)
                .map_err(|e| anyhow::anyhow!("Intercourse is already running for this user ({e})"))?;
            Ok(Self { path, next })
        }

        pub async fn accept(&mut self) -> Result<ServerStream> {
            self.next.connect().await?;
            let fresh = ServerOptions::new().reject_remote_clients(true).create(&self.path)?;
            Ok(std::mem::replace(&mut self.next, fresh))
        }
    }

    pub async fn connect(name: &str) -> Result<ClientStream> {
        let path = path(name);
        for _ in 0..50 {
            match ClientOptions::new().open(&path) {
                Ok(c) => return Ok(c),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(40)).await
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(NOT_RUNNING),
                Err(e) => return Err(e.into()),
            }
        }
        bail!("Intercourse is busy; try again")
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    pub type ClientStream = UnixStream;
    pub type ServerStream = UnixStream;

    fn path(name: &str) -> PathBuf {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        dir.join(format!("{name}.sock"))
    }

    pub struct Listener {
        inner: UnixListener,
    }

    impl Listener {
        pub fn bind(name: &str) -> Result<Self> {
            use std::os::unix::fs::PermissionsExt;
            let p = path(name);
            if p.exists() {
                // A live core answers; a stale socket file from a crash doesn't.
                if std::os::unix::net::UnixStream::connect(&p).is_ok() {
                    bail!("Intercourse is already running for this user");
                }
                let _ = std::fs::remove_file(&p);
            }
            let inner = UnixListener::bind(&p)?;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self { inner })
        }

        pub async fn accept(&mut self) -> Result<ServerStream> {
            Ok(self.inner.accept().await?.0)
        }
    }

    pub async fn connect(name: &str) -> Result<ClientStream> {
        UnixStream::connect(path(name)).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                anyhow::anyhow!(NOT_RUNNING)
            }
            _ => e.into(),
        })
    }
}

pub use imp::Listener;

impl Listener {
    pub async fn serve(mut self, node: Node) {
        loop {
            match self.accept().await {
                Ok(stream) => {
                    let node = node.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle(node, stream).await {
                            debug!("ipc client ended: {e:#}");
                        }
                    });
                }
                Err(e) => {
                    warn!("ipc accept failed: {e:#}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
}

async fn handle<S>(node: Node, stream: S) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);
    loop {
        let req: IpcRequest = match read_frame(&mut rd).await {
            Ok(r) => r,
            Err(_) => return Ok(()), // client closed
        };
        if let IpcRequest::WatchCamera { device, opts } = req {
            return video_feed(node, &device, VideoWant::Camera(opts), rd, wr).await;
        }
        if let IpcRequest::WatchScreen { device, opts } = req {
            return video_feed(node, &device, VideoWant::Screen(opts), rd, wr).await;
        }
        if req == IpcRequest::Watch {
            let mut events = node.subscribe();
            write_frame(&mut wr, &IpcReply::Ok).await?;
            loop {
                tokio::select! {
                    ev = events.recv() => match ev {
                        Ok(ev) => write_frame(&mut wr, &IpcReply::Event(ev)).await?,
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => return Ok(()),
                    },
                    // Watchers don't send anything; a read result means they left.
                    _ = read_raw(&mut rd) => return Ok(()),
                }
            }
        }
        let reply = node.request(req).await;
        write_frame(&mut wr, &reply).await?;
    }
}

/// A camera or screen viewer's connection: frames out, option changes in,
/// until the viewer closes it.
async fn video_feed<R, W>(node: Node, device: &str, want: VideoWant, mut rd: R, mut wr: W) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let mut watch = match node.watch_video(device, want).await {
        Ok(w) => w,
        Err(e) => return write_frame(&mut wr, &IpcReply::Error(format!("{e:#}"))).await,
    };
    write_frame(&mut wr, &IpcReply::Ok).await?;
    // Requests are read on their own task: a read can't be cut off halfway.
    let (req_tx, mut requests) = tokio::sync::mpsc::channel::<IpcRequest>(4);
    let reader = tokio::spawn(async move {
        while let Ok(req) = read_frame::<_, IpcRequest>(&mut rd).await {
            if req_tx.send(req).await.is_err() {
                break;
            }
        }
    });
    let result: Result<()> = async {
        loop {
            tokio::select! {
                f = watch.feed.recv() => match f {
                    Some(f) => write_frame(&mut wr, &IpcReply::Camera(f)).await?,
                    None => return Ok(()),
                },
                req = requests.recv() => match req {
                    Some(req) => {
                        let want = match req {
                            IpcRequest::CameraOptions { opts } => Some(VideoWant::Camera(opts)),
                            IpcRequest::ScreenOptions { opts } => Some(VideoWant::Screen(opts)),
                            _ => None,
                        };
                        if let Some(want) = want.filter(|w| w.kind() == watch.kind) {
                            if let Err(e) = node.set_video_want(&watch.device, want).await {
                                debug!("video options not applied: {e:#}");
                            }
                        }
                    }
                    None => return Ok(()), // the viewer closed
                },
            }
        }
    }
    .await;
    reader.abort();
    node.unwatch_video(&watch.device, watch.kind, watch.viewer).await;
    result
}

/// Client side, used by the command line, the tray and the camera viewer.
pub struct Client {
    stream: imp::ClientStream,
}

/// Frames of a camera opened with [`Client::watch_camera`].
pub struct CameraReader {
    rd: tokio::io::ReadHalf<imp::ClientStream>,
}

impl CameraReader {
    pub async fn next(&mut self) -> Result<CameraFeed> {
        match read_frame(&mut self.rd).await? {
            IpcReply::Camera(f) => Ok(f),
            IpcReply::Error(e) => bail!(e),
            other => bail!("unexpected reply: {other:?}"),
        }
    }
}

/// Changes the options of a camera opened with [`Client::watch_camera`].
pub struct CameraControl {
    wr: tokio::io::WriteHalf<imp::ClientStream>,
}

impl CameraControl {
    pub async fn set_opts(&mut self, opts: CameraOpts) -> Result<()> {
        write_frame(&mut self.wr, &IpcRequest::CameraOptions { opts }).await
    }

    /// For a screen opened with [`Client::watch_screen`].
    pub async fn set_screen_opts(&mut self, opts: ScreenOpts) -> Result<()> {
        write_frame(&mut self.wr, &IpcRequest::ScreenOptions { opts }).await
    }
}

impl Client {
    pub async fn connect(name: &str) -> Result<Self> {
        Ok(Self { stream: imp::connect(name).await? })
    }

    /// Sends a request; an `Error` reply becomes `Err`.
    pub async fn call(&mut self, req: &IpcRequest) -> Result<IpcReply> {
        write_frame(&mut self.stream, req).await?;
        match read_frame(&mut self.stream).await? {
            IpcReply::Error(e) => bail!(e),
            r => Ok(r),
        }
    }

    /// Turns this connection into an event stream.
    pub async fn watch(&mut self) -> Result<()> {
        self.call(&IpcRequest::Watch).await.map(|_| ())
    }

    /// Opens a device's camera on this connection. Closing both halves closes it.
    pub async fn watch_camera(
        mut self,
        device: &str,
        opts: CameraOpts,
    ) -> Result<(CameraReader, CameraControl)> {
        self.call(&IpcRequest::WatchCamera { device: device.to_string(), opts }).await?;
        let (rd, wr) = tokio::io::split(self.stream);
        Ok((CameraReader { rd }, CameraControl { wr }))
    }

    /// Opens a device's screen on this connection, as [`Client::watch_camera`].
    pub async fn watch_screen(
        mut self,
        device: &str,
        opts: ScreenOpts,
    ) -> Result<(CameraReader, CameraControl)> {
        self.call(&IpcRequest::WatchScreen { device: device.to_string(), opts }).await?;
        let (rd, wr) = tokio::io::split(self.stream);
        Ok((CameraReader { rd }, CameraControl { wr }))
    }

    /// (Screen sharer) One encoded frame. True: make a keyframe now. An
    /// error means sharing ended.
    /// Hands one encoded frame of this PC's screen to the core. An error
    /// means sharing ended.
    pub async fn screen_frame(&mut self, pts_us: u64, key: bool, data: Vec<u8>) -> Result<FrameAck> {
        match self.call(&IpcRequest::ScreenFrame { pts_us, key, data }).await? {
            IpcReply::FrameTaken { keyframe, congested } => Ok(FrameAck { keyframe, congested }),
            other => bail!("unexpected reply: {other:?}"),
        }
    }

    pub async fn next_event(&mut self) -> Result<NodeEvent> {
        match read_frame(&mut self.stream).await? {
            IpcReply::Event(e) => Ok(e),
            other => bail!("unexpected reply: {other:?}"),
        }
    }
}
