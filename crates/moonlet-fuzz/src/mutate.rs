//! Changes to an input: bytes, and pieces of Lua that often matter.

use crate::rng::Rng;

/// Pieces worth inserting into source: keywords, operators, numbers and
/// strings at the edges.
const DICT: &[&str] = &[
    "local ",
    "function",
    "end",
    "return ",
    "if ",
    "then",
    "else",
    "elseif",
    "while ",
    "do ",
    "for ",
    "in ",
    "repeat",
    "until ",
    "break",
    "goto ",
    "::l::",
    "nil",
    "true",
    "false",
    "and ",
    "or ",
    "not ",
    "...",
    "..",
    "//",
    ">>",
    "<<",
    "~=",
    "==",
    "<=",
    ">=",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    "[[",
    "]]",
    "[=[",
    "--[[",
    "]]",
    "\"",
    "'",
    "\\",
    ";",
    ",",
    ".",
    ":",
    "#",
    "^",
    "%",
    "&",
    "|",
    "~",
    "<close>",
    "<const>",
    "0x7fffffffffffffff",
    "0x8000000000000000",
    "9223372036854775807",
    "-9223372036854775808",
    "1e308",
    "1e-400",
    "0x1p-1074",
    "0.0",
    "-0.0",
    "2^63",
    "math.mininteger",
    "math.huge",
    "\\u{7FFFFFFF}",
    "\\z",
    "\\x",
    "\\ddd",
    "\\999",
    "%",
    "%b",
    "%f[",
    "%1",
    "string.rep('x', 1e8)",
    "setmetatable({}, {__index = function(t, k) return t[k] end})",
    "coroutine.wrap",
    "coroutine.yield()",
    "collectgarbage()",
    "error()",
    "pcall(",
    "load(",
    "select('#', ...)",
    "string.format('%99.99f', 1e308)",
    "table.unpack({}, 1, 1e7)",
    "(function(...) end)",
    "\n",
    " ",
    "\0",
    "\u{ff}",
];

pub fn mutate(rng: &mut Rng, input: &mut Vec<u8>, corpus: &[Vec<u8>], max_len: usize) {
    for _ in 0..1 + rng.below(4) {
        let len = input.len();
        match rng.below(10) {
            0 if len > 0 => {
                let i = rng.below(len);
                input[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                input[i] = rng.next() as u8;
            }
            2 if len > 0 => {
                let i = rng.below(len);
                let n = 1 + rng.below(16.min(len - i));
                input.drain(i..i + n);
            }
            3 if len > 0 => {
                // Repeat a piece.
                let i = rng.below(len);
                let n = 1 + rng.below(32.min(len - i));
                let piece: Vec<u8> = input[i..i + n].to_vec();
                let at = rng.below(len + 1);
                input.splice(at..at, piece);
            }
            4 if !corpus.is_empty() => {
                // Splice in a piece of another input.
                let other = rng.pick(corpus);
                if !other.is_empty() {
                    let i = rng.below(other.len());
                    let n = 1 + rng.below(256.min(other.len() - i));
                    let at = rng.below(len + 1);
                    input.splice(at..at, other[i..i + n].iter().copied());
                }
            }
            5 if len > 0 => {
                // Replace a number with another.
                let i = rng.below(len);
                if let Some(start) = (i..len).find(|&j| input[j].is_ascii_digit()) {
                    let end = (start..len)
                        .find(|&j| !input[j].is_ascii_alphanumeric() && input[j] != b'.')
                        .unwrap_or(len);
                    let with = rng.pick(&[
                        "0",
                        "1",
                        "-1",
                        "255",
                        "256",
                        "65536",
                        "2147483648",
                        "9223372036854775807",
                        "1e308",
                        "0.5",
                        "100000000",
                    ]);
                    input.splice(start..end, with.bytes());
                }
            }
            _ => {
                let piece = rng.pick(DICT);
                let at = rng.below(len + 1);
                input.splice(at..at, piece.bytes());
            }
        }
    }
    input.truncate(max_len);
}
