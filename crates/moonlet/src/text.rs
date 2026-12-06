//! Lua strings are bytes, and error messages quote them (names, chunk
//! names, tokens), but the engine builds messages as Rust strings. So a
//! message keeps each byte that is not UTF-8 as a character it will not
//! otherwise contain, U+10FF80 to U+10FFFF (private use), and gets the byte
//! back when it becomes a Lua string, as C Lua's messages have it. For the
//! host, `for_host` makes them U+FFFD.

/// The bytes as message text, losing nothing.
pub(crate) fn lossless(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let escape = |out: &mut String, b: u8| {
        out.push(char::from_u32(0x10_FF00 + u32::from(b)).unwrap_or('\u{FFFD}'));
    };
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if is_byte(c) {
                // Valid, but one of the escapes: escaped byte by byte.
                let mut buf = [0u8; 4];
                for &b in c.encode_utf8(&mut buf).as_bytes() {
                    escape(&mut out, b);
                }
            } else {
                out.push(c);
            }
        }
        for &b in chunk.invalid() {
            escape(&mut out, b);
        }
    }
    out
}

/// A name as C Lua's messages quote it: with `%s`, so up to its first
/// zero byte.
pub(crate) fn name(bytes: &[u8]) -> String {
    lossless(bytes.split(|&b| b == 0).next().unwrap_or(&[]))
}

/// Message text back to the bytes it came from.
pub(crate) fn to_bytes(text: &str) -> std::borrow::Cow<'_, [u8]> {
    if !text.chars().any(is_byte) {
        return std::borrow::Cow::Borrowed(text.as_bytes());
    }
    let mut out = Vec::with_capacity(text.len());
    let mut buf = [0u8; 4];
    for c in text.chars() {
        if is_byte(c) {
            out.push((u32::from(c) - 0x10_FF00) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Message text for the host: such bytes as U+FFFD.
pub(crate) fn for_host(text: String) -> String {
    if text.chars().any(is_byte) {
        String::from_utf8_lossy(&to_bytes(&text)).into_owned()
    } else {
        text
    }
}

fn is_byte(c: char) -> bool {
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
