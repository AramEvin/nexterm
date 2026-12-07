//! VNC remote desktop (RFB, RFC 6143), shown on a canvas in the tab.
//!
//! See ADR 0003. Rust connects (directly or through an SSH tunnel),
//! authenticates, decodes screen updates into [`frame`] batches for the
//! webview and turns UI input into RFB messages. Nothing from the server is
//! trusted: sizes, rectangles and compressed data are bounded in [`rfb`] and
//! [`zrle`].

pub mod frame;
pub mod rfb;
pub mod zrle;

use std::sync::Arc;
use std::time::Duration;

use secrecy::SecretString;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::error::{AppError, AppResult};
use crate::session::monitor::ResourceEvent;
use crate::session::protocol::{
    OutputSink, ProtocolKind, SessionCommand, SessionHandle, SessionStatus,
};
use crate::ssh::{self, SshConnectParams};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// At most ~30 screen updates per second.
const MIN_UPDATE_INTERVAL: Duration = Duration::from_millis(33);

/// Everything needed to open a VNC session (resolved in Rust).
pub struct VncParams {
    pub host: String,
    pub port: u16,
    /// Saved session name, for messages.
    pub name: String,
    pub password: Option<SecretString>,
    /// Reach the VNC server through this SSH server (direct-tcpip).
    pub tunnel: Option<SshConnectParams>,
    /// Ignore keyboard and mouse input.
    pub view_only: bool,
}

/// Any byte stream RFB can run over (TCP or an SSH channel).
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub struct VncProtocol;

impl VncProtocol {
    pub async fn open(params: VncParams, sink: Arc<dyn OutputSink>) -> AppResult<SessionHandle> {
        let VncParams {
            host,
            port,
            name,
            password,
            tunnel,
            view_only,
        } = params;
        tracing::info!(%host, port, via_ssh = tunnel.is_some(), view_only, "VNC connecting");

        // Keep the SSH connection alive for as long as the session runs.
        let (mut stream, ssh_keepalive): (Box<dyn Stream>, Option<ssh::SshClient>) = match tunnel {
            Some(tunnel) => {
                let client = ssh::connect(tunnel).await?;
                let opened = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    client.handle.channel_open_direct_tcpip(
                        host.as_str(),
                        u32::from(port),
                        "127.0.0.1",
                        0,
                    ),
                )
                .await;
                let channel = match opened {
                    Ok(Ok(ch)) => ch,
                    Ok(Err(e)) => {
                        tracing::warn!(error = %e, ssh = %client.host, %host, port, "SSH server refused the VNC tunnel");
                        return Err(AppError::Connection(format!(
                            "The SSH server {} couldn't reach {host}:{port}. Check the VNC host \
                             and port as seen from that server, and that it allows TCP forwarding.",
                            client.host
                        )));
                    }
                    Err(_) => {
                        return Err(AppError::Connection(format!(
                            "Timed out opening a tunnel to {host}:{port} through {}.",
                            client.host
                        )));
                    }
                };
                (Box::new(channel.into_stream()), Some(client))
            }
            None => {
                let tcp = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    TcpStream::connect((host.as_str(), port)),
                )
                .await
                .map_err(|_| {
                    AppError::Connection(format!("Timed out connecting to {host}:{port}."))
                })?
                .map_err(|e| {
                    tracing::debug!(error = %e, "VNC connect failed");
                    AppError::Connection(format!(
                        "Could not connect to {host}:{port}. Is the VNC server running?"
                    ))
                })?;
                let _ = tcp.set_nodelay(true);
                (Box::new(tcp), None)
            }
        };

        let info = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            rfb::handshake(&mut stream, password.as_ref(), &name),
        )
        .await
        .map_err(|_| {
            AppError::Connection(format!("{host}:{port} didn't complete the VNC handshake."))
        })??;
        drop(password);
        tracing::info!(%host, port, width = info.width, height = info.height, "VNC connected");

        let mut first = frame::Batch::new();
        first.resize(info.width, info.height);
        first.name(&info.name);
        sink.data(first.into_bytes());

        let (commands, rx) = mpsc::channel(256);
        let task = tokio::spawn(async move {
            let reason = run(stream, info, rx, Arc::clone(&sink), view_only).await;
            drop(ssh_keepalive);
            tracing::info!(%host, port, %reason, "VNC session closed");
            sink.status(SessionStatus::Closed { reason });
        });
        Ok(SessionHandle {
            kind: ProtocolKind::Vnc,
            commands,
            task,
        })
    }
}

/// From the reader task to the session loop.
enum Event {
    /// An update was delivered; `full` asks for a non-incremental request.
    Updated {
        full: bool,
        width: u16,
        height: u16,
    },
    Ended(String),
}

async fn run(
    stream: Box<dyn Stream>,
    info: rfb::ServerInfo,
    mut commands: mpsc::Receiver<SessionCommand>,
    sink: Arc<dyn OutputSink>,
    view_only: bool,
) -> String {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (events_tx, mut events) = mpsc::channel::<Event>(4);
    let mut decoder = rfb::Decoder::new(&info);
    let reader_sink = Arc::clone(&sink);
    let reader_task = tokio::spawn(async move {
        loop {
            match decoder.next(&mut reader).await {
                Ok(rfb::Message::Update { batch, resized }) => {
                    if !batch.is_empty() && !reader_sink.data(batch) {
                        let _ = events_tx.send(Event::Ended("Closed.".into())).await;
                        return;
                    }
                    let ev = Event::Updated {
                        full: resized,
                        width: decoder.width,
                        height: decoder.height,
                    };
                    if events_tx.send(ev).await.is_err() {
                        return;
                    }
                }
                Ok(rfb::Message::Ignored) => {}
                Err(reason) => {
                    let _ = events_tx.send(Event::Ended(reason)).await;
                    return;
                }
            }
        }
    });

    let (mut width, mut height) = (info.width, info.height);
    let mut last_request = Instant::now();
    // Set when the previous update arrived: (send at, full screen?).
    let mut pending: Option<(Instant, bool)> = None;
    let reason = loop {
        let wait = pending.map(|(at, _)| at);
        tokio::select! {
            ev = events.recv() => match ev {
                Some(Event::Updated { full, width: w, height: h }) => {
                    width = w;
                    height = h;
                    let at = (last_request + MIN_UPDATE_INTERVAL).max(Instant::now());
                    pending = Some((at, full));
                }
                Some(Event::Ended(reason)) => break reason,
                None => break "The VNC server closed the connection.".into(),
            },
            () = async { if let Some(at) = wait { tokio::time::sleep_until(at).await } }, if wait.is_some() => {
                let full = pending.is_some_and(|(_, f)| f);
                pending = None;
                last_request = Instant::now();
                if writer.write_all(&rfb::update_request(!full, width, height)).await.is_err() {
                    break "The VNC server closed the connection.".into();
                }
            },
            cmd = commands.recv() => match cmd {
                Some(SessionCommand::Input(inputs)) => {
                    if view_only {
                        continue;
                    }
                    let mut bytes = Vec::with_capacity(inputs.len() * 8);
                    for i in &inputs {
                        bytes.extend(rfb::encode_input(i, width, height));
                    }
                    if writer.write_all(&bytes).await.is_err() {
                        break "The VNC server closed the connection.".into();
                    }
                }
                Some(SessionCommand::Monitor(Some(m))) => {
                    m.event(ResourceEvent::Unsupported { reason: "The resource bar is for SSH servers.".into() });
                }
                Some(SessionCommand::Write(_) | SessionCommand::Resize(_) | SessionCommand::Monitor(None)) => {}
                Some(SessionCommand::Close) | None => {
                    let _ = writer.shutdown().await;
                    break "Disconnected.".into();
                }
            },
        }
    };
    reader_task.abort();
    reason
}
