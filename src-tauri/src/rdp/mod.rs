//! RDP through Windows Remote Desktop (ADR 0003): NexTerm writes a `.rdp`
//! file and starts `%SystemRoot%\System32\mstsc.exe` with it.
//!
//! - Fixed program path, the file as the only argument, no shell.
//! - Every value is validated before it gets here (host, username, domain,
//!   gateway: no control characters), so a value can't add a line — another
//!   setting — to the file. [`rdp_file`] checks again.
//! - The file has **no password**: Windows asks for it (NLA) and can remember
//!   it in the Windows Credential Manager.
//! - The file is deleted once mstsc has read it, and leftovers on start.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{AppError, AppResult};
use crate::session::options::RdpOptions;

/// The default RDP port (not written into the file).
const DEFAULT_PORT: u16 = 3389;
/// mstsc reads the file right after it starts.
const DELETE_AFTER: Duration = Duration::from_secs(30);

/// What a saved RDP session resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpTarget {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub options: RdpOptions,
}

/// The `.rdp` file text (CRLF lines).
pub fn rdp_file(t: &RdpTarget) -> AppResult<String> {
    let clean = |v: &str| -> AppResult<String> {
        if v.chars().any(char::is_control) {
            return Err(AppError::Validation(
                "RDP settings must not contain control characters.".into(),
            ));
        }
        Ok(v.to_owned())
    };
    let host = clean(&t.host)?;
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let address = if t.port == DEFAULT_PORT {
        host
    } else {
        format!("{host}:{}", t.port)
    };
    let o = &t.options;
    let mut lines = vec![
        format!("full address:s:{address}"),
        format!("screen mode id:i:{}", if o.full_screen { 2 } else { 1 }),
        format!("desktopwidth:i:{}", o.width),
        format!("desktopheight:i:{}", o.height),
        format!("use multimon:i:{}", u8::from(o.multi_monitor)),
        "prompt for credentials:i:0".into(),
        "enablecredsspsupport:i:1".into(),
        // Warn (don't silently connect) if the server can't be verified.
        "authentication level:i:2".into(),
        "redirectclipboard:i:1".into(),
    ];
    let user = clean(&t.username)?;
    let domain = clean(&o.domain)?;
    if !user.is_empty() {
        if domain.is_empty() {
            lines.push(format!("username:s:{user}"));
        } else {
            lines.push(format!("username:s:{domain}\\{user}"));
            lines.push(format!("domain:s:{domain}"));
        }
    }
    if o.admin {
        lines.push("administrative session:i:1".into());
    }
    let gateway = clean(&o.gateway)?;
    if !gateway.is_empty() {
        lines.push(format!("gatewayhostname:s:{gateway}"));
        lines.push("gatewayusagemethod:i:1".into());
        lines.push("gatewayprofileusagemethod:i:1".into());
        lines.push("gatewaycredentialssource:i:4".into());
    }
    Ok(lines.join("\r\n") + "\r\n")
}

/// NexTerm's folder for `.rdp` files.
fn rdp_dir() -> PathBuf {
    std::env::temp_dir().join("NexTerm-rdp")
}

/// Remove `.rdp` files left by an earlier run (called at start).
pub fn clean_leftovers() {
    if let Ok(entries) = std::fs::read_dir(rdp_dir()) {
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "rdp") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Write the file and start Windows Remote Desktop with it.
pub async fn launch(target: &RdpTarget) -> AppResult<()> {
    let text = rdp_file(target)?;
    let program = mstsc()?;
    let dir = rdp_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.rdp", uuid::Uuid::new_v4()));
    std::fs::write(&path, text)?;
    tracing::info!(host = %target.host, port = target.port, "starting Windows Remote Desktop");
    if let Err(e) = std::process::Command::new(&program).arg(&path).spawn() {
        let _ = std::fs::remove_file(&path);
        tracing::warn!(error = %e, "mstsc failed to start");
        return Err(AppError::Validation(
            "Windows Remote Desktop (mstsc.exe) couldn't be started.".into(),
        ));
    }
    tokio::spawn(delete_later(path));
    Ok(())
}

async fn delete_later(path: PathBuf) {
    tokio::time::sleep(DELETE_AFTER).await;
    let _ = std::fs::remove_file(&path);
}

#[cfg(windows)]
fn mstsc() -> AppResult<PathBuf> {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let p = root.join("System32").join("mstsc.exe");
    if Path::new(&p).is_file() {
        Ok(p)
    } else {
        Err(AppError::Validation(
            "Windows Remote Desktop (mstsc.exe) isn't installed on this PC.".into(),
        ))
    }
}

#[cfg(not(windows))]
fn mstsc() -> AppResult<PathBuf> {
    let _ = Path::new("");
    Err(AppError::Validation(
        "RDP sessions open in Windows Remote Desktop, which is only available on Windows.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> RdpTarget {
        RdpTarget {
            host: "dc01.corp.local".into(),
            port: 3389,
            username: "admin".into(),
            options: RdpOptions::default(),
        }
    }

    #[test]
    fn minimal_file() {
        let f = rdp_file(&target()).unwrap();
        assert!(f.starts_with("full address:s:dc01.corp.local\r\n"));
        assert!(f.contains("screen mode id:i:2\r\n"));
        assert!(f.contains("username:s:admin\r\n"));
        assert!(!f.contains("gateway"));
        assert!(!f.to_lowercase().contains("password"));
    }

    #[test]
    fn options_port_domain_gateway_ipv6() {
        let mut t = target();
        t.host = "fe80::1".into();
        t.port = 3390;
        t.options = RdpOptions {
            domain: "CORP".into(),
            full_screen: false,
            width: 1280,
            height: 720,
            multi_monitor: true,
            gateway: "rdgw.corp.local".into(),
            admin: true,
        };
        let f = rdp_file(&t).unwrap();
        for line in [
            "full address:s:[fe80::1]:3390",
            "screen mode id:i:1",
            "desktopwidth:i:1280",
            "use multimon:i:1",
            "username:s:CORP\\admin",
            "domain:s:CORP",
            "administrative session:i:1",
            "gatewayhostname:s:rdgw.corp.local",
        ] {
            assert!(
                f.contains(&format!("{line}\r\n")),
                "missing {line:?} in\n{f}"
            );
        }
    }

    #[test]
    fn values_cannot_inject_settings() {
        let mut t = target();
        t.username = "admin\r\ndrivestoredirect:s:*".into();
        assert!(rdp_file(&t).is_err());
        let mut t = target();
        t.options.gateway = "gw\nalternate shell:s:cmd".into();
        assert!(rdp_file(&t).is_err());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn launch_explains_windows_only() {
        let err = launch(&target()).await.unwrap_err();
        assert!(err.user_message().contains("only available on Windows"));
    }
}
