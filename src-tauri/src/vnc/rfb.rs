//! The RFB protocol (RFC 6143): handshake, VNC authentication, server
//! messages and client input messages.
//!
//! Generic over any async byte stream, so it runs over TCP or inside an SSH
//! channel, and is tested against an in-memory fake server.

use des::Des;
use des::cipher::{BlockCipherEncrypt, KeyInit};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::frame::Batch;
use super::zrle::{self, Inflater};
use crate::error::{AppError, AppResult};
use crate::session::protocol::RemoteInput;

/// Largest remote screen accepted (each side).
pub const MAX_DIMENSION: u16 = 8192;
/// Longest desktop name / failure reason read from the server.
const MAX_TEXT: u32 = 1024;
/// Largest compressed ZRLE rectangle accepted.
const MAX_ZRLE_COMPRESSED: u32 = 64 * 1024 * 1024;
/// Largest clipboard text skipped over (it is not used yet).
const MAX_CUT_TEXT: u32 = 16 * 1024 * 1024;

const SEC_NONE: u8 = 1;
const SEC_VNC_AUTH: u8 = 2;

const ENC_RAW: i32 = 0;
const ENC_COPY_RECT: i32 = 1;
const ENC_ZRLE: i32 = 16;
const ENC_DESKTOP_SIZE: i32 = -223;

/// What the server told us after the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub width: u16,
    pub height: u16,
    pub name: String,
}

fn closed() -> AppError {
    AppError::Connection("The VNC server closed the connection during the handshake.".into())
}

fn io<T>(r: std::io::Result<T>) -> AppResult<T> {
    r.map_err(|_| closed())
}

/// Read a length-prefixed text (reason or name), bounded and made printable.
async fn read_text<R: AsyncRead + Unpin>(r: &mut R) -> AppResult<String> {
    let len = io(r.read_u32().await)?;
    let keep = len.min(MAX_TEXT);
    let mut buf = vec![0u8; keep as usize];
    io(r.read_exact(&mut buf).await)?;
    skip(r, u64::from(len - keep)).await?;
    Ok(printable(&String::from_utf8_lossy(&buf)))
}

fn printable(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

async fn skip<R: AsyncRead + Unpin>(r: &mut R, n: u64) -> AppResult<()> {
    let copied = io(tokio::io::copy(&mut r.take(n), &mut tokio::io::sink()).await)?;
    if copied == n { Ok(()) } else { Err(closed()) }
}

fn security_name(t: u8) -> String {
    match t {
        1 => "None".into(),
        2 => "VNC password".into(),
        5 => "RA2".into(),
        6 => "RA2ne".into(),
        16 => "Tight".into(),
        18 => "TLS".into(),
        19 => "VeNCrypt".into(),
        30 => "Apple Remote Desktop".into(),
        other => format!("type {other}"),
    }
}

/// The VNC authentication response: DES-encrypt the challenge with the
/// password (first 8 bytes, zero-padded, each byte's bits reversed).
pub fn vnc_auth_response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, p) in key.iter_mut().zip(password.iter()) {
        *k = p.reverse_bits();
    }
    let des = Des::new(&key.into());
    let mut out = *challenge;
    for chunk in out.chunks_exact_mut(8) {
        let mut block = des::cipher::Block::<Des>::try_from(&*chunk).unwrap_or_default();
        des.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    key.fill(0);
    out
}

/// Version exchange, security, ClientInit, ServerInit; then set NexTerm's
/// pixel format and encodings and ask for the first full screen.
pub async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    password: Option<&SecretString>,
    session_name: &str,
) -> AppResult<ServerInfo> {
    let mut version = [0u8; 12];
    io(s.read_exact(&mut version).await)?;
    if &version[..4] != b"RFB " || version[11] != b'\n' {
        return Err(AppError::Connection(
            "This server doesn't speak VNC (RFB). Check the port (usually 5900 + display number)."
                .into(),
        ));
    }
    let parse = |b: &[u8]| {
        std::str::from_utf8(b)
            .ok()
            .and_then(|t| t.parse::<u32>().ok())
    };
    let (Some(major), Some(minor)) = (parse(&version[4..7]), parse(&version[8..11])) else {
        return Err(AppError::Connection(
            "The VNC server sent an invalid version.".into(),
        ));
    };
    if major != 3 {
        return Err(AppError::Connection(format!(
            "Unsupported VNC protocol version {major}.{minor}."
        )));
    }
    // 3.8 and newer (Apple's 3.889 included) → 3.8; 3.7 → 3.7; else 3.3.
    let minor = if minor >= 8 {
        8
    } else if minor == 7 {
        7
    } else {
        3
    };
    io(s.write_all(format!("RFB 003.00{minor}\n").as_bytes()).await)?;

    let chosen = if minor == 3 {
        let t = io(s.read_u32().await)?;
        match t {
            0 => {
                let reason = read_text(s).await?;
                return Err(AppError::Connection(format!(
                    "The VNC server refused the connection: {reason}"
                )));
            }
            1 => SEC_NONE,
            2 => SEC_VNC_AUTH,
            other => {
                return Err(AppError::Connection(format!(
                    "The VNC server asks for an unsupported login ({}).",
                    security_name(u8::try_from(other).unwrap_or(0))
                )));
            }
        }
    } else {
        let n = io(s.read_u8().await)?;
        if n == 0 {
            let reason = read_text(s).await?;
            return Err(AppError::Connection(format!(
                "The VNC server refused the connection: {reason}"
            )));
        }
        let mut types = vec![0u8; usize::from(n)];
        io(s.read_exact(&mut types).await)?;
        let chosen = if types.contains(&SEC_NONE)
            && (password.is_none() || !types.contains(&SEC_VNC_AUTH))
        {
            SEC_NONE
        } else if types.contains(&SEC_VNC_AUTH) {
            SEC_VNC_AUTH
        } else {
            let names: Vec<String> = types.iter().map(|t| security_name(*t)).collect();
            return Err(AppError::Connection(format!(
                "The VNC server only offers logins NexTerm doesn't support yet: {}. \
                 Allow \"VNC password\" or \"None\" on the server (use an SSH tunnel for encryption).",
                names.join(", ")
            )));
        };
        io(s.write_all(&[chosen]).await)?;
        chosen
    };

    if chosen == SEC_VNC_AUTH {
        let Some(password) = password else {
            return Err(AppError::CredentialsRequired(format!(
                "Enter the VNC password for {session_name}."
            )));
        };
        let mut challenge = [0u8; 16];
        io(s.read_exact(&mut challenge).await)?;
        let response = vnc_auth_response(password.expose_secret().as_bytes(), &challenge);
        io(s.write_all(&response).await)?;
    }
    // SecurityResult: always in 3.8; for VNC auth only in 3.3 / 3.7.
    if minor == 8 || chosen == SEC_VNC_AUTH {
        let result = io(s.read_u32().await)?;
        if result != 0 {
            let reason = if minor == 8 {
                read_text(s).await.unwrap_or_default()
            } else {
                String::new()
            };
            tracing::warn!(%reason, "VNC authentication failed");
            return Err(if chosen == SEC_VNC_AUTH {
                AppError::AuthFailed
            } else {
                AppError::Connection(format!("The VNC server refused the connection. {reason}"))
            });
        }
    }

    io(s.write_all(&[1]).await)?; // ClientInit: shared session
    let width = io(s.read_u16().await)?;
    let height = io(s.read_u16().await)?;
    let mut server_format = [0u8; 16];
    io(s.read_exact(&mut server_format).await)?;
    let name = read_text(s).await?;
    check_size(width, height)?;

    io(s.write_all(&set_pixel_format()).await)?;
    io(s.write_all(&set_encodings()).await)?;
    io(s.write_all(&update_request(false, width, height)).await)?;
    Ok(ServerInfo {
        width,
        height,
        name,
    })
}

fn check_size(w: u16, h: u16) -> AppResult<()> {
    if w == 0 || h == 0 || w > MAX_DIMENSION || h > MAX_DIMENSION {
        return Err(AppError::Connection(format!(
            "The VNC server reports an unusable screen size ({w}×{h})."
        )));
    }
    Ok(())
}

/// 32 bits per pixel, depth 24, little-endian true colour with red in the
/// lowest byte: pixels arrive as R, G, B, x — RGBA after setting x = 255.
fn set_pixel_format() -> [u8; 20] {
    [
        0, 0, 0, 0, // SetPixelFormat + padding
        32, 24, 0, 1, // bpp, depth, big-endian = no, true colour
        0, 255, 0, 255, 0, 255, // max R, G, B
        0, 8, 16, // shifts R, G, B
        0, 0, 0,
    ]
}

fn set_encodings() -> Vec<u8> {
    let list = [ENC_ZRLE, ENC_COPY_RECT, ENC_RAW, ENC_DESKTOP_SIZE];
    let mut m = vec![2, 0];
    m.extend_from_slice(&u16::try_from(list.len()).unwrap_or(0).to_be_bytes());
    for e in list {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

/// FramebufferUpdateRequest for the whole screen.
pub fn update_request(incremental: bool, w: u16, h: u16) -> [u8; 10] {
    let [w0, w1] = w.to_be_bytes();
    let [h0, h1] = h.to_be_bytes();
    [3, u8::from(incremental), 0, 0, 0, 0, w0, w1, h0, h1]
}

/// Encode user input; pointer positions are clamped to the screen.
pub fn encode_input(input: &RemoteInput, w: u16, h: u16) -> Vec<u8> {
    match *input {
        RemoteInput::Key { keysym, down } => {
            let mut m = vec![4, u8::from(down), 0, 0];
            m.extend_from_slice(&keysym.to_be_bytes());
            m
        }
        RemoteInput::Pointer { x, y, buttons } => {
            let x = x.min(w.saturating_sub(1));
            let y = y.min(h.saturating_sub(1));
            let mut m = vec![5, buttons];
            m.extend_from_slice(&x.to_be_bytes());
            m.extend_from_slice(&y.to_be_bytes());
            m
        }
    }
}

/// What one server message meant for the session loop.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// A screen update, already encoded for the UI. `resized` asks for a
    /// full (non-incremental) next request.
    Update { batch: Vec<u8>, resized: bool },
    /// Bell, colour map, clipboard: nothing to show.
    Ignored,
}

/// Reads server messages and decodes screen updates.
pub struct Decoder {
    pub width: u16,
    pub height: u16,
    inflater: Inflater,
}

impl Decoder {
    pub fn new(info: &ServerInfo) -> Self {
        Self {
            width: info.width,
            height: info.height,
            inflater: Inflater::default(),
        }
    }

    /// Read and decode one message. Errors carry a user-facing reason.
    pub async fn next<R: AsyncRead + Unpin>(&mut self, r: &mut R) -> Result<Message, String> {
        let gone = |_: std::io::Error| "The VNC server closed the connection.".to_owned();
        let kind = r.read_u8().await.map_err(gone)?;
        match kind {
            0 => self.update(r).await,
            1 => {
                // SetColourMapEntries: padding, first colour, count, 6 bytes each.
                let mut head = [0u8; 5];
                r.read_exact(&mut head).await.map_err(gone)?;
                let n = u64::from(u16::from_be_bytes([head[3], head[4]]));
                skip(r, n * 6)
                    .await
                    .map_err(|_| "The VNC server closed the connection.".to_owned())?;
                Ok(Message::Ignored)
            }
            2 => Ok(Message::Ignored), // Bell
            3 => {
                let mut pad = [0u8; 3];
                r.read_exact(&mut pad).await.map_err(gone)?;
                let len = r.read_u32().await.map_err(gone)?;
                if len > MAX_CUT_TEXT {
                    return Err("The VNC server sent an oversized clipboard message.".into());
                }
                skip(r, u64::from(len))
                    .await
                    .map_err(|_| "The VNC server closed the connection.".to_owned())?;
                Ok(Message::Ignored)
            }
            other => Err(format!("The VNC server sent an unknown message ({other}).")),
        }
    }

    async fn update<R: AsyncRead + Unpin>(&mut self, r: &mut R) -> Result<Message, String> {
        let gone = |_: std::io::Error| "The VNC server closed the connection.".to_owned();
        let _pad = r.read_u8().await.map_err(gone)?;
        let count = r.read_u16().await.map_err(gone)?;
        let mut batch = Batch::new();
        let mut resized = false;
        for _ in 0..count {
            let mut head = [0u8; 12];
            r.read_exact(&mut head).await.map_err(gone)?;
            let x = u16::from_be_bytes([head[0], head[1]]);
            let y = u16::from_be_bytes([head[2], head[3]]);
            let w = u16::from_be_bytes([head[4], head[5]]);
            let h = u16::from_be_bytes([head[6], head[7]]);
            let encoding = i32::from_be_bytes([head[8], head[9], head[10], head[11]]);
            if encoding == ENC_DESKTOP_SIZE {
                check_size(w, h).map_err(|e| e.to_string())?;
                self.width = w;
                self.height = h;
                batch.resize(w, h);
                resized = true;
                continue;
            }
            let inside = u32::from(x) + u32::from(w) <= u32::from(self.width)
                && u32::from(y) + u32::from(h) <= u32::from(self.height);
            if !inside {
                return Err("The VNC server sent a rectangle outside the screen.".into());
            }
            if w == 0 || h == 0 {
                continue;
            }
            match encoding {
                ENC_RAW => {
                    let mut px = vec![0u8; usize::from(w) * usize::from(h) * 4];
                    r.read_exact(&mut px).await.map_err(gone)?;
                    for a in px.iter_mut().skip(3).step_by(4) {
                        *a = 255;
                    }
                    batch.pixels(x, y, w, h, &px);
                }
                ENC_COPY_RECT => {
                    let sx = r.read_u16().await.map_err(gone)?;
                    let sy = r.read_u16().await.map_err(gone)?;
                    let src_inside = u32::from(sx) + u32::from(w) <= u32::from(self.width)
                        && u32::from(sy) + u32::from(h) <= u32::from(self.height);
                    if !src_inside {
                        return Err("The VNC server sent a copy from outside the screen.".into());
                    }
                    batch.copy(sx, sy, x, y, w, h);
                }
                ENC_ZRLE => {
                    let len = r.read_u32().await.map_err(gone)?;
                    if len > MAX_ZRLE_COMPRESSED {
                        return Err("The VNC server sent an oversized update.".into());
                    }
                    let mut data = vec![0u8; len as usize];
                    r.read_exact(&mut data).await.map_err(gone)?;
                    let tiles = self
                        .inflater
                        .inflate(&data, zrle::max_inflated(w, h))
                        .map_err(|e| format!("The VNC server sent a corrupt update ({}).", e.0))?;
                    zrle::decode(&tiles, x, y, w, h, &mut batch)
                        .map_err(|e| format!("The VNC server sent a corrupt update ({}).", e.0))?;
                }
                other => {
                    return Err(format!(
                        "The VNC server used an encoding NexTerm didn't ask for ({other})."
                    ));
                }
            }
        }
        Ok(Message::Update {
            batch: batch.into_bytes(),
            resized,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[test]
    fn vnc_auth_matches_known_vector() {
        // Password "password", challenge 00..0f. Expected value from
        // `openssl enc -des-ecb -K 0e86ceceeef64e26` (the bit-reversed key).
        let challenge: [u8; 16] = core::array::from_fn(|i| u8::try_from(i).unwrap_or(0));
        let a = vnc_auth_response(b"password", &challenge);
        assert_eq!(
            a,
            [
                0xb8, 0x66, 0x92, 0x41, 0x25, 0xc8, 0xee, 0xbb, 0x9d, 0xeb, 0xc1, 0xdb, 0x61, 0xc5,
                0x38, 0xe2
            ]
        );
        // Same 8-byte prefix with anything after it: only 8 bytes count.
        assert_eq!(a, vnc_auth_response(b"password-is-longer", &challenge));
        assert_ne!(a, vnc_auth_response(b"passwore", &challenge));
        assert_ne!(a, challenge);
    }

    #[test]
    fn input_messages() {
        assert_eq!(
            encode_input(
                &RemoteInput::Key {
                    keysym: 0xff0d,
                    down: true
                },
                10,
                10
            ),
            vec![4, 1, 0, 0, 0, 0, 0xff, 0x0d]
        );
        // Clamped to the screen.
        assert_eq!(
            encode_input(
                &RemoteInput::Pointer {
                    x: 900,
                    y: 3,
                    buttons: 1
                },
                800,
                600
            ),
            vec![5, 1, 0x03, 0x1f, 0, 3]
        );
    }

    /// A scripted fake server on the other end of an in-memory pipe.
    async fn serve(
        script: Vec<u8>,
        expect_from_client: usize,
    ) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Vec<u8>>) {
        let (client, mut server) = duplex(1 << 20);
        let task = tokio::spawn(async move {
            server.write_all(&script).await.unwrap();
            let mut got = vec![0u8; expect_from_client];
            let _ = server.read_exact(&mut got).await;
            got
        });
        (client, task)
    }

    fn server_init(w: u16, h: u16, name: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[0u8; 16]);
        v.extend_from_slice(&u32::try_from(name.len()).unwrap().to_be_bytes());
        v.extend_from_slice(name.as_bytes());
        v
    }

    #[tokio::test]
    async fn handshake_38_with_no_auth() {
        let mut script = b"RFB 003.008\n".to_vec();
        script.extend_from_slice(&[1, SEC_NONE]); // one type: None
        script.extend_from_slice(&0u32.to_be_bytes()); // SecurityResult OK
        script.extend(server_init(1024, 768, "lab-pc:0\u{7}"));
        // Client sends: version 12 + choice 1 + ClientInit 1 + pixfmt 20 + encodings 20 + request 10.
        let (mut c, server) = serve(script, 12 + 1 + 1 + 20 + 20 + 10).await;
        let info = handshake(&mut c, None, "lab").await.unwrap();
        assert_eq!(
            info,
            ServerInfo {
                width: 1024,
                height: 768,
                name: "lab-pc:0".into()
            }
        );
        let sent = server.await.unwrap();
        assert_eq!(&sent[..12], b"RFB 003.008\n");
        assert_eq!(sent[12], SEC_NONE);
        assert_eq!(sent[13], 1); // shared
        assert_eq!(&sent[14..18], &[0, 0, 0, 0]);
        assert_eq!(sent[34], 2); // SetEncodings
        assert_eq!(&sent[sent.len() - 10..], &update_request(false, 1024, 768));
    }

    #[tokio::test]
    async fn handshake_needs_password_and_reports_failure() {
        let mut script = b"RFB 003.008\n".to_vec();
        script.extend_from_slice(&[1, SEC_VNC_AUTH]);
        let (mut c, _s) = serve(script.clone(), 13).await;
        let err = handshake(&mut c, None, "lab").await.unwrap_err();
        assert_eq!(err.code(), "CREDENTIALS_REQUIRED");

        script.extend_from_slice(&[7u8; 16]); // challenge
        script.extend_from_slice(&1u32.to_be_bytes()); // failed
        script.extend_from_slice(&6u32.to_be_bytes());
        script.extend_from_slice(b"denied");
        let (mut c, _s) = serve(script, 12 + 1 + 16).await;
        let pw = SecretString::from("secret".to_owned());
        let err = handshake(&mut c, Some(&pw), "lab").await.unwrap_err();
        assert_eq!(err.code(), "AUTH_FAILED");
    }

    #[tokio::test]
    async fn unsupported_security_types_are_named() {
        let mut script = b"RFB 003.008\n".to_vec();
        script.extend_from_slice(&[2, 19, 30]);
        let (mut c, _s) = serve(script, 12).await;
        let msg = handshake(&mut c, None, "lab")
            .await
            .unwrap_err()
            .user_message();
        assert!(
            msg.contains("VeNCrypt") && msg.contains("Apple Remote Desktop"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn not_vnc_and_huge_screens_are_refused() {
        let (mut c, _s) = serve(b"SSH-2.0-OpenSSH_9.6\r\n".to_vec(), 0).await;
        assert!(
            handshake(&mut c, None, "x")
                .await
                .unwrap_err()
                .user_message()
                .contains("doesn't speak VNC")
        );

        let mut script = b"RFB 003.003\n".to_vec();
        script.extend_from_slice(&1u32.to_be_bytes());
        script.extend(server_init(60000, 10, ""));
        let (mut c, _s) = serve(script, 13).await;
        assert!(
            handshake(&mut c, None, "x")
                .await
                .unwrap_err()
                .user_message()
                .contains("screen size")
        );
    }

    #[tokio::test]
    async fn decodes_raw_copy_resize_and_rejects_outside_rects() {
        let info = ServerInfo {
            width: 4,
            height: 4,
            name: String::new(),
        };
        let mut msg = vec![0, 0, 0, 3];
        // Raw 1x1 at (1,1)
        msg.extend_from_slice(&[0, 1, 0, 1, 0, 1, 0, 1, 0, 0, 0, 0, 10, 20, 30, 0]);
        // CopyRect 2x2 from (0,0) to (2,2)
        msg.extend_from_slice(&[0, 2, 0, 2, 0, 2, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0]);
        // DesktopSize 8x6
        msg.extend_from_slice(&[0, 0, 0, 0, 0, 8, 0, 6]);
        msg.extend_from_slice(&ENC_DESKTOP_SIZE.to_be_bytes());
        let mut d = Decoder::new(&info);
        let Message::Update { batch, resized } = d.next(&mut msg.as_slice()).await.unwrap() else {
            panic!("expected an update");
        };
        assert!(resized);
        assert_eq!((d.width, d.height), (8, 6));
        let mut expected = Batch::new();
        expected.pixels(1, 1, 1, 1, &[10, 20, 30, 255]);
        expected.copy(0, 0, 2, 2, 2, 2);
        expected.resize(8, 6);
        assert_eq!(batch, expected.into_bytes());

        let mut d = Decoder::new(&info);
        let bad = [0u8, 0, 0, 1, 0, 3, 0, 3, 0, 2, 0, 2, 0, 0, 0, 0];
        assert!(
            d.next(&mut bad.as_slice())
                .await
                .unwrap_err()
                .contains("outside")
        );
        let mut d = Decoder::new(&info);
        let unknown_enc = [0u8, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 7];
        assert!(d.next(&mut unknown_enc.as_slice()).await.is_err());
        let mut d = Decoder::new(&info);
        assert!(d.next(&mut [99u8].as_slice()).await.is_err());
    }

    #[tokio::test]
    async fn bell_and_clipboard_are_skipped() {
        let info = ServerInfo {
            width: 4,
            height: 4,
            name: String::new(),
        };
        let mut d = Decoder::new(&info);
        let mut msgs = vec![2u8, 3, 0, 0, 0, 0, 0, 0, 3];
        msgs.extend_from_slice(b"abc");
        let mut r = msgs.as_slice();
        assert_eq!(d.next(&mut r).await.unwrap(), Message::Ignored);
        assert_eq!(d.next(&mut r).await.unwrap(), Message::Ignored);
        assert!(r.is_empty());
    }
}
