//! Local IPC between the background process and its clients (UI, tray, CLI):
//! a named pipe on Windows, a Unix socket elsewhere. Same framing as the
//! network protocol, carrying `IpcRequest` / `IpcReply`.

use std::time::Duration;

use anyhow::{bail, Result};
use ic_core::Node;
use ic_proto::framing::{read_frame, read_raw, write_frame};
use ic_proto::ipc::{IpcReply, IpcRequest, NodeEvent};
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
        let reply = dispatch(&node, req).await;
        write_frame(&mut wr, &reply).await?;
    }
}

async fn dispatch(node: &Node, req: IpcRequest) -> IpcReply {
    let result: Result<IpcReply> = async {
        Ok(match req {
            IpcRequest::Status => IpcReply::Status(node.status()),
            IpcRequest::Devices => IpcReply::Devices(node.devices()),
            IpcRequest::Discover => {
                node.discover();
                IpcReply::Ok
            }
            IpcRequest::Pair { target } => IpcReply::PairStarted { pair_id: node.pair(&target).await? },
            IpcRequest::PairDecision { pair_id, accept } => {
                node.pair_decision(pair_id, accept)?;
                IpcReply::Ok
            }
            IpcRequest::Unpair { device } => {
                node.unpair(&device).await?;
                IpcReply::Ok
            }
            IpcRequest::Rename { name } => {
                node.rename(&name)?;
                IpcReply::Ok
            }
            IpcRequest::SetPermissions { device, perms } => {
                node.set_permissions(&device, perms)?;
                IpcReply::Ok
            }
            IpcRequest::Watch => IpcReply::Ok, // handled in `handle`
            IpcRequest::SetClipboardSync { on } => {
                node.set_clipboard_sync(on)?;
                IpcReply::Ok
            }
            IpcRequest::SendFiles { device, paths } => {
                let paths = paths.into_iter().map(std::path::PathBuf::from).collect();
                IpcReply::TransferStarted { transfer_id: node.send_files(&device, paths).await? }
            }
            IpcRequest::FileDecision { transfer_id, accept } => {
                node.file_decision(transfer_id, accept)?;
                IpcReply::Ok
            }
        })
    }
    .await;
    result.unwrap_or_else(|e| IpcReply::Error(format!("{e:#}")))
}

/// Client side, used by the command line (and later the tray).
pub struct Client {
    stream: imp::ClientStream,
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

    pub async fn next_event(&mut self) -> Result<NodeEvent> {
        match read_frame(&mut self.stream).await? {
            IpcReply::Event(e) => Ok(e),
            other => bail!("unexpected reply: {other:?}"),
        }
    }
}
