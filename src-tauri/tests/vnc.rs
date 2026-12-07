//! Phase 9 VNC end to end against a real server: x11vnc on an Xvfb display.
//!
//! Ignored by default (needs `Xvfb`, `x11vnc` and `xsetroot`):
//! `cargo test --test vnc -- --ignored --test-threads=1`. CI runs it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nexterm_lib::session::protocol::{OutputSink, RemoteInput, SessionCommand, SessionStatus};
use nexterm_lib::vnc::frame::{OP_COPY, OP_NAME, OP_PIXELS, OP_RESIZE};
use nexterm_lib::vnc::{VncParams, VncProtocol};
use secrecy::SecretString;

const DISPLAY: &str = ":91";
const PORT_PASSWORD: u16 = 5991;
const PORT_OPEN: u16 = 5992;
const PASSWORD: &str = "nx-vnc-1";

struct Servers(Vec<Child>);

impl Drop for Servers {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn spawn(cmd: &str, args: &[&str]) -> Child {
    Command::new(cmd)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("can't start {cmd}: {e}"))
}

async fn wait_port(port: u16) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("port {port} never opened");
}

async fn start_servers() -> Servers {
    let xvfb = spawn(
        "Xvfb",
        &[DISPLAY, "-screen", "0", "800x600x24", "-nolisten", "tcp"],
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    let common = [
        "-display",
        DISPLAY,
        "-localhost",
        "-forever",
        "-shared",
        "-quiet",
    ];
    let with_pw = spawn(
        "x11vnc",
        &[&common[..], &["-rfbport", "5991", "-passwd", PASSWORD]].concat(),
    );
    let open = spawn(
        "x11vnc",
        &[&common[..], &["-rfbport", "5992", "-nopw"]].concat(),
    );
    wait_port(PORT_PASSWORD).await;
    wait_port(PORT_OPEN).await;
    Servers(vec![with_pw, open, xvfb])
}

/// Parses the frame batches as the webview would: keeps a framebuffer.
#[derive(Default)]
struct Screen {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    name: String,
    batches: usize,
    status: Vec<SessionStatus>,
}

#[derive(Default)]
struct ScreenSink(Mutex<Screen>);

fn u16_at(b: &[u8], i: usize) -> usize {
    usize::from(u16::from_le_bytes([b[i], b[i + 1]]))
}

impl OutputSink for ScreenSink {
    fn data(&self, b: Vec<u8>) -> bool {
        let mut s = self.0.lock().unwrap();
        s.batches += 1;
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                OP_RESIZE => {
                    s.width = u16_at(&b, i + 1);
                    s.height = u16_at(&b, i + 3);
                    s.pixels = vec![0; s.width * s.height * 4];
                    i += 5;
                }
                OP_PIXELS => {
                    let (x, y, w, h) = (
                        u16_at(&b, i + 1),
                        u16_at(&b, i + 3),
                        u16_at(&b, i + 5),
                        u16_at(&b, i + 7),
                    );
                    i += 9;
                    for row in 0..h {
                        let dst = ((y + row) * s.width + x) * 4;
                        let src = i + row * w * 4;
                        let line = b[src..src + w * 4].to_vec();
                        s.pixels[dst..dst + w * 4].copy_from_slice(&line);
                    }
                    i += w * h * 4;
                }
                OP_COPY => i += 13, // not needed for this test
                OP_NAME => {
                    let len = u16_at(&b, i + 1);
                    s.name = String::from_utf8_lossy(&b[i + 3..i + 3 + len]).into_owned();
                    i += 3 + len;
                }
                other => panic!("unknown op {other}"),
            }
        }
        true
    }
    fn status(&self, status: SessionStatus) {
        self.0.lock().unwrap().status.push(status);
    }
}

impl ScreenSink {
    fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let s = self.0.lock().unwrap();
        let i = (y * s.width + x) * 4;
        [
            s.pixels[i],
            s.pixels[i + 1],
            s.pixels[i + 2],
            s.pixels[i + 3],
        ]
    }
    async fn wait_pixel(&self, x: usize, y: usize, rgba: [u8; 4]) {
        for _ in 0..100 {
            if self.pixel(x, y) == rgba {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let s = self.0.lock().unwrap();
        let mut colours = std::collections::BTreeMap::new();
        for p in s.pixels.chunks(4) {
            *colours.entry(p.to_vec()).or_insert(0usize) += 1;
        }
        panic!(
            "pixel ({x},{y}) wanted {rgba:?}; batches {} colours {:?}",
            s.batches,
            colours.iter().take(8).collect::<Vec<_>>()
        );
    }
}

fn params(port: u16, password: Option<&str>) -> VncParams {
    VncParams {
        host: "127.0.0.1".into(),
        port,
        name: "lab".into(),
        password: password.map(|p| SecretString::from(p.to_owned())),
        tunnel: None,
        view_only: false,
    }
}

#[tokio::test]
#[ignore = "needs Xvfb, x11vnc and xsetroot; see the module docs"]
async fn vnc_screen_updates_input_and_auth() {
    let _servers = start_servers().await;
    let set_root = |colour: &str| {
        let ok = Command::new("xsetroot")
            .args(["-display", DISPLAY, "-solid", colour])
            .status()
            .unwrap()
            .success();
        assert!(ok, "xsetroot failed");
    };
    set_root("#ff0000");

    // Password login: full screen arrives, then an incremental update.
    let sink = Arc::new(ScreenSink::default());
    let handle = VncProtocol::open(params(PORT_PASSWORD, Some(PASSWORD)), sink.clone())
        .await
        .expect("connect with the right password");
    {
        let s = sink.0.lock().unwrap();
        assert_eq!((s.width, s.height), (800, 600));
        assert!(
            s.name.contains(":91") || !s.name.is_empty(),
            "name {:?}",
            s.name
        );
    }
    sink.wait_pixel(50, 50, [255, 0, 0, 255]).await;
    set_root("#0000ff");
    sink.wait_pixel(10, 590, [0, 0, 255, 255]).await;

    // Input is accepted (pointer + key) and the session stays up.
    let input = vec![
        RemoteInput::Pointer {
            x: 100,
            y: 100,
            buttons: 0,
        },
        RemoteInput::Pointer {
            x: 5000,
            y: 5000,
            buttons: 0,
        }, // clamped
        RemoteInput::Key {
            keysym: 0xffe1,
            down: true,
        },
        RemoteInput::Key {
            keysym: 0xffe1,
            down: false,
        },
    ];
    handle
        .commands
        .send(SessionCommand::Input(input))
        .await
        .unwrap();
    set_root("#00ff00");
    sink.wait_pixel(799, 0, [0, 255, 0, 255]).await;

    handle.commands.send(SessionCommand::Close).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), handle.task).await;
    assert_eq!(
        sink.0.lock().unwrap().status,
        vec![SessionStatus::Closed {
            reason: "Disconnected.".into()
        }]
    );

    // Wrong password, missing password.
    let err = VncProtocol::open(
        params(PORT_PASSWORD, Some("wrong-pw")),
        Arc::new(ScreenSink::default()),
    )
    .await
    .err()
    .expect("wrong password must fail");
    assert_eq!(err.code(), "AUTH_FAILED");
    let err = VncProtocol::open(params(PORT_PASSWORD, None), Arc::new(ScreenSink::default()))
        .await
        .err()
        .expect("missing password must fail");
    assert_eq!(err.code(), "CREDENTIALS_REQUIRED");

    // A server without a password ("None" security), view-only.
    let sink = Arc::new(ScreenSink::default());
    let mut p = params(PORT_OPEN, None);
    p.view_only = true;
    let handle = VncProtocol::open(p, sink.clone())
        .await
        .expect("open server");
    sink.wait_pixel(1, 1, [0, 255, 0, 255]).await;
    handle.commands.send(SessionCommand::Close).await.unwrap();
}

#[tokio::test]
async fn refused_connection_is_a_clear_error() {
    let err = VncProtocol::open(params(1, None), Arc::new(ScreenSink::default()))
        .await
        .err()
        .expect("nothing listens on port 1");
    assert_eq!(err.code(), "CONNECTION");
    assert!(err.user_message().contains("Is the VNC server running?"));
}
