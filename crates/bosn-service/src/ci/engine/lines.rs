//! Bounded line splitting for act's streamed output.

/// The longest line kept whole. act wraps each output line in one JSON object, so a line must
/// fit whole to be parsed: a step's ~64 KiB output-evidence payload plus its JSON envelope and
/// escaping is far past the old 64 KiB bound, and splitting it produced malformed records that
/// turned a green run incomplete (#563).
pub(super) const MAX_LINE: usize = 16 * 1024 * 1024;

/// One line of output.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Line {
    Whole(String),
    /// The first [`MAX_LINE`] bytes of a longer line; the rest of it was discarded.
    Truncated(String),
}

/// Splits a byte stream into bounded lines, decoded by [`decode`].
#[derive(Default)]
pub(super) struct LineBuffer {
    pending: Vec<u8>,
    /// Dropping the rest of an over-long line, up to its newline.
    discarding: bool,
}
impl LineBuffer {
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }
    pub(super) fn drain_lines(&mut self) -> Vec<Line> {
        let mut out = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if std::mem::take(&mut self.discarding) {
                continue;
            }
            out.push(Line::Whole(decode(&line[..line.len() - 1])));
        }
        if self.discarding {
            self.pending.clear();
        } else if self.pending.len() > MAX_LINE {
            let line: Vec<u8> = self.pending.drain(..MAX_LINE).collect();
            out.push(Line::Truncated(decode(without_split_char(&line))));
            self.pending.clear();
            self.discarding = true;
        }
        out
    }
    pub(super) fn finish(&mut self) -> Vec<Line> {
        let mut out = self.drain_lines();
        let rest = std::mem::take(&mut self.pending);
        if !self.discarding && !rest.is_empty() {
            out.push(Line::Whole(decode(&rest)));
        }
        out
    }
}

/// Windows code page 1252 for 0x80..=0x9F; 0xA0..=0xFF are Latin-1. The five bytes the code
/// page leaves undefined map to their C1 controls, as the WHATWG `windows-1252` decoder does.
const CP1252_HIGH: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// Decodes one line of tool output. UTF-8 is kept as written; a byte that is not part of valid
/// UTF-8 came from a tool writing in a Windows ANSI code page and is decoded as code page 1252,
/// so `café` from such a tool reads as `café`, not `caf\u{fffd}`. Control characters, including
/// ANSI escape sequences and carriage returns, are kept for the log viewer to interpret.
fn decode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|&byte| match byte {
            0x80..=0x9f => CP1252_HIGH[usize::from(byte - 0x80)],
            _ => char::from(byte),
        }));
    }
    text
}

/// `bytes` without a UTF-8 character the line bound cut in two: a trailing lead byte whose
/// sequence is incomplete, rather than code page bytes, which [`decode`] would mis-read.
fn without_split_char(bytes: &[u8]) -> &[u8] {
    let tail = bytes.len().saturating_sub(3);
    let Some(lead) = bytes[tail..]
        .iter()
        .rposition(|&b| b >= 0xc0)
        .map(|i| tail + i)
    else {
        return bytes;
    };
    match std::str::from_utf8(&bytes[lead..]) {
        Err(error) if error.valid_up_to() == 0 && error.error_len().is_none() => &bytes[..lead],
        _ => bytes,
    }
}
