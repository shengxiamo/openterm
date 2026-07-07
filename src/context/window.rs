/// Sliding window that truncates text from the front,
/// keeping only the last `max_bytes` bytes (measured in UTF-8 bytes).
pub struct ContextWindow {
    max_bytes: usize,
}

impl ContextWindow {
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    /// Truncate `raw_text` from the front so that the result is at most
    /// `max_bytes` bytes long. A truncation marker is prepended if any
    /// content was cut.
    pub fn truncate(&self, raw_text: &str) -> String {
        if raw_text.len() <= self.max_bytes {
            return raw_text.to_string();
        }

        let marker = "[... older output truncated ...]\n";
        let available = self.max_bytes.saturating_sub(marker.len());

        // Find a valid UTF-8 boundary at or after the cutoff
        let cutoff = raw_text.len().saturating_sub(available);
        let mut boundary = cutoff;
        while boundary < raw_text.len() && !raw_text.is_char_boundary(boundary) {
            boundary += 1;
        }

        let tail = &raw_text[boundary..];
        format!("{marker}{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_truncation_needed() {
        let window = ContextWindow::new(100);
        assert_eq!(window.truncate("short"), "short");
    }

    #[test]
    fn test_truncation() {
        let window = ContextWindow::new(50);
        let long_text = "a".repeat(100);
        let result = window.truncate(&long_text);
        assert!(result.starts_with("[... older output truncated ...]"));
        assert!(result.len() <= 50);
    }
}
