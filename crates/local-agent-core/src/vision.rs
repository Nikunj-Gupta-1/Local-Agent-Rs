use crate::types::{AttachmentKind, AttachmentRef};
use base64::Engine;
use image::GenericImageView;
use std::io::Cursor;
use std::path::Path;

pub const MAX_VISION_DIMENSION: u32 = 1600;
pub const MAX_VISION_IMAGES_PER_MSG: usize = 4;

/// Encoded multimodal image payload ready for OpenAI-compat, Ollama, or Gemini APIs.
#[derive(Debug, Clone)]
pub struct EncodedVisionImage {
    pub mime_type: String,
    pub base64_data: String,
    pub width: u32,
    pub height: u32,
}

pub fn mime_from_extension(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "epub" => "application/epub+zip",
        "rtf" => "application/rtf",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "txt" | "log" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "html" | "css" | "toml"
        | "yaml" | "yml" | "xml" | "sql" | "sh" | "ps1" => "text/plain",
        _ => "application/octet-stream",
    }
}

pub fn classify_attachment_kind(path: &Path, mime_hint: Option<&str>) -> AttachmentKind {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if crate::tools::documents::is_image_extension(&ext)
        || mime_hint.is_some_and(|m| m.starts_with("image/"))
    {
        return AttachmentKind::Image;
    }
    if crate::tools::documents::is_document_extension(&ext) {
        return AttachmentKind::Document;
    }
    if matches!(
        ext.as_str(),
        "txt" | "md" | "markdown" | "json" | "yaml" | "yml" | "toml" | "xml" | "html" | "css"
            | "js" | "ts" | "tsx" | "jsx" | "py" | "rs" | "go" | "java" | "c" | "cpp" | "h"
            | "hpp" | "cs" | "rb" | "php" | "sql" | "sh" | "ps1" | "bat" | "cmd" | "log" | "ini"
            | "cfg" | "env"
    ) || mime_hint.is_some_and(|m| m.starts_with("text/"))
    {
        return AttachmentKind::Text;
    }
    AttachmentKind::Binary
}

/// Read an image from disk and produce a Vision-ready base64 payload, auto-downscaling
/// large photos (e.g. 12MP phone photos) to max 1600px on the longest edge without
/// touching the original file on disk.
pub fn encode_image_for_vision(path: &Path) -> Result<EncodedVisionImage, String> {
    let raw = std::fs::read(path).map_err(|e| format!("Failed reading image '{}': {e}", path.display()))?;
    let mime_orig = mime_from_extension(path);

    match image::load_from_memory(&raw) {
        Ok(img) => {
            let (w, h) = img.dimensions();
            // If already reasonably sized and <= 2 MB, reuse original bytes directly.
            if w <= MAX_VISION_DIMENSION && h <= MAX_VISION_DIMENSION && raw.len() <= 2 * 1024 * 1024 {
                return Ok(EncodedVisionImage {
                    mime_type: mime_orig.to_string(),
                    base64_data: base64::engine::general_purpose::STANDARD.encode(&raw),
                    width: w,
                    height: h,
                });
            }
            let resized = if w > MAX_VISION_DIMENSION || h > MAX_VISION_DIMENSION {
                img.resize(
                    MAX_VISION_DIMENSION,
                    MAX_VISION_DIMENSION,
                    image::imageops::FilterType::Triangle,
                )
            } else {
                img
            };
            let (rw, rh) = resized.dimensions();
            let mut buf = Cursor::new(Vec::new());
            let (out_mime, enc_res) = if mime_orig == "image/png" && resized.color().has_alpha() {
                ("image/png", resized.write_to(&mut buf, image::ImageFormat::Png))
            } else {
                let rgb = resized.to_rgb8();
                let dyn_rgb = image::DynamicImage::ImageRgb8(rgb);
                ("image/jpeg", dyn_rgb.write_to(&mut buf, image::ImageFormat::Jpeg))
            };
            enc_res.map_err(|e| format!("Failed encoding vision preview: {e}"))?;
            Ok(EncodedVisionImage {
                mime_type: out_mime.to_string(),
                base64_data: base64::engine::general_purpose::STANDARD.encode(buf.into_inner()),
                width: rw,
                height: rh,
            })
        }
        Err(err) => {
            // Fallback for valid images our minimal decoders didn't parse if <= 4 MB
            if raw.len() <= 4 * 1024 * 1024 && mime_orig.starts_with("image/") {
                Ok(EncodedVisionImage {
                    mime_type: mime_orig.to_string(),
                    base64_data: base64::engine::general_purpose::STANDARD.encode(&raw),
                    width: 0,
                    height: 0,
                })
            } else {
                Err(format!("Unsupported or unreadable image '{}': {err}", path.display()))
            }
        }
    }
}

/// Encode up to `MAX_VISION_IMAGES_PER_MSG` image attachments from a `ChatMessage`.
pub fn encode_message_images(attachments: &[AttachmentRef]) -> Vec<EncodedVisionImage> {
    attachments
        .iter()
        .filter(|a| a.kind == AttachmentKind::Image)
        .take(MAX_VISION_IMAGES_PER_MSG)
        .filter_map(|a| encode_image_for_vision(Path::new(&a.path)).ok())
        .collect()
}

/// Detect provider HTTP 400 errors indicating the active model is text-only (no vision support).
pub fn is_vision_unsupported_error(detail: &str) -> bool {
    let low = detail.to_ascii_lowercase();
    (low.contains("image") || low.contains("vision") || low.contains("multimodal") || low.contains("mmproj"))
        && (low.contains("not support")
            || low.contains("unsupported")
            || low.contains("invalid")
            || low.contains("does not accept")
            || low.contains("cannot process")
            || low.contains("only text")
            || low.contains("expected string"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscales_large_png_without_modifying_original() {
        let td = tempfile::tempdir().unwrap();
        let p = td.path().join("big.png");
        let img = image::RgbImage::from_fn(2000, 1000, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 128])
        });
        img.save(&p).unwrap();

        let enc = encode_image_for_vision(&p).unwrap();
        assert!(enc.width <= MAX_VISION_DIMENSION);
        assert!(enc.height <= MAX_VISION_DIMENSION);
        assert!(!enc.base64_data.is_empty());

        // Original stays full 2000x1000
        let orig = image::open(&p).unwrap();
        assert_eq!(orig.dimensions(), (2000, 1000));
    }
}
