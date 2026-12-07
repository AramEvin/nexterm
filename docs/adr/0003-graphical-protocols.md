# ADR 0003: Graphical protocols — VNC in the app, RDP through Windows Remote Desktop

- Status: Accepted (Phase 9)
- Date: 2026-12-07

## Context

Roadmap Phase 9 adds VNC and RDP. ADR 0002 reserved a separate data plane for
graphical protocols (frame buffers, not byte streams). NexTerm's rules: secrets
stay in Rust, every input from the network is untrusted, deny-by-default IPC,
no shell/opener plugins, small reviewable dependencies.

RDP is a very large protocol (TLS/CredSSP/NLA, many codecs, virtual channels for
clipboard, drives, audio, printers, smart cards, gateways). VNC (RFB, RFC 6143)
is small: a handshake, a few security types, rectangles of pixels, and key and
pointer events.

## Options considered

**RDP**

| Option                                                                      | For                                                                                                                                                             | Against                                                                                                                                                            |
| --------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| A. Launch Windows' `mstsc.exe` with a generated `.rdp` file                 | Full RDP: NLA, multi-monitor, audio, drive/printer/smart-card redirection, RD Gateway. Microsoft maintains it and patches it with Windows Update. Days of work. | Own window, not a tab. Windows only. Password typed in mstsc's dialog (or stored by Windows), not taken from the NexTerm vault.                                    |
| B. Embed an RDP stack (IronRDP, MIT/Apache; or FreeRDP, Apache, C) in a tab | In-tab, cross-platform, vault credentials.                                                                                                                      | Weeks of work; codec/feature gaps; large new attack surface (CredSSP, TLS, bitmap codecs) in our process; C FFI for FreeRDP conflicts with `unsafe_code = forbid`. |
| C. A now, B after 1.0                                                       | Usable RDP immediately; in-tab RDP later with IronRDP once the rest is stable.                                                                                  | Two steps.                                                                                                                                                         |

**VNC**

| Option                 | For                                                                                                                | Against                                                         |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------- |
| `vnc-rs` crate         | Ready-made async engine.                                                                                           | One maintainer, little documentation, thiserror 1 / extra deps. |
| Own minimal RFB client | Small (~1k lines), reviewable, fuzz/unit-testable, only the encodings we need, same approach as the Telnet client. | We maintain it.                                                 |

## Decision

**Option C.**

### RDP (0.10): Windows Remote Desktop

- Saved RDP sessions (host, port, username, domain, screen: full screen or a
  size, multi-monitor, RD Gateway host) live in `sessions.options.rdp`.
- Connect writes a `.rdp` file to NexTerm's private temp folder and starts
  `%SystemRoot%\System32\mstsc.exe <file>` — fixed path, the file path as the
  only argument, no shell. Every value written into the file is validated
  (no control characters or line breaks, so no setting can be injected) and
  the file is deleted after mstsc has read it (and on the next start).
- The file contains **no password**. mstsc shows its own Windows Security
  prompt (NLA), where the user can let Windows remember it. Writing an
  encrypted `password 51:b:` line needs DPAPI calls (unsafe Win32), and
  `cmdkey` would put the password on a command line; both are rejected.
- Not on Windows: a clear "RDP opens in Windows Remote Desktop" error.

### VNC (0.10): built-in client in a tab

- `src-tauri/src/vnc/`: RFB 3.3/3.7/3.8; security types None (1) and VNC
  authentication (2, DES challenge — `des` crate, already in the tree);
  encodings ZRLE (16), CopyRect (1), Raw (0) and the DesktopSize pseudo-encoding;
  32-bit true colour pixel format chosen by the client so pixels are already
  RGBA.
- Hard limits on everything from the server: framebuffer ≤ 8192×8192, desktop
  name ≤ 1 KiB, every rectangle inside the framebuffer, decompressed ZRLE data
  bounded by the rectangle size, failure reasons ≤ 1 KiB and stripped of
  control characters.
- Data plane: Rust decodes each FramebufferUpdate into a compact binary batch
  (`resize`, `pixels x,y,w,h + RGBA`, `copy src→dst`) sent over the existing
  binary output channel; the webview paints it on a `<canvas>`. Rust keeps no
  framebuffer (CopyRect is done on the canvas). One update request in flight,
  at most ~30 updates per second.
- Input: a typed `vnc_input` command (key = X11 keysym + down, pointer = x, y,
  button mask, validated ranges) → `SessionCommand::Input`. View-only mode
  drops input in Rust as well as in the UI. Ctrl+Alt+Del is a button.
- Credentials: the VNC password is a vault credential (password field only),
  resolved in Rust like SSH; never sent to the UI or logged. VNC authentication
  only uses the first 8 bytes of a password; like every VNC client, NexTerm
  uses those 8 (the editor says so).
- Plain VNC is not encrypted (VNC auth protects only the password). NexTerm
  shows the "Unencrypted" badge unless the session goes **through an SSH
  tunnel**: the session's jump host field names a saved SSH session, Rust
  connects to it (host key + login as usual, chainable) and opens a
  direct-tcpip channel to the VNC host:port; RFB runs inside the SSH channel.
  TLS-based VNC security types (VeNCrypt, RA2) are not offered in 0.10.
- Lifecycle reuses `SessionManager` (crash isolation, close, reconnect,
  duplicate) — the "sibling" data plane from ADR 0002 is the frame batch
  format, not a second manager.

## Consequences

- RDP works in 0.10 with Windows' full feature set, outside the tab strip.
  In-tab RDP via IronRDP is a post-1.0 roadmap item.
- No new native/unsafe dependency; `des` and `flate2` were already in the tree.
- VNC servers that only offer TLS security types or Apple's ARD auth can't be
  used yet; the error names the offered types.
- RDP passwords are not in the NexTerm vault; documented in SECURITY.md.
