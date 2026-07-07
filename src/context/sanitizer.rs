/// State-machine based ANSI/VT100 escape sequence sanitizer.
///
/// Filters out CSI and OSC escape sequences, and simulates basic
/// line-editing operations (backspace, carriage return) to produce
/// human-readable cleaned output for LLM consumption.
pub struct Sanitizer;

/// Internal state for the sanitizer FSM.
enum State {
    Normal,
    SawEsc,
    InCsi,
    InOsc,
    SkipToSt,
}

impl Sanitizer {
    /// Clean raw terminal output by removing ANSI escape sequences
    /// and processing backspace/carriage-return to produce readable text.
    pub fn clean(raw: &[u8]) -> String {
        let mut out: Vec<u8> = Vec::with_capacity(raw.len());
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut current_line: Vec<u8> = Vec::new();
        let mut cursor: usize = 0;
        let mut state = State::Normal;

        let mut i = 0;
        while i < raw.len() {
            let b = raw[i];
            match state {
                State::Normal => match b {
                    0x1b => {
                        state = State::SawEsc;
                    }
                    b'\r' => {
                        cursor = 0;
                    }
                    b'\x08' => {
                        cursor = cursor.saturating_sub(1);
                    }
                    b'\n' => {
                        lines.push(std::mem::take(&mut current_line));
                        current_line = Vec::new();
                        cursor = 0;
                    }
                    // Skip other control characters (0x00-0x1F)
                    0x00..=0x1f => {}
                    _ => {
                        while current_line.len() <= cursor {
                            current_line.push(b' ');
                        }
                        if cursor < current_line.len() {
                            current_line[cursor] = b;
                        } else {
                            current_line.push(b);
                        }
                        cursor += 1;
                    }
                },
                State::SawEsc => match b {
                    b'[' => {
                        state = State::InCsi;
                    }
                    b']' => {
                        state = State::InOsc;
                    }
                    // Private/other sequences: skip one char and return to normal
                    b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'#' | b'%'
                    | b'&' | b'7' | b'8' | b'=' | b'>' | b'F' | b'G' | b'P' | b'_'
                    | b'X' | b'^' | b'\\' | b'c' | b'D' | b'E' | b'H' | b'M' | b'N'
                    | b'O' | b'V' | b'W' | b'Z' | b'5' | b'6' | b'9' | b':' => {
                        // Skip this one char, back to Normal
                        state = State::Normal;
                    }
                    _ => {
                        // Unknown escape, back to normal
                        state = State::Normal;
                    }
                },
                State::InCsi => {
                    // CSI parameter bytes: 0x30-0x3F
                    // CSI intermediate bytes: 0x20-0x2F
                    // CSI final byte: 0x40-0x7E
                    match b {
                        0x20..=0x3f => {
                            // stay in InCsi
                        }
                        0x40..=0x7e => {
                            state = State::Normal;
                        }
                        _ => {
                            // Unexpected, return to normal
                            state = State::Normal;
                        }
                    }
                }
                State::InOsc => {
                    // OSC ends with BEL (0x07) or ST (ESC \)
                    match b {
                        0x07 => {
                            state = State::Normal;
                        }
                        0x1b => {
                            state = State::SkipToSt;
                        }
                        _ => {
                            // stay in InOsc
                        }
                    }
                }
                State::SkipToSt => {
                    // After ESC in OSC, expect \ (0x5C) to terminate
                    if b == 0x5c {
                        state = State::Normal;
                    } else {
                        state = State::InOsc;
                    }
                }
            }
            i += 1;
        }

        // Flush remaining line
        if !current_line.is_empty() {
            lines.push(current_line);
        }

        // Build final output
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                out.push(b'\n');
            }
            out.extend_from_slice(line);
        }

        String::from_utf8_lossy(&out).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strips_csi_color() {
        let raw = b"\x1b[32mhello\x1b[0m";
        assert_eq!(Sanitizer::clean(raw), "hello");
    }

    #[test]
    fn test_handles_backspace() {
        // Terminal behavior: \x08 moves cursor left by 1; next char
        // overwrites at the new cursor position (does NOT delete).
        let raw = b"helxo\x08lo";
        assert_eq!(Sanitizer::clean(raw), "helxlo");
    }

    #[test]
    fn test_backspace_delete_and_overwrite() {
        // "abc" + \x08 + \x08 + "d" → "adc":
        // cursor was at 3, two backspaces → cursor at 1, 'd' overwrites 'b'
        let raw = b"abc\x08\x08d";
        assert_eq!(Sanitizer::clean(raw), "adc");
    }

    #[test]
    fn test_handles_carriage_return() {
        let raw = b"foo\rbar";
        assert_eq!(Sanitizer::clean(raw), "bar");
    }

    #[test]
    fn test_handles_newline() {
        let raw = b"line1\nline2";
        assert_eq!(Sanitizer::clean(raw), "line1\nline2");
    }

    #[test]
    fn test_strips_osc() {
        let raw = b"\x1b]0;title\x07hello";
        assert_eq!(Sanitizer::clean(raw), "hello");
    }

    #[test]
    fn test_complex_mixed() {
        let raw = b"\x1b[1;32m>>>\x1b[0m print('hi')\r\nhi";
        assert_eq!(Sanitizer::clean(raw), ">>> print('hi')\nhi");
    }
}
