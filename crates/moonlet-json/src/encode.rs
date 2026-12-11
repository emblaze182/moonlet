//! Lua values to JSON text, as lua-cjson writes them: how it tells arrays
//! from objects, its escapes, its numbers, its settings and its messages.
//! No recursion: the tables being written are a stack.
//!
//! lua-cjson walks a table twice, once to classify it and once to write
//! it. Here a table is written as an array while its pairs come with the
//! keys 1, 2, 3..., and is classified only if they stop doing so: a proper
//! array is walked once. lua-cjson's order shows, though: it classifies a
//! table before it writes anything in it, so a table's own error comes
//! before any error inside it, and a `__len` inside it does not run. So
//! before an error is raised and before Lua code runs, the tables still
//! walked by their pairs are classified first (`Encoder::settle`).
//!
//! With an indent, the text is written without one first and then laid
//! out again (`Encoder::laid_out`), so that writing without one, the usual
//! case, pays nothing for it per element.

use crate::{EncodeSettings, Fail, HANDLE_ROOT, Invalid, STRING_COPY, Shared, Weight};
use moonlet::number::format_g;
use moonlet::{Buffer, Error, FromLua, Lua, MultiValue, Table, TablePairs, Value};

/// A value to write, with its key when it goes in an object.
type Item = (Option<Value>, Value);

/// A table being written.
struct Frame {
    table: Table,
    /// Where its text starts, to write it again as an object.
    start: usize,
    /// Nothing written in it yet, not even its bracket.
    empty: bool,
    /// An element was left out. With an indent, lua-cjson closes a table
    /// that has elements on a line of its own, even when it wrote none.
    skipped: bool,
    walk: Walk,
}

/// How a table is walked.
enum Walk {
    /// Not classified: its keys have come 1, 2, 3... so far, and their
    /// values were written as an array's. `next` is the key due next.
    Pairs {
        pairs: TablePairs<Value, Value>,
        next: i64,
    },
    /// An array, by index from `next` to `last`; through `__index` when
    /// `meta`.
    Index { next: i64, last: i64, meta: bool },
    /// An object, in the table's order.
    Object { pairs: TablePairs<Value, Value> },
    /// An object in the byte order of its keys' texts; `bytes` counted for
    /// the keys.
    Sorted {
        keys: Vec<(Vec<u8>, Value)>,
        next: usize,
        bytes: usize,
    },
}

impl Walk {
    /// By index up to `last`, kept below the largest integer so that the
    /// index after it exists: no text gets that long.
    fn index(next: i64, last: i64, meta: bool) -> Walk {
        Walk::Index {
            next,
            last: last.min(i64::MAX - 1),
            meta,
        }
    }

    fn object(&self) -> bool {
        matches!(self, Walk::Object { .. } | Walk::Sorted { .. })
    }
}

/// What lua-cjson makes of a table by its keys.
#[derive(Clone, Copy)]
enum Class {
    /// An array up to this index.
    Array(i64),
    Object,
    /// Too sparse an array for the settings.
    Sparse,
}

/// Bytes counted for each table being written: its frame, its handle, and
/// the last key its pairs gave.
const FRAME_BYTES: usize = size_of::<Frame>() + HANDLE_ROOT + STRING_COPY;

/// Bytes of the stack and of sorted keys left out of the count: a shallow
/// text's. Counting them takes a buffer of that size, which costs more than
/// writing a small text. With `RUN`, a call leaves 5 KB uncounted at most;
/// an `encode` runs inside another only through a host call into Lua, and
/// the engine allows 200 of those nested, so about 1 MB at most in all.
const UNCOUNTED: usize = 4096;

/// Bytes counted for each key of a sorted object: a string key's copy, or a
/// number key's text, 48 bytes at most either way.
const KEY_BYTES: usize = size_of::<(Vec<u8>, Value)>() + STRING_COPY;

/// Bytes written before they go to a counted buffer in one push: a push
/// counts memory and steps, and costs more than a `Vec`'s write. A text no
/// longer is made a string from the `Vec` itself.
const RUN: usize = 1024;

/// Steps are charged for each run of this many values.
const VALUES_PER_CHARGE: u64 = 1024;

const SPARSE: &str = "Cannot serialise table: excessively sparse array";

/// The JSON text of `value`; with an `indent`, on several lines.
pub(crate) fn encode(
    lua: &Lua,
    value: Value,
    settings: &EncodeSettings,
    indent: &[u8],
    shared: &Shared,
) -> Result<moonlet::String, Fail> {
    let mut e = Encoder {
        lua,
        settings,
        shared,
        out: lua.create_buffer()?,
        stack: Vec::new(),
        weight: Weight::new(lua)?,
        held: 0,
        sorted: 0,
        settled: 0,
        known: Vec::new(),
        values: 0,
        pending: Vec::with_capacity(RUN),
    };
    let mut item = Some((None, value));
    loop {
        let done = match item.take() {
            Some((key, value)) => e.put(key, value),
            None if e.stack.is_empty() => break,
            None => e.advance().map(|next| item = next),
        };
        if let Err(f) = done {
            // An error of lua-cjson's own comes after the tables around it
            // are classified; when one is written again instead, the walk
            // meets its first error anew.
            if matches!(f, Fail::Lua(_)) || !e.settle()? {
                return Err(f);
            }
        }
    }
    lua.charge_steps(e.values % VALUES_PER_CHARGE)?;
    if !indent.is_empty() {
        return e.laid_out(indent);
    }
    if e.out.is_empty() {
        return Ok(lua.create_string(&e.pending)?);
    }
    e.flush(&[])?;
    Ok(e.out.take_string()?)
}

struct Encoder<'a> {
    lua: &'a Lua,
    settings: &'a EncodeSettings,
    shared: &'a Shared,
    /// The text before `pending`'s, once it passes `RUN` bytes.
    out: Buffer,
    stack: Vec<Frame>,
    weight: Weight,
    /// Bytes counted in `weight`.
    held: usize,
    /// Bytes of the sorted keys of the tables on the stack.
    sorted: usize,
    /// The frames below this height are classified.
    settled: usize,
    /// Tables classified by `settle` inside one it writes again, so that
    /// they are not classified, and written again, once for each table
    /// around them; at their height in the stack. The new walk reopens each
    /// at that height, through the same parents, and one comparison finds
    /// it; a table met first elsewhere is walked by its pairs, as any other.
    /// Emptied before Lua code runs, which may change them. Its handles are
    /// within the weight of the frames they had.
    known: Vec<Option<(Table, Class)>>,
    /// Values visited, for the steps.
    values: u64,
    /// The text written after `out`'s, `RUN` bytes at most, outside the
    /// memory count.
    pending: Vec<u8>,
}

impl Encoder<'_> {
    /// Writes a value in the table on top, or as the whole text.
    fn put(&mut self, key: Option<Value>, value: Value) -> Result<(), Fail> {
        self.visit()?;
        let mark = self.len();
        let was_empty = self.stack.last().is_some_and(|f| f.empty);
        self.separator()?;
        // lua-cjson checks the key before anything of the value.
        if let Some(k) = &key {
            self.key(k)?;
        }
        let supported = match &value {
            Value::Function(f) => *f == self.shared.null || *f == self.shared.empty_array,
            Value::Thread(_) => false,
            _ => true,
        };
        if !supported {
            if !self.settings.encode_skip_unsupported_value_types {
                return Err(Fail::Text(format!(
                    "Cannot serialise {}: type not supported",
                    value.type_name()
                )));
            }
            self.truncate(mark);
            if let Some(f) = self.stack.last_mut() {
                f.empty = was_empty;
                f.skipped = true;
            }
            return Ok(());
        }
        match value {
            Value::Table(t) => self.open(t)?,
            Value::Nil => self.write(b"null")?,
            Value::Boolean(b) => self.write(if b { b"true" } else { b"false" })?,
            Value::Integer(i) => self.write(integer_text(i, &mut [0; 20]))?,
            Value::Number(f) => {
                let text = self.number_text(f)?;
                self.write(text.as_bytes())?;
            }
            Value::String(s) => self.string(s.as_bytes())?,
            Value::Function(f) if f == self.shared.empty_array => self.write(b"[]")?,
            _ => self.write(b"null")?,
        }
        Ok(())
    }

    /// Before an element: the bracket that opens its table, or a comma.
    fn separator(&mut self) -> Result<(), Fail> {
        let Some(top) = self.stack.last_mut() else {
            return Ok(());
        };
        let mark: &[u8] = match (top.empty, top.walk.object()) {
            (false, _) => b",",
            (true, true) => b"{",
            (true, false) => b"[",
        };
        top.empty = false;
        self.write(mark)
    }

    /// The text written, laid out again with `indent` as lua-cjson lays
    /// it out: each element and each closing bracket of a table with
    /// elements on a line of its own, a space after each colon, empty
    /// tables as they are.
    fn laid_out(&mut self, indent: &[u8]) -> Result<moonlet::String, Fail> {
        // The text without an indent stays counted while it is laid out.
        self.flush(&[])?;
        let compact = std::mem::replace(&mut self.out, self.lua.create_buffer()?);
        let mut depth = 0;
        let mut rest = compact.as_bytes();
        while let [b, after @ ..] = rest {
            rest = after;
            match (*b, rest) {
                (b'"', _) => {
                    // To the closing quote: one after a backslash is escaped.
                    let mut escaped = false;
                    let end = rest.iter().position(|&c| {
                        let closing = c == b'"' && !escaped;
                        escaped = c == b'\\' && !escaped;
                        closing
                    });
                    let end = end.map_or(rest.len(), |at| at + 1);
                    self.write(b"\"")?;
                    self.write(&rest[..end])?;
                    rest = &rest[end..];
                }
                (b'[' | b'{', [close @ (b']' | b'}'), after @ ..]) => {
                    self.write(&[*b, *close])?;
                    rest = after;
                }
                (b'[' | b'{', [b' ', close, after @ ..]) => {
                    self.indented(&[*b], depth, &[*close], indent)?;
                    rest = after;
                }
                (b'[' | b'{', _) => {
                    depth += 1;
                    self.indented(&[*b], depth, b"", indent)?;
                }
                (b']' | b'}', _) => {
                    depth = depth.saturating_sub(1);
                    self.indented(b"", depth, &[*b], indent)?;
                }
                (b',', _) => self.indented(b",", depth, b"", indent)?,
                (b':', _) => self.write(b": ")?,
                _ => self.write(&[*b])?,
            }
        }
        self.flush(&[])?;
        Ok(self.out.take_string()?)
    }

    /// `before`, a new line indented `depth` times, and `after`.
    fn indented(
        &mut self,
        before: &[u8],
        depth: usize,
        after: &[u8],
        indent: &[u8],
    ) -> Result<(), Fail> {
        self.write(before)?;
        self.write(b"\n")?;
        for _ in 0..depth {
            self.write(indent)?;
        }
        self.write(after)
    }

    /// An object's key and its colon.
    fn key(&mut self, k: &Value) -> Result<(), Fail> {
        match k {
            Value::String(s) => self.string(s.as_bytes())?,
            Value::Integer(i) => {
                self.write(b"\"")?;
                self.write(integer_text(*i, &mut [0; 20]))?;
                self.write(b"\"")?;
            }
            Value::Number(f) => {
                let text = self.number_text(*f)?;
                self.write(b"\"")?;
                self.write(text.as_bytes())?;
                self.write(b"\"")?;
            }
            other => {
                return Err(Fail::Text(format!(
                    "Cannot serialise {}: table key must be a number or string",
                    self.type_name(other)
                )));
            }
        }
        self.write(b":")
    }

    /// A table's type as lua-cjson names it in its messages: `null` and
    /// `empty_array` are light userdata there, functions here.
    fn type_name(&self, v: &Value) -> &'static str {
        match v {
            Value::Function(f) if *f == self.shared.null || *f == self.shared.empty_array => {
                "userdata"
            }
            v => v.type_name(),
        }
    }

    /// Starts writing a table: lua-cjson's depth limit, then how its
    /// metatable says to write it.
    fn open(&mut self, table: Table) -> Result<(), Fail> {
        if self.stack.len() >= self.settings.encode_max_depth {
            return Err(Fail::Text(format!(
                "Cannot serialise, excessive nesting ({})",
                self.stack.len() + 1
            )));
        }
        let walk = match table.metatable()? {
            None => self.by_keys(&table)?,
            Some(mt) => {
                let len: Value = mt.raw_get("__len")?;
                if mt == self.shared.array_mt {
                    // `#t` as Lua takes it, raw without `__len`; the
                    // elements raw.
                    let last = if len.is_nil() {
                        table.raw_len() as i64
                    } else {
                        if self.settle()? {
                            return Ok(());
                        }
                        let n = call_len(self.lua, &len, &table, true)?;
                        i64::from_lua(n, self.lua)
                            .map_err(|_| Fail::Text("object length is not an integer".into()))?
                    };
                    Walk::index(1, last, false)
                } else if !len.is_nil() {
                    // A proxy: `__len` called with the table alone, its
                    // answer read as a number and cut toward zero; the
                    // elements through `__index`; no sparse check.
                    if self.settle()? {
                        return Ok(());
                    }
                    let last = match call_len(self.lua, &len, &table, false)? {
                        Value::Integer(i) => i,
                        n => f64::from_lua(n, self.lua).map_or(0, |f| f as i64),
                    };
                    Walk::index(1, last, true)
                } else if mt == self.shared.empty_array_mt {
                    // Classified as a plain table is: an array read through
                    // `__index`; what would be an object, or a sparse array
                    // converted, the elements up to the raw border, raw.
                    match self.classify(&table)? {
                        Class::Array(last) => Walk::index(1, last, true),
                        Class::Object => Walk::index(1, table.raw_len() as i64, false),
                        Class::Sparse => return Err(Fail::Text(SPARSE.into())),
                    }
                } else {
                    self.by_keys(&table)?
                }
            }
        };
        let sort = self.settings.encode_sort_keys && walk.object();
        self.stack.push(Frame {
            table,
            start: self.len(),
            empty: true,
            skipped: false,
            walk,
        });
        self.weigh(0)?;
        if sort {
            self.sort(self.stack.len() - 1)?;
        }
        Ok(())
    }

    /// How a table without a metatable lua-cjson heeds is walked: by its
    /// pairs, unless `settle` classified it already. Inlined: left to the
    /// compiler, it was not, and each table cost 17 instructions more.
    #[inline]
    fn by_keys(&self, table: &Table) -> Result<Walk, Fail> {
        let known = self.known.get(self.stack.len()).and_then(Option::as_ref);
        let class = known.filter(|(t, _)| t == table).map(|&(_, class)| class);
        Ok(match class {
            None => Walk::Pairs {
                pairs: table.pairs(),
                next: 1,
            },
            Some(Class::Array(last)) => Walk::index(1, last, false),
            Some(Class::Object) => Walk::Object {
                pairs: table.pairs(),
            },
            Some(Class::Sparse) => return Err(Fail::Text(SPARSE.into())),
        })
    }

    /// The next element of the table on top, or None when there is none to
    /// write now: the table was closed, or is walked another way.
    fn advance(&mut self) -> Result<Option<Item>, Fail> {
        let at = self.stack.len() - 1;
        let frame = &mut self.stack[at];
        match &mut frame.walk {
            Walk::Pairs { pairs, next } => {
                let Some(pair) = pairs.next() else {
                    self.close()?;
                    return Ok(None);
                };
                let (k, v) = pair?;
                if matches!(k, Value::Integer(i) if i == *next) {
                    *next += 1;
                    return Ok(Some((None, v)));
                }
                if *next == 1 && !is_index(&k) {
                    // A first key that is no index: an object, written in
                    // the same walk unless its keys are to be sorted.
                    if self.settings.encode_sort_keys {
                        self.restart(at)?;
                        return Ok(None);
                    }
                    let placeholder = Walk::index(1, 0, false);
                    if let Walk::Pairs { pairs, .. } =
                        std::mem::replace(&mut frame.walk, placeholder)
                    {
                        frame.walk = Walk::Object { pairs };
                    }
                    return Ok(Some((Some(k), v)));
                }
                // The keys stopped coming in order: classified now. No
                // Lua code has run inside this table, nor any error.
                let table = self.stack[at].table.clone();
                match self.classify(&table)? {
                    Class::Array(last) => self.go_by_index(at, last),
                    Class::Object => self.restart(at)?,
                    Class::Sparse => return Err(Fail::Text(SPARSE.into())),
                }
                Ok(None)
            }
            Walk::Index { next, last, meta } => {
                if *next > *last {
                    self.close()?;
                    return Ok(None);
                }
                let (i, meta) = (*next, *meta);
                *next += 1;
                let table = frame.table.clone();
                let v = if meta {
                    if self.settle()? {
                        return Ok(None);
                    }
                    table.get(i)?
                } else {
                    table.raw_get(i)?
                };
                Ok(Some((None, v)))
            }
            Walk::Object { pairs } => match pairs.next() {
                Some(pair) => {
                    let (k, v) = pair?;
                    Ok(Some((Some(k), v)))
                }
                None => {
                    self.close()?;
                    Ok(None)
                }
            },
            Walk::Sorted { keys, next, .. } => {
                let Some((_, k)) = keys.get(*next) else {
                    self.close()?;
                    return Ok(None);
                };
                let k = k.clone();
                *next += 1;
                let v = frame.table.raw_get(k.clone())?;
                Ok(Some((Some(k), v)))
            }
        }
    }

    /// Ends the table on top.
    fn close(&mut self) -> Result<(), Fail> {
        let Some(f) = self.pop() else {
            return Ok(());
        };
        let text: &[u8] = match (f.empty, &f.walk) {
            (false, w) if w.object() => b"}",
            (false, _) => b"]",
            // Its elements all left out: `laid_out` keeps its brackets on
            // two lines. Marked by a space, the only one outside strings.
            (true, w) if f.skipped && self.settings.encode_indent && w.object() => b"{ }",
            (true, _) if f.skipped && self.settings.encode_indent => b"[ ]",
            (true, w) if w.object() => b"{}",
            // A table without a single pair.
            (true, Walk::Pairs { next: 1, .. }) if self.settings.encode_empty_table_as_object => {
                b"{}"
            }
            (true, _) => b"[]",
        };
        self.write(text)
    }

    fn pop(&mut self) -> Option<Frame> {
        let f = self.stack.pop()?;
        self.settled = self.settled.min(self.stack.len());
        if let Walk::Sorted { bytes, .. } = f.walk {
            self.sorted -= bytes;
        }
        Some(f)
    }

    /// lua-cjson classifies a table before it writes anything in it. Done
    /// here before an error is raised and before Lua code runs: each table
    /// still walked by its pairs is classified, the outermost first, and
    /// the first that cannot be written gives its error. An array goes on
    /// by index from where its walk stopped. The first object is written
    /// again from its start, the tables inside it dropped and their classes
    /// kept for the new walk; then true, and what was to happen next did
    /// not.
    fn settle(&mut self) -> Result<bool, Fail> {
        self.known.clear();
        let mut object = None;
        for at in self.settled..self.stack.len() {
            if !matches!(self.stack[at].walk, Walk::Pairs { .. }) {
                continue;
            }
            let table = self.stack[at].table.clone();
            match (object, self.classify(&table)?) {
                (Some(_), class) => {
                    self.known.resize(at, None);
                    self.known.push(Some((table, class)));
                }
                (None, Class::Array(last)) => self.go_by_index(at, last),
                (None, Class::Object) => object = Some(at),
                (None, Class::Sparse) => return Err(Fail::Text(SPARSE.into())),
            }
        }
        if let Some(at) = object {
            self.restart(at)?;
        }
        self.settled = self.stack.len();
        Ok(object.is_some())
    }

    /// A table walked by its pairs goes on by index, from the key due next.
    fn go_by_index(&mut self, at: usize, last: i64) {
        if let Walk::Pairs { next, .. } = self.stack[at].walk {
            self.stack[at].walk = Walk::index(next, last, false);
        }
    }

    /// Writes the table at `at` again from its start, as an object; the
    /// tables inside it are dropped.
    fn restart(&mut self, at: usize) -> Result<(), Fail> {
        while self.stack.len() > at + 1 {
            self.pop();
        }
        self.truncate(self.stack[at].start);
        let f = &mut self.stack[at];
        f.empty = true;
        f.skipped = false;
        f.walk = Walk::Object {
            pairs: f.table.pairs(),
        };
        if self.settings.encode_sort_keys {
            self.sort(at)?;
        }
        Ok(())
    }

    /// What lua-cjson makes of a table by its keys: an array up to its
    /// largest index when every key is an index, else an object. An array
    /// too sparse for the settings is an error, or with `convert` an
    /// object.
    fn classify(&mut self, table: &Table) -> Result<Class, Fail> {
        let (mut count, mut last) = (0i64, 0i64);
        for pair in table.pairs::<Value, Value>() {
            let (k, _) = pair?;
            self.visit()?;
            if !is_index(&k) {
                return Ok(Class::Object);
            }
            // A float key that is a whole number is past the integers.
            last = last.max(k.as_integer().unwrap_or(i64::MAX));
            count += 1;
        }
        let s = self.settings;
        let ratio = i128::from(s.encode_sparse_ratio);
        let sparse = ratio > 0
            && last > i64::from(s.encode_sparse_safe)
            && i128::from(last) > i128::from(count) * ratio;
        Ok(match (sparse, s.encode_sparse_convert) {
            (false, _) => Class::Array(last),
            (true, true) => Class::Object,
            (true, false) => Class::Sparse,
        })
    }

    /// Puts the keys of the object at `at` in byte order. lua-cjson reads
    /// them all first, so a bad key comes before anything of the values,
    /// and its message is worded apart. A string key is its own text.
    fn sort(&mut self, at: usize) -> Result<(), Fail> {
        let table = self.stack[at].table.clone();
        let mut keys: Vec<(Vec<u8>, Value)> = Vec::new();
        for pair in table.pairs::<Value, Value>() {
            let (k, _) = pair?;
            self.visit()?;
            let text = match &k {
                Value::String(_) => Vec::new(),
                Value::Integer(i) => integer_text(*i, &mut [0; 20]).to_vec(),
                Value::Number(f) => self.number_text(*f)?.into_bytes(),
                other => {
                    return Err(Fail::Text(format!(
                        "Cannot serialise {}: table key must be number or string",
                        self.type_name(other)
                    )));
                }
            };
            let capacity = keys.capacity();
            keys.push((text, k));
            if keys.capacity() != capacity {
                self.weigh(keys.capacity() * KEY_BYTES)?;
            }
        }
        keys.sort_by(|a, b| sort_text(a).cmp(sort_text(b)));
        let bytes = keys.capacity() * KEY_BYTES;
        self.sorted += bytes;
        self.stack[at].walk = Walk::Sorted {
            keys,
            next: 0,
            bytes,
        };
        Ok(())
    }

    /// Counts what is held outside the engine: the frames, the keys of
    /// sorted objects, and `more`.
    fn weigh(&mut self, more: usize) -> Result<(), Fail> {
        let bytes = self.stack.capacity() * FRAME_BYTES + self.sorted + more;
        let bytes = bytes.saturating_sub(UNCOUNTED);
        if bytes > self.held {
            self.weight.hold(bytes)?;
            self.held = bytes;
        }
        Ok(())
    }

    /// A step for each run of values visited.
    fn visit(&mut self) -> Result<(), Fail> {
        self.values += 1;
        if self.values.is_multiple_of(VALUES_PER_CHARGE) {
            self.lua.charge_steps(VALUES_PER_CHARGE)?;
        }
        Ok(())
    }

    /// A float as `%.14g` writes it, or NaN and the infinities as
    /// `encode_invalid_numbers` says.
    fn number_text(&self, f: f64) -> Result<String, Fail> {
        if f.is_finite() {
            return Ok(format_g(f, self.settings.encode_number_precision));
        }
        let text = match self.settings.encode_invalid_numbers {
            Invalid::Refuse => {
                return Err(Fail::Text(
                    "Cannot serialise number: must not be NaN or Infinity".into(),
                ));
            }
            Invalid::Null => "null",
            Invalid::Write if f.is_nan() => "NaN",
            Invalid::Write if f > 0.0 => "Infinity",
            Invalid::Write => "-Infinity",
        };
        Ok(text.into())
    }

    /// Adds `bytes` to the text. Inlined, as it runs for every piece.
    #[inline]
    fn write(&mut self, bytes: &[u8]) -> Result<(), Fail> {
        if self.pending.len() + bytes.len() <= RUN {
            self.pending.extend_from_slice(bytes);
            return Ok(());
        }
        self.flush(bytes)
    }

    /// Pushes the pending text to `out`, and `bytes` after it.
    fn flush(&mut self, bytes: &[u8]) -> Result<(), Fail> {
        self.out.push(&self.pending)?;
        self.pending.clear();
        self.out.push(bytes)?;
        Ok(())
    }

    /// The length of the text.
    fn len(&self) -> usize {
        self.out.len() + self.pending.len()
    }

    /// Cuts the text to `len` bytes.
    fn truncate(&mut self, len: usize) {
        match len.checked_sub(self.out.len()) {
            Some(n) => self.pending.truncate(n),
            None => {
                self.out.truncate(len);
                self.pending.clear();
            }
        }
    }

    /// A string in quotes: `"` and `\`, the control bytes and 127 escaped,
    /// and `/` unless the settings say not to; every other byte as it is.
    fn string(&mut self, s: &[u8]) -> Result<(), Fail> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let slash = self.settings.encode_escape_forward_slash;
        self.write(b"\"")?;
        let mut from = 0;
        for (at, &b) in s.iter().enumerate() {
            let e = ESCAPES[usize::from(b)];
            if e == 0 || (b == b'/' && !slash) {
                continue;
            }
            self.write(&s[from..at])?;
            if e == b'u' {
                let (high, low) = (HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]);
                self.write(&[b'\\', b'u', b'0', b'0', high, low])?;
            } else {
                self.write(&[b'\\', e])?;
            }
            from = at + 1;
        }
        self.write(&s[from..])?;
        self.write(b"\"")?;
        Ok(())
    }
}

/// What a byte becomes in a string: 0 itself, `u` a `\u00XX` escape,
/// another letter that letter after a backslash.
const ESCAPES: [u8; 256] = {
    let mut t = [0; 256];
    let mut b = 0;
    while b < 0x20 {
        t[b] = b'u';
        b += 1;
    }
    t[0x08] = b'b';
    t[0x09] = b't';
    t[0x0a] = b'n';
    t[0x0c] = b'f';
    t[0x0d] = b'r';
    t[0x7f] = b'u';
    t[b'"' as usize] = b'"';
    t[b'\\' as usize] = b'\\';
    t[b'/' as usize] = b'/';
    t
};

/// The text a key is sorted by.
fn sort_text((text, k): &(Vec<u8>, Value)) -> &[u8] {
    match k {
        Value::String(s) => s.as_bytes(),
        _ => text,
    }
}

/// An integer's digits, written at the end of `digits`.
fn integer_text(i: i64, digits: &mut [u8; 20]) -> &[u8] {
    let mut at = digits.len();
    let mut u = i.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if i < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    &digits[at..]
}

/// Whether lua-cjson takes a key as an array index: a whole number from 1,
/// infinity included.
fn is_index(k: &Value) -> bool {
    match k {
        Value::Integer(i) => *i >= 1,
        Value::Number(f) => *f >= 1.0 && f.floor() == *f,
        _ => false,
    }
}

/// Links of `__call` followed before a call is taken for a loop, and the
/// values moved per step charged for each, as the engine counts them.
const CALL_CHAIN: usize = 2000;
const VALUES_PER_STEP: usize = 16;

/// Calls a `__len` field as lua-cjson does: with the table, or with it
/// twice where it takes the length as `#t` does. A table is called through
/// its `__call` as Lua calls it, each handler before the arguments, a link
/// at a time; anything else is an error without a position.
fn call_len(lua: &Lua, field: &Value, table: &Table, twice: bool) -> Result<Value, Fail> {
    let t = Value::Table(table.clone());
    let mut args = vec![t.clone()];
    if twice {
        args.push(t);
    }
    let mut callee = field.clone();
    for _ in 0..CALL_CHAIN {
        let handler = match &callee {
            Value::Function(f) => return Ok(f.call::<Value>(MultiValue::from_vec(args))?),
            Value::Table(c) => match c.metatable()? {
                Some(mt) => mt.raw_get("__call")?,
                None => Value::Nil,
            },
            _ => Value::Nil,
        };
        if handler.is_nil() {
            return Err(Fail::Lua(Error::RuntimeError(format!(
                "attempt to call a {} value",
                callee.type_name()
            ))));
        }
        lua.charge_steps(1 + (args.len() / VALUES_PER_STEP) as u64)?;
        args.insert(0, callee);
        callee = handler;
    }
    Err(Fail::Lua(Error::RuntimeError(
        "'__call' chain too long; possible loop".into(),
    )))
}

#[cfg(test)]
mod tests {
    use super::encode;
    use crate::{EncodeSettings, Fail, Invalid, test_shared};
    use moonlet::{Error, Lua, Value};

    /// Each Lua expression encoded with `settings`: the text, or "E" and
    /// the message. Every expected text is lua-cjson's.
    fn check(settings: &EncodeSettings, cases: &[(&str, &str)]) {
        let lua = Lua::new();
        let shared = test_shared(&lua);
        for (expr, want) in cases {
            let v: Value = lua.load(format!("return {expr}")).eval().expect(expr);
            let got = match encode(&lua, v, settings, b"", &shared) {
                Ok(text) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
                Err(Fail::Text(m)) => format!("E {m}"),
                Err(_) => "E other".into(),
            };
            assert_eq!(&got, want, "{expr}");
        }
    }

    const NOT_A_NUMBER: &str = "E Cannot serialise number: must not be NaN or Infinity";
    const SPARSE: &str = "E Cannot serialise table: excessively sparse array";

    #[test]
    fn invalid_numbers_written_or_null() {
        let mut s = EncodeSettings {
            encode_invalid_numbers: Invalid::Write,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[
                (
                    "{0/0, -(0/0), 1/0, -1/0, 1.5}",
                    "[NaN,NaN,Infinity,-Infinity,1.5]",
                ),
                ("{[-1/0] = 2}", r#"{"-Infinity":2}"#),
            ],
        );
        s.encode_sparse_convert = true;
        check(&s, &[("{[1/0] = 2}", r#"{"Infinity":2}"#)]);
        s.encode_invalid_numbers = Invalid::Null;
        check(
            &s,
            &[
                ("{0/0, -(0/0), 1/0, -1/0, 1.5}", "[null,null,null,null,1.5]"),
                ("{[-1/0] = 2}", r#"{"null":2}"#),
            ],
        );
        s.encode_invalid_numbers = Invalid::Refuse;
        check(&s, &[("{[1/0] = 2}", NOT_A_NUMBER)]);
    }

    #[test]
    fn unsupported_values_skipped() {
        let mut s = EncodeSettings {
            encode_skip_unsupported_value_types: true,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[
                ("print", ""),
                ("{1, print, 2}", "[1,2]"),
                ("{1, print}", "[1]"),
                ("{print, 1}", "[1]"),
                ("{print, print}", "[]"),
                ("{coroutine.create(print), 1}", "[1]"),
                ("{a = print}", "{}"),
                ("{{print}}", "[[]]"),
                (
                    "{[print] = 1}",
                    "E Cannot serialise function: table key must be a number or string",
                ),
                ("{print, [100] = 1}", SPARSE),
                (
                    "setmetatable({}, {__len = function () return 2 end, \
                     __index = function (_, i) return i == 1 and print or i end})",
                    "[2]",
                ),
                (
                    "(function () local d = {} for _ = 1, 1000 do d = {d} end return {d, print} end)()",
                    "E Cannot serialise, excessive nesting (1001)",
                ),
            ],
        );
        s.encode_sort_keys = true;
        check(&s, &[("{b = print, a = 1, c = 2}", r#"{"a":1,"c":2}"#)]);
    }

    #[test]
    fn sparse_settings() {
        let mut s = EncodeSettings {
            encode_sparse_convert: true,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[("{[11] = 1}", r#"{"11":1}"#), ("{[1/0] = 2}", NOT_A_NUMBER)],
        );
        s.encode_sparse_convert = false;
        s.encode_sparse_ratio = 0;
        let thirty = format!("[{}1]", "null,".repeat(29));
        check(&s, &[("{[30] = 1}", &thirty)]);
        s.encode_sparse_ratio = 2;
        s.encode_sparse_safe = 0;
        check(&s, &[("{[3] = 1}", SPARSE)]);
        s.encode_sparse_ratio = 1;
        check(&s, &[("{1, nil, 3}", SPARSE)]);
    }

    #[test]
    fn empty_tables_slashes_precision_depth() {
        let s = EncodeSettings {
            encode_empty_table_as_object: false,
            encode_escape_forward_slash: false,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[
                ("{{}, {a = {}}}", r#"[[],{"a":[]}]"#),
                ("{}", "[]"),
                ("'a/b'", r#""a/b""#),
            ],
        );
        let s = EncodeSettings {
            encode_max_depth: 2,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[
                ("{{1}}", "[[1]]"),
                ("{{{1}}}", "E Cannot serialise, excessive nesting (3)"),
            ],
        );
        let numbers = "{0.1, 1/3, 100.0, 123456789, 2^63}";
        for (precision, want) in [
            (1, "[0.1,0.3,1e+02,123456789,9e+18]"),
            (
                16,
                "[0.1,0.3333333333333333,100,123456789,9.223372036854776e+18]",
            ),
        ] {
            let s = EncodeSettings {
                encode_number_precision: precision,
                ..EncodeSettings::default()
            };
            check(&s, &[(numbers, want)]);
        }
    }

    /// A table with `empty_array_mt` is classified by its keys as a plain
    /// table is. An array is read to its last index through `__index`; what
    /// would be an object, or a sparse array converted, is the elements up
    /// to the raw border, read raw; a sparse array not converted is an
    /// error. Every expected text is lua-cjson's.
    #[test]
    fn empty_array_mt_by_keys() {
        let lua = Lua::new();
        let shared = test_shared(&lua);
        lua.globals().set("E", &shared.empty_array_mt).expect("E");
        let convert = EncodeSettings {
            encode_sparse_convert: true,
            ..EncodeSettings::default()
        };
        let cases = [
            ("setmetatable({}, E)", "[]"),
            ("setmetatable({k = 1}, E)", "[]"),
            ("setmetatable({[2] = 5, k = 1}, E)", "[]"),
            ("setmetatable({1, 2, 3, k = 1}, E)", "[1,2,3]"),
            ("setmetatable({1, 2, 3, [true] = 0}, E)", "[1,2,3]"),
            ("setmetatable({[1] = 1, [20] = 2}, E)", "[1]"),
            ("setmetatable({1, nil, 3}, E)", "[1,\"i2\",3]"),
            (
                "(function () local t = setmetatable({1, 2, 3, k = 1}, E) t[2] = nil return t end)()",
                "[1,null,3]",
            ),
        ];
        lua.load("E.__index = function (_, k) return 'i' .. k end")
            .exec()
            .expect("__index");
        for (expr, want) in cases {
            let v: Value = lua.load(format!("return {expr}")).eval().expect(expr);
            let got = match encode(&lua, v, &convert, b"", &shared) {
                Ok(text) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
                Err(Fail::Text(m)) => format!("E {m}"),
                Err(_) => "E other".into(),
            };
            assert_eq!(got, want, "{expr}");
        }
        let v: Value = lua
            .load("return setmetatable({[1] = 1, [20] = 2}, E)")
            .eval()
            .expect("sparse");
        let r = encode(&lua, v, &EncodeSettings::default(), b"", &shared);
        assert!(matches!(r, Err(Fail::Text(m)) if m == super::SPARSE));
    }

    #[test]
    fn sorted_keys() {
        let s = EncodeSettings {
            encode_sort_keys: true,
            ..EncodeSettings::default()
        };
        check(
            &s,
            &[
                (
                    "{[10] = 1, [2] = 2, a = 4, [1.5] = 5, B = 6, [-1] = 7}",
                    r#"{"-1":7,"1.5":5,"10":1,"2":2,"B":6,"a":4}"#,
                ),
                (
                    "{['a\\0b'] = 1, ['a\\0a'] = 2, a = 3}",
                    r#"{"a":3,"a\u0000a":2,"a\u0000b":1}"#,
                ),
                ("{3, 2, 1}", "[3,2,1]"),
                (
                    "{b = {d = 1, c = 2}, a = 0}",
                    r#"{"a":0,"b":{"c":2,"d":1}}"#,
                ),
                (
                    "{a = print, [true] = 1}",
                    "E Cannot serialise boolean: table key must be number or string",
                ),
                (
                    "{a = print, b = 1}",
                    "E Cannot serialise function: type not supported",
                ),
                ("{b = 0/0, a = 1}", NOT_A_NUMBER),
                ("{[-1/0] = 1, a = 1}", NOT_A_NUMBER),
            ],
        );
    }

    /// The frames of deep nesting count against the memory limit, when
    /// the depth limit lets them grow.
    #[test]
    fn the_stack_counts_against_the_memory_limit() {
        let lua = Lua::new();
        let deep: Value = lua
            .load("local d = {} for _ = 1, 100000 do d = {d} end return d")
            .eval()
            .expect("deep");
        lua.set_memory_limit(lua.used_memory() + (1 << 20))
            .expect("limit");
        let settings = EncodeSettings {
            encode_max_depth: usize::MAX,
            ..EncodeSettings::default()
        };
        let shared = test_shared(&lua);
        let r = encode(&lua, deep, &settings, b"", &shared);
        assert!(matches!(r, Err(Fail::Lua(Error::MemoryError(_)))));
    }
}
