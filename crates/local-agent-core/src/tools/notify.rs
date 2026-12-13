use serde_json::{json, Value};
use tokio::process::Command;

pub fn clean_notification_text(raw: &str, max_chars: usize) -> String {
    raw.replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// CLI fallback notification helper using `terminal-notifier` or `osascript` on macOS.
/// (In the SwiftUI macOS app, `AgentEvent::UserNotification` is delivered natively via `UNUserNotificationCenter`.)
pub async fn send_os_notification(title: &str, message: &str) -> Value {
    let title = clean_notification_text(title, 120);
    let message = clean_notification_text(message, 300);

    if let Ok(output) = Command::new("terminal-notifier")
        .args(["-title", &title, "-message", &message])
        .output()
        .await
        && output.status.success()
    {
        return json!({
            "ok": true,
            "backend": "terminal-notifier",
            "title": title,
            "message": message,
        });
    }

    let escaped_msg = message.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{escaped_msg}\" with title \"{escaped_title}\"");
    match Command::new("osascript").args(["-e", &script]).output().await {
        Ok(out) if out.status.success() => json!({
            "ok": true,
            "backend": "osascript",
            "title": title,
            "message": message,
        }),
        Ok(out) => json!({
            "ok": false,
            "error": String::from_utf8_lossy(&out.stderr).trim().to_string(),
            "title": title,
            "message": message,
        }),
        Err(err) => json!({
            "ok": false,
            "error": err.to_string(),
            "title": title,
            "message": message,
        }),
    }
}
