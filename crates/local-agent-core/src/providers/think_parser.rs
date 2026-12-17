const OPEN_TAG: &str = "<think>";
const CLOSE_TAG: &str = "</think>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkSegmentKind {
    Token,
    Thinking,
}

/// Incrementally splits inline `<think>...</think>` blocks across arbitrary UTF-8 stream chunks.
#[derive(Debug, Default)]
pub struct ThinkTagStreamParser {
    in_think: bool,
    buf: String,
}

impl ThinkTagStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn partial_suffix_len(text: &str, tag: &str) -> usize {
        let max_check = text.len().min(tag.len().saturating_sub(1));
        for len in (1..=max_check).rev() {
            if text.ends_with(&tag[..len]) {
                return len;
            }
        }
        0
    }

    pub fn feed(&mut self, text: &str) -> Vec<(ThinkSegmentKind, String)> {
        if text.is_empty() {
            return Vec::new();
        }
        self.buf.push_str(text);
        let mut out = Vec::new();

        while !self.buf.is_empty() {
            if !self.in_think {
                if let Some(idx) = self.buf.find(OPEN_TAG) {
                    if idx > 0 {
                        out.push((ThinkSegmentKind::Token, self.buf[..idx].to_string()));
                    }
                    self.buf.drain(..idx + OPEN_TAG.len());
                    self.in_think = true;
                    continue;
                }
                // Strip orphan closing `</think>` emitted by prompt-prefilled reasoning templates.
                if let Some(idx) = self.buf.find(CLOSE_TAG) {
                    if idx > 0 {
                        out.push((ThinkSegmentKind::Token, self.buf[..idx].to_string()));
                    }
                    self.buf.drain(..idx + CLOSE_TAG.len());
                    continue;
                }
                let keep = Self::partial_suffix_len(&self.buf, OPEN_TAG)
                    .max(Self::partial_suffix_len(&self.buf, CLOSE_TAG));
                let emit_len = self.buf.len() - keep;
                if emit_len > 0 {
                    out.push((ThinkSegmentKind::Token, self.buf[..emit_len].to_string()));
                    self.buf.drain(..emit_len);
                }
                break;
            } else {
                if let Some(idx) = self.buf.find(CLOSE_TAG) {
                    if idx > 0 {
                        out.push((ThinkSegmentKind::Thinking, self.buf[..idx].to_string()));
                    }
                    self.buf.drain(..idx + CLOSE_TAG.len());
                    self.in_think = false;
                    continue;
                }
                let keep = Self::partial_suffix_len(&self.buf, CLOSE_TAG);
                let emit_len = self.buf.len() - keep;
                if emit_len > 0 {
                    out.push((ThinkSegmentKind::Thinking, self.buf[..emit_len].to_string()));
                    self.buf.drain(..emit_len);
                }
                break;
            }
        }

        out
    }

    pub fn flush(&mut self) -> Vec<(ThinkSegmentKind, String)> {
        if self.buf.is_empty() {
            return Vec::new();
        }
        let kind = if self.in_think {
            ThinkSegmentKind::Thinking
        } else {
            ThinkSegmentKind::Token
        };
        vec![(kind, std::mem::take(&mut self.buf))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_tags_across_arbitrary_chunks_and_preserves_utf8() {
        let mut parser = ThinkTagStreamParser::new();
        let mut thinking = String::new();
        let mut tokens = String::new();

        for chunk in [
            "<thi",
            "nk>internal — step’s 1",
            "</t",
            "hink>DIRECT — ready 🚀",
        ] {
            for (kind, piece) in parser.feed(chunk) {
                match kind {
                    ThinkSegmentKind::Thinking => thinking.push_str(&piece),
                    ThinkSegmentKind::Token => tokens.push_str(&piece),
                }
            }
        }
        for (kind, piece) in parser.flush() {
            match kind {
                ThinkSegmentKind::Thinking => thinking.push_str(&piece),
                ThinkSegmentKind::Token => tokens.push_str(&piece),
            }
        }

        assert_eq!(thinking, "internal — step’s 1");
        assert_eq!(tokens, "DIRECT — ready 🚀");
    }
}
