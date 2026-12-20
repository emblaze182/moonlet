//! Lua strings are bytes, and error messages quote them (names, chunk
//! names, tokens), but the engine builds messages as Rust strings. So a
//! message keeps each byte that is not UTF-8 as a character it will not
//! otherwise contain, U+10FF80 to U+10FFFF (private use), and gets the byte
//! back when it becomes a Lua string, as C Lua's messages have it. For the
//! host, `for_host` makes them U+FFFD.

/// The bytes as message text, losing nothing.
pub(crate) fn lossless(bytes: &[u8]) -> String {
    Quoted(bytes).to_string()
}

/// Quote bytes directly into a message, including names that need escaping.
pub(crate) struct Quoted<'a>(pub &'a [u8]);

impl std::fmt::Display for Quoted<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::fmt::Write;
        let escape = |out: &mut std::fmt::Formatter<'_>, b: u8| {
            out.write_char(
                char::from_u32(0x10_FF00 + u32::from(b)).unwrap_or(char::REPLACEMENT_CHARACTER),
            )
        };
        for chunk in self.0.utf8_chunks() {
            for c in chunk.valid().chars() {
                if is_byte(c) {
                    for &b in c.encode_utf8(&mut [0; 4]).as_bytes() {
                        escape(out, b)?;
                    }
                } else {
                    out.write_char(c)?;
                }
            }
            for &b in chunk.invalid() {
                escape(out, b)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn quoted_name(bytes: &[u8]) -> Quoted<'_> {
    Quoted(bytes.split(|&b| b == 0).next().unwrap_or_default())
}

#[derive(PartialEq)]
pub(crate) struct Lossy<'a>(pub &'a [u8]);

impl std::fmt::Display for Lossy<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for chunk in self.0.utf8_chunks() {
            out.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                out.write_str("�")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn name(bytes: &[u8]) -> String {
    quoted_name(bytes).to_string()
}

/// Message text back to the bytes it came from.
pub(crate) fn to_bytes(text: &str) -> std::borrow::Cow<'_, [u8]> {
    if !text.chars().any(is_byte) {
        return std::borrow::Cow::Borrowed(text.as_bytes());
    }
    let mut out = Vec::with_capacity(text.len());
    decode_into(text, &mut out);
    std::borrow::Cow::Owned(out)
}

pub(crate) fn decode_into(text: &str, out: &mut Vec<u8>) {
    let mut buf = [0u8; 4];
    for c in text.chars() {
        if is_byte(c) {
            out.push((u32::from(c) - 0x10_FF00) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
}

/// Message text for the host: such bytes as U+FFFD.
pub(crate) fn for_host(text: String) -> String {
    if text.chars().any(is_byte) {
        String::from_utf8_lossy(&to_bytes(&text)).into_owned()
    } else {
        text
    }
}

pub(crate) fn is_byte(c: char) -> bool {
    (0x10_FF80..=0x10_FFFF).contains(&u32::from(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_survive_messages() {
        for bytes in [
            &b"plain"[..],
            b"\xff\x80",
            b"a\xc3(b",
            "ñ".as_bytes(),
            b"",
            b"\xf4\x8f\xbf\xbf",
            "\u{10FFFF}\u{10FF80}x".as_bytes(),
        ] {
            let text = format!("x '{}' y", lossless(bytes));
            let mut want = b"x '".to_vec();
            want.extend_from_slice(bytes);
            want.extend_from_slice(b"' y");
            assert_eq!(&*to_bytes(&text), &want[..]);
        }
        assert_eq!(for_host(lossless(b"a\xffb")), "a\u{FFFD}b");
    }
}
