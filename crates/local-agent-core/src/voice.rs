use crate::config::{AppConfig, VoiceConfig};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceStatus {
    pub enabled: bool,
    pub worker_url: String,
    pub worker_online: bool,
    pub stt_backend: String,
    pub tts_backend: String,
    pub tts_voice: String,
    pub tts_speed: f32,
    pub available_voices: Vec<String>,
    pub detail: String,
}

/// Clean assistant markdown text for natural speech:
/// - Strips `<think>...</think>` blocks
/// - Replaces fenced code blocks with a brief spoken cue
/// - Replaces wide markdown tables with a brief spoken cue
/// - Removes markdown syntax markers (`**`, `#`, inline links)
pub fn prepare_text_for_speech(raw: &str) -> String {
    let mut s = raw.to_string();
    // Strip <think>...</think>
    while let Some(start) = s.find("<think>") {
        if let Some(end_rel) = s[start..].find("</think>") {
            s.replace_range(start..(start + end_rel + "</think>".len()), " ");
        } else {
            s.truncate(start);
            break;
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut in_table = false;
    let mut table_rows = 0usize;

    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if !in_fence {
                in_fence = true;
                out_lines.push("I've placed the code block in the chat.".to_string());
            } else {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 3 {
            table_rows += 1;
            if !in_table {
                in_table = true;
            }
            continue;
        } else if in_table {
            if table_rows >= 2 {
                out_lines.push("I've put the table in the chat.".to_string());
            }
            in_table = false;
            table_rows = 0;
        }
        if trimmed.is_empty() || trimmed.starts_with("---") || trimmed.starts_with("===") {
            continue;
        }
        // Strip heading hashes, list bullets, bold/italic/code ticks
        let mut clean = trimmed
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim_start_matches("- ")
            .trim_start_matches("* ")
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        // Simplify markdown links [label](url) -> label
        while let Some(lb) = clean.find('[') {
            if let Some(mid) = clean[lb..].find("](") {
                let after = lb + mid + 2;
                if let Some(rb) = clean[after..].find(')') {
                    let label = clean[(lb + 1)..(lb + mid)].to_string();
                    clean.replace_range(lb..(after + rb + 1), &label);
                    continue;
                }
            }
            break;
        }
        let clean = clean.trim();
        if !clean.is_empty() {
            out_lines.push(clean.to_string());
        }
    }
    if in_table && table_rows >= 2 {
        out_lines.push("I've put the table in the chat.".to_string());
    }
    out_lines.join(" ")
}

pub async fn check_voice_status(voice_cfg: &VoiceConfig) -> VoiceStatus {
    let base = voice_cfg.worker_url.trim().trim_end_matches('/').to_string();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .ok();

    let mut online = false;
    let mut voices = vec![
        "af_heart".to_string(),
        "af_bella".to_string(),
        "af_nova".to_string(),
        "am_adam".to_string(),
        "am_michael".to_string(),
        "bf_emma".to_string(),
    ];
    let mut detail = "Local voice worker offline".to_string();

    if let Some(c) = client
        && let Ok(resp) = c.get(format!("{base}/health")).send().await
        && resp.status().is_success()
        && let Ok(val) = resp.json::<Value>().await
    {
        online = val.get("ok").and_then(Value::as_bool).unwrap_or(true);
        if let Some(arr) = val.get("voices").and_then(Value::as_array) {
            let parsed: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            if !parsed.is_empty() {
                voices = parsed;
            }
        }
        detail = val
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("Local Whisper + Kokoro-82M ready (CPU)")
            .to_string();
    }

    VoiceStatus {
        enabled: voice_cfg.enabled,
        worker_url: base,
        worker_online: online,
        stt_backend: voice_cfg.stt_backend.clone(),
        tts_backend: voice_cfg.tts_backend.clone(),
        tts_voice: voice_cfg.tts_voice.clone(),
        tts_speed: voice_cfg.tts_speed,
        available_voices: voices,
        detail,
    }
}

/// Transcribe audio bytes (WebM/Opus, MP4/AAC, WAV, OGG) using local `faster-whisper` worker
/// (default) or optional Gemini Audio fallback.
pub async fn transcribe_audio(
    cfg: &AppConfig,
    audio_bytes: Vec<u8>,
    filename: &str,
    mime_type: &str,
) -> Result<String, String> {
    if audio_bytes.is_empty() {
        return Err("Empty audio recording".to_string());
    }
    let backend = cfg.voice.stt_backend.trim().to_ascii_lowercase();
    if backend == "gemini" {
        return transcribe_via_gemini(cfg, &audio_bytes, mime_type).await;
    }

    let base = cfg.voice.worker_url.trim().trim_end_matches('/');
    let url = format!("{base}/v1/audio/transcriptions");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .post(&url)
        .header("content-type", mime_type)
        .header("x-audio-filename", filename)
        .body(audio_bytes.clone())
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let val: Value = r.json().await.map_err(|e| format!("Invalid STT JSON: {e}"))?;
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(text)
        }
        Ok(r) => {
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            Err(format!("Local Whisper worker returned HTTP {status}: {body}"))
        }
        Err(err) => {
            // Optional automatic fallback to Gemini if key is configured and user allowed fallback
            let gem_key = cfg.resolved_api_key(crate::types::ProviderKind::Gemini);
            if !gem_key.is_empty() && backend == "local_with_gemini_fallback" {
                transcribe_via_gemini(cfg, &audio_bytes, mime_type).await
            } else {
                Err(format!(
                    "Cannot reach local voice worker at {base}: {err}. Start the voice worker or switch STT backend in Settings -> Voice."
                ))
            }
        }
    }
}

async fn transcribe_via_gemini(
    cfg: &AppConfig,
    audio_bytes: &[u8],
    mime_type: &str,
) -> Result<String, String> {
    let api_key = cfg.resolved_api_key(crate::types::ProviderKind::Gemini);
    if api_key.is_empty() {
        return Err("Gemini API key is not configured for Gemini audio transcription.".to_string());
    }
    let model = &cfg.web.gemini_grounding_model;
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
    );
    let b64 = base64::engine::general_purpose::STANDARD.encode(audio_bytes);
    let clean_mime = mime_type.split(';').next().unwrap_or("audio/webm").trim();
    let payload = json!({
        "contents": [{
            "role": "user",
            "parts": [
                {"text": "Transcribe the spoken words verbatim. Output ONLY the plain transcript with no extra commentary."},
                {"inlineData": {"mimeType": clean_mime, "data": b64}}
            ]
        }],
        "generationConfig": {"temperature": 0.0}
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(&url)
        .header("x-goog-api-key", api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Gemini STT request failed: {e}"))?;
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Gemini STT failed ({code}): {body}"));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let text = val["candidates"][0]["content"]["parts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(text)
}

/// Synthesize speech via the native local Kokoro-82M voice worker (`127.0.0.1:8178`)
/// and return `(audio_bytes, content_type)` ready to stream directly to the phone/browser.
pub async fn synthesize_speech(
    voice_cfg: &VoiceConfig,
    text: &str,
    voice_override: Option<&str>,
    speed_override: Option<f32>,
) -> Result<(Vec<u8>, String), String> {
    let cleaned = prepare_text_for_speech(text);
    if cleaned.trim().is_empty() {
        return Err("Nothing speakable after filtering code/thinking blocks.".to_string());
    }
    let base = voice_cfg.worker_url.trim().trim_end_matches('/');
    let url = format!("{base}/v1/audio/speech");
    let voice = voice_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&voice_cfg.tts_voice);
    let speed = speed_override
        .unwrap_or(voice_cfg.tts_speed)
        .clamp(0.6, 1.8);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(&url)
        .json(&json!({
            "input": cleaned,
            "voice": voice,
            "speed": speed,
            "response_format": "wav",
        }))
        .send()
        .await
        .map_err(|e| format!("Cannot reach local Kokoro TTS worker at {base}: {e}"))?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Local TTS worker returned HTTP {code}: {body}"));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/wav")
        .to_string();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
    Ok((bytes, content_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_cleaner_strips_think_code_and_tables() {
        let raw = "<think>secret reasoning</think>\n## Summary\nHere is the **result** [link](https://example.com).\n```python\nprint(123)\n```\n| A | B |\n|---|---|\n| 1 | 2 |\nDone!";
        let clean = prepare_text_for_speech(raw);
        assert!(!clean.contains("secret reasoning"));
        assert!(!clean.contains("print(123)"));
        assert!(clean.contains("Summary"));
        assert!(clean.contains("result link"));
        assert!(clean.contains("code block"));
        assert!(clean.contains("table"));
        assert!(clean.contains("Done!"));
    }
}
