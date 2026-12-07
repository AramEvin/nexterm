//! RDP sessions: open a saved one in Windows Remote Desktop.

use tauri::State;

use crate::commands::library::LibraryDb;
use crate::error::{AppError, AppResult};
use crate::rdp::{self, RdpTarget};
use crate::session::protocol::ProtocolKind;
use crate::storage::{sessions, validate};

/// Start Windows Remote Desktop for a saved RDP session. Windows asks for the
/// password; NexTerm passes none.
#[tauri::command]
pub async fn rdp_open(session_id: String, lib: State<'_, LibraryDb>) -> AppResult<()> {
    let id = validate::id(&session_id)?;
    let db = lib.db()?;
    let lookup = id.clone();
    let target = db
        .run(move |c| {
            let s = sessions::get(c, &lookup)?;
            if s.protocol != ProtocolKind::Rdp {
                return Err(AppError::Validation("Not an RDP session.".into()));
            }
            Ok(RdpTarget {
                host: s.host,
                port: s.port,
                username: s.username,
                options: s.options.rdp.unwrap_or_default().validated()?,
            })
        })
        .await?;
    rdp::launch(&target).await?;
    let _ = db.run(move |c| sessions::mark_connected(c, &id)).await;
    Ok(())
}
