//! Process output to UTF-8 text, once, where bytes become text.
//!
//! Valid UTF-8 is kept as written, including ANSI escape sequences and carriage returns (the
//! dashboard renders them). A byte that is not part of valid UTF-8 came from a tool writing in a
//! Windows ANSI code page and is decoded as code page 1252, so `café` from such a tool reads as
//! `café`, never `caf\u{fffd}`. Raw byte logs keep the exact bytes; only the text view decodes.

/// Windows code page 1252 for 0x80..=0x9F; 0xA0..=0xFF are Latin-1. The five bytes the code
/// page leaves undefined map to their C1 controls, as the WHATWG `windows-1252` decoder does.
const CP1252_HIGH: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// Decodes a complete piece of output (a whole line, or a stream's end).
pub(crate) fn to_utf8(bytes: &[u8]) -> String {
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

/// Where a trailing, still incomplete UTF-8 character starts in `bytes`, if one does: a cut
/// that may complete in the next chunk, rather than code page bytes.
pub(crate) fn incomplete_tail(bytes: &[u8]) -> Option<usize> {
    let tail = bytes.len().saturating_sub(3);
    let lead = tail + bytes[tail..].iter().rposition(|&b| b >= 0xc0)?;
    match std::str::from_utf8(&bytes[lead..]) {
        Err(error) if error.valid_up_to() == 0 && error.error_len().is_none() => Some(lead),
        _ => None,
    }
}

/// One output stream delivered in arbitrary chunks. A UTF-8 character cut by a chunk boundary
/// is carried to the next chunk instead of being decoded in halves.
#[derive(Debug, Default)]
pub(crate) struct Utf8Stream {
    carry: Vec<u8>,
}

impl Utf8Stream {
    /// The text of `bytes`, holding back an incomplete trailing character.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
        let mut joined = std::mem::take(&mut self.carry);
        joined.extend_from_slice(bytes);
        if let Some(cut) = incomplete_tail(&joined) {
            self.carry = joined.split_off(cut);
        }
        to_utf8(&joined)
    }

    /// The stream ended: whatever was held back is decoded as it is.
    pub(crate) fn finish(&mut self) -> String {
        to_utf8(&std::mem::take(&mut self.carry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_windows_1252() {
        assert_eq!(to_utf8("\u{1b}[31m✓ é\r".as_bytes()), "\u{1b}[31m✓ é\r");
        assert_eq!(
            to_utf8(b"caf\xe9 \x93q\x94 \x80 \x81\x9f\xff \xe2\x9c\x93"),
            "café “q” € \u{81}Ÿÿ ✓"
        );
    }

    #[test]
    fn a_stream_reassembles_characters_cut_between_chunks() {
        let text = "a ✓ é 😀 b".as_bytes();
        for cut in 0..=text.len() {
            let mut stream = Utf8Stream::default();
            let mut out = stream.push(&text[..cut]);
            out += &stream.push(&text[cut..]);
            out += &stream.finish();
            assert_eq!(out, "a ✓ é 😀 b", "cut at {cut}");
        }
        // A code page byte at a chunk end is decoded once the next chunk shows it is not UTF-8,
        // or when the stream ends.
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.push(b"caf\xe9"), "caf");
        assert_eq!(stream.push(b" ok"), "é ok");
        assert_eq!(stream.push(b"caf\xe9"), "caf");
        assert_eq!(stream.finish(), "é");
    }
}
