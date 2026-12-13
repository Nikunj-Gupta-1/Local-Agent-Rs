/// Strict byte-level UTF-8 line decoder for HTTP streaming responses (SSE / NDJSON).
///
/// Always decodes raw HTTP body bytes as UTF-8 regardless of whether the server omitted
/// `; charset=utf-8` on `Content-Type: text/event-stream`, eliminating ISO-8859-1 mojibake
/// (such as `â€”`, `â€™`, `â€¢`, `Â`) and safely handling multi-byte UTF-8 codepoints split
/// across arbitrary TCP packet boundaries.
#[derive(Debug, Default)]
pub struct Utf8LineBuffer {
    buf: Vec<u8>,
}

impl Utf8LineBuffer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Push a raw network byte chunk and return every complete `\n`-delimited line decoded as UTF-8.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        if chunk.is_empty() {
            return Vec::new();
        }
        self.buf.extend_from_slice(chunk);

        let mut lines = Vec::new();
        let mut start = 0usize;
        while let Some(rel_pos) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel_pos;
            let mut line_bytes = &self.buf[start..end];
            if line_bytes.ends_with(b"\r") {
                line_bytes = &line_bytes[..line_bytes.len() - 1];
            }
            lines.push(decode_utf8_bytes(line_bytes));
            start = end + 1;
        }
        if start > 0 {
            self.buf.drain(..start);
        }
        lines
    }

    /// Flush any remaining unterminated bytes at EOF.
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let mut raw = std::mem::take(&mut self.buf);
        if raw.ends_with(b"\r") {
            raw.pop();
        }
        Some(decode_utf8_bytes(&raw))
    }
}

fn decode_utf8_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_multibyte_utf8_split_byte_by_byte_without_mojibake() {
        let payload = "data: {\"text\":\"Hello — world’s • café 🚀\"}\r\ndata: [DONE]\n";
        let bytes = payload.as_bytes();

        // Feed 1 byte at a time so every 2/3/4-byte UTF-8 sequence is split across chunks.
        let mut dec = Utf8LineBuffer::new();
        let mut out = Vec::new();
        for b in bytes.chunks(1) {
            out.extend(dec.push_bytes(b));
        }
        if let Some(rem) = dec.finish() {
            out.push(rem);
        }

        assert_eq!(out.len(), 2);
        assert_eq!(out[0], "data: {\"text\":\"Hello — world’s • café 🚀\"}");
        assert!(!out[0].contains("â€"), "Must never produce Latin-1 mojibake");
        assert_eq!(out[1], "data: [DONE]");
    }
}
