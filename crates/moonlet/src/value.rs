//! Values: 16 bytes, `Copy`; objects are referred to by index into a typed
//! arena of the heap, with a generation that catches stale references in
//! debug builds.

/// A string. Bit 31 of `tag` says whether it is long (not interned); the
/// rest is the generation of its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct StrRef {
    pub idx: u32,
    pub tag: u32,
}

const LONG_BIT: u32 = 1 << 31;

impl StrRef {
    pub(crate) fn new(idx: u32, generation: u32, long: bool) -> Self {
        StrRef {
            idx,
            tag: (generation & !LONG_BIT) | if long { LONG_BIT } else { 0 },
        }
    }

    pub(crate) fn generation(self) -> u32 {
        self.tag & !LONG_BIT
    }

    /// Long strings are not interned: two may hold the same bytes.
    pub(crate) fn is_long(self) -> bool {
        self.tag & LONG_BIT != 0
    }
}

macro_rules! object_ref {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) struct $name {
            pub idx: u32,
            pub generation: u32,
        }
    };
}

object_ref!(TableRef);
object_ref!(ClosureRef);
object_ref!(NativeRef);
object_ref!(UpvalRef);
object_ref!(ThreadRef);

/// An 8-byte tag (`repr(u64)`), so a value has no padding: it is written
/// whole, and a later load of it comes from one store. With a 1-byte tag
/// a value was written in two stores that a 16-byte load could not be
/// forwarded from, which stalled every read of a value just written.
#[derive(Clone, Copy, Debug)]
#[repr(u64)]
pub(crate) enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(StrRef),
    Table(TableRef),
    /// A Lua function.
    Closure(ClosureRef),
    /// A function written in Rust: a library function or the host's.
    Native(NativeRef),
    /// A coroutine, or the main thread.
    Thread(ThreadRef),
}

impl Value {
    pub(crate) fn is_nil(self) -> bool {
        matches!(self, Value::Nil)
    }

    /// Everything but `nil` and `false` is true.
    pub(crate) fn truthy(self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    pub(crate) fn type_name(self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Float(_) => "number",
            Value::Str(_) => "string",
            Value::Table(_) => "table",
            Value::Closure(_) | Value::Native(_) => "function",
            Value::Thread(_) => "thread",
        }
    }

    pub(crate) fn is_function(self) -> bool {
        matches!(self, Value::Closure(_) | Value::Native(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_16_bytes() {
        assert_eq!(std::mem::size_of::<Value>(), 16);
    }

    #[test]
    fn string_refs_keep_their_flag() {
        let r = StrRef::new(7, 0x7fff_ffff, true);
        assert!(r.is_long());
        assert_eq!(r.generation(), 0x7fff_ffff);
        assert!(!StrRef::new(7, 3, false).is_long());
    }
}
