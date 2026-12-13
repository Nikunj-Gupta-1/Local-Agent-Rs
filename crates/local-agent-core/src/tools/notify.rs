use serde_json::{json, Value};
use tokio::process::Command;

pub fn clean_notification_text(raw: &str, max_chars: usize) -> String {
    raw.replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// CLI fallback notification helper across platforms:
/// - macOS: `terminal-notifier` or `osascript`
/// - Windows: PowerShell WinRT Toast notification (silent fallback on headless sessions)
/// - Linux/other Unix: `notify-send`
///
/// (In desktop UI apps, `AgentEvent::UserNotification` is delivered natively by the GUI shell.)
pub async fn send_os_notification(title: &str, message: &str) -> Value {
    let title = clean_notification_text(title, 120);
    let message = clean_notification_text(message, 300);

    #[cfg(target_os = "macos")]
    {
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

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const TOAST_SCRIPT: &str = r#"
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$t = [System.Security.SecurityElement]::Escape($env:LOCAL_AGENT_NOTIFY_TITLE)
$m = [System.Security.SecurityElement]::Escape($env:LOCAL_AGENT_NOTIFY_MESSAGE)
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml("<toast><visual><binding template='ToastText02'><text id='1'>$t</text><text id='2'>$m</text></binding></visual></toast>")
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
$appId = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast)
"#;
        match Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                TOAST_SCRIPT,
            ])
            .env("LOCAL_AGENT_NOTIFY_TITLE", &title)
            .env("LOCAL_AGENT_NOTIFY_MESSAGE", &message)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .await
        {
            Ok(out) if out.status.success() => json!({
                "ok": true,
                "backend": "windows-toast",
                "title": title,
                "message": message,
            }),
            Ok(out) => json!({
                "ok": false,
                "backend": "windows-toast",
                "error": String::from_utf8_lossy(&out.stderr).trim().to_string(),
                "title": title,
                "message": message,
            }),
            Err(err) => json!({
                "ok": false,
                "backend": "windows-toast",
                "error": err.to_string(),
                "title": title,
                "message": message,
            }),
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match Command::new("notify-send")
            .args([&title, &message])
            .output()
            .await
        {
            Ok(out) if out.status.success() => json!({
                "ok": true,
                "backend": "notify-send",
                "title": title,
                "message": message,
            }),
            Ok(out) => json!({
                "ok": false,
                "backend": "notify-send",
                "error": String::from_utf8_lossy(&out.stderr).trim().to_string(),
                "title": title,
                "message": message,
            }),
            Err(err) => json!({
                "ok": false,
                "backend": "notify-send",
                "error": err.to_string(),
                "title": title,
                "message": message,
            }),
        }
    }
}
