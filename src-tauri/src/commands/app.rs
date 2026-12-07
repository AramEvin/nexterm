//! App-level commands (version info, clipboard, diagnostics).

use serde::Serialize;
use tauri::State;

use crate::error::{AppError, AppResult};
use crate::logging::LogGuard;

/// Basic application info shown in the status bar / About dialog.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub log_dir: String,
}

#[tauri::command]
pub fn get_app_info(logs: State<'_, LogGuard>) -> AppResult<AppInfo> {
    Ok(AppInfo {
        name: "NexTerm",
        version: env!("CARGO_PKG_VERSION"),
        log_dir: logs.log_dir.display().to_string(),
    })
}

/// Largest clipboard text a right-click paste accepts.
const MAX_CLIPBOARD_TEXT: usize = 8 * 1024 * 1024;

/// Read the clipboard text for a right-click paste.
///
/// Webviews only let a page read the clipboard after a native paste
/// confirmation (WebKitGTK) or a permission prompt, so the terminal asks
/// Rust. The text goes through the same paste safety check as a keyboard
/// paste. No clipboard text (empty, an image, files) returns "". Never logged.
#[tauri::command]
pub async fn clipboard_read_text() -> AppResult<String> {
    let text = tauri::async_runtime::spawn_blocking(|| {
        arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text())
    })
    .await
    .map_err(|e| AppError::Internal(format!("clipboard task failed: {e}")))?;
    match text {
        Ok(text) if text.len() > MAX_CLIPBOARD_TEXT => Err(AppError::Validation(
            "The clipboard text is too large to paste (over 8 MB).".into(),
        )),
        Ok(text) => Ok(text),
        Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
        Err(e) => Err(AppError::Internal(format!("clipboard read failed: {e}"))),
    }
}
