//! Tables: an array part for the keys 1..n and a hash part for the rest
//! (manual §2.1, §3.4.7).
//!
//! The hash part is a power of two of nodes, filled to the last one before
//! it is rebuilt: each key has a main position (its hash), and keys whose
//! main position is taken are chained to it through free nodes, which a
//! pointer finds going down the part. A key that sits in another's main
//! position moves out when that key comes, so chains stay short. A key set
//! to nil keeps its node (a dead key) so `next` can go on from it during a
//! traversal; dead keys are dropped when the part is rebuilt.

use crate::heap::{Arena, Gc, LuaStr, Mem, MemoryError};
use crate::number::float_to_int;
use crate::value::{ClosureRef, NativeRef, StrRef, TableRef, ThreadRef, Value};

/// 32 bytes (C Lua's node: 24). The value is kept whole, so the hot path
/// reads it with one copy; the key as its kind and its 64 bits.
#[derive(Clone, Copy)]
struct Node {
    val: Value,
    key: u64,
    /// The key's kind (`K_*`); `K_EMPTY` for a node never used.
    tag: u8,
    /// The next node of its chain, or `NONE`.
    next: u32,
}

const NONE: u32 = u32::MAX;
const K_EMPTY: u8 = 0;
const K_BOOL: u8 = 1;
const K_INT: u8 = 2;
const K_FLOAT: u8 = 3;
/// Short and long alike: a `StrRef`'s tag says which.
const K_STR: u8 = 4;
const K_TABLE: u8 = 5;
const K_CLOSURE: u8 = 6;
const K_NATIVE: u8 = 7;
const K_THREAD: u8 = 8;

fn str_bits(s: StrRef) -> u64 {
    u64::from(s.idx) | u64::from(s.tag) << 32
}

/// A key as a node keeps it. Keys are never nil (`set` refuses them).
fn encode(key: Value) -> (u8, u64) {
    let obj = |idx: u32, generation: u32| u64::from(idx) | u64::from(generation) << 32;
    match key {
        Value::Nil => (K_EMPTY, 0),
        Value::Bool(b) => (K_BOOL, u64::from(b)),
        Value::Int(i) => (K_INT, i as u64),
        Value::Float(f) => (K_FLOAT, f.to_bits()),
        Value::Str(s) => (K_STR, str_bits(s)),
        Value::Table(r) => (K_TABLE, obj(r.idx, r.generation)),
        Value::Closure(r) => (K_CLOSURE, obj(r.idx, r.generation)),
        Value::Native(r) => (K_NATIVE, obj(r.idx, r.generation)),
        Value::Thread(r) => (K_THREAD, obj(r.idx, r.generation)),
    }
}

impl Node {
    fn key(&self) -> Value {
        let (idx, high) = (self.key as u32, (self.key >> 32) as u32);
        match self.tag {
            K_BOOL => Value::Bool(self.key != 0),
            K_INT => Value::Int(self.key as i64),
            K_FLOAT => Value::Float(f64::from_bits(self.key)),
            K_STR => Value::Str(StrRef { idx, tag: high }),
            K_TABLE => Value::Table(TableRef {
                idx,
                generation: high,
            }),
            K_CLOSURE => Value::Closure(ClosureRef {
                idx,
                generation: high,
            }),
            K_NATIVE => Value::Native(NativeRef {
                idx,
                generation: high,
            }),
            K_THREAD => Value::Thread(ThreadRef {
                idx,
                generation: high,
            }),
            _ => Value::Nil,
        }
    }
}

/// What passing over an empty slot counts as, in bytes read (see
/// `Arena::work`): 64 slots a step.
pub(crate) const SLOT_WORK: usize = 16;

const EMPTY: Node = Node {
    val: Value::Nil,
    key: 0,
    tag: K_EMPTY,
    next: NONE,
};

/// Why a key cannot be stored.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KeyError {
    Nil,
    NaN,
    Memory,
}

impl From<MemoryError> for KeyError {
    fn from(_: MemoryError) -> Self {
        KeyError::Memory
    }
}

pub(crate) struct Table {
    arr: Vec<Value>,
    nodes: Box<[Node]>,
    /// Nodes holding a key, alive or dead.
    used: u32,
    /// Free nodes are looked for below this one.
    last_free: u32,
    pub meta: Option<TableRef>,
    /// Low bits track collector registrations. The remaining bits are
    /// bumped whenever entries move to other positions, so the collector
    /// knows when a table it traces in parts must be traced again.
    pub(crate) moves: u32,
}
// One to a table's arena slot, so it must not grow.
const _: () = assert!(size_of::<Table>() <= 72);

/// A key as tables store it: floats with an integer value become integers.
#[inline]
fn normalize(key: Value) -> Value {
    if let Value::Float(f) = key
        && let Some(i) = float_to_int(f)
    {
        return Value::Int(i);
    }
    key
}

const K: u64 = 0x9E37_79B9_7F4A_7C15;

#[inline]
fn mix(x: u64) -> u64 {
    let x = x.wrapping_mul(K);
    x ^ (x >> 31)
}

/// A script can choose both halves of a number. Multiply them after
/// seeding so changes in either half affect the product. Fold its high
/// bits back in and keep the key too, since swapping factors preserves
/// their product. Take the top bits of the final multiply for the bucket.
#[inline(always)]
fn number_hash(x: u64, seed: u64) -> u64 {
    let x = x ^ seed;
    let product = u64::from(x as u32) * (x >> 32);
    let folded = product ^ (product >> 32) ^ x;
    folded.wrapping_mul(K) >> 32
}

/// The hash of a short string: interned, so its arena slot names it.
#[inline(always)]
fn short_hash(s: StrRef, seed: u64) -> u64 {
    mix(u64::from(s.idx) ^ seed ^ 3)
}

impl Table {
    pub(crate) const WEAK: u32 = 1;
    pub(crate) const FINALIZER: u32 = 2;

    #[inline]
    pub(crate) fn with_capacity(
        narr: usize,
        nhash: usize,
        mem: &mut Mem,
    ) -> Result<Table, MemoryError> {
        let nodes = if nhash == 0 {
            0
        } else {
            nhash.checked_next_power_of_two().ok_or(MemoryError)?
        };
        if nodes > u32::MAX as usize || narr > u32::MAX as usize {
            return Err(MemoryError);
        }
        let array = std::alloc::Layout::array::<Value>(narr).map_err(|_| MemoryError)?;
        let hash = std::alloc::Layout::array::<Node>(nodes).map_err(|_| MemoryError)?;
        let bytes = array.size() + hash.size();
        mem.charge(bytes)?;
        // An array part of `narr` slots, as C Lua makes it: what `#` and
        // `table.unpack` see when a constructor lists nils depends on it.
        let mut arr = Vec::with_capacity(narr);
        arr.resize(narr, Value::Nil);
        Ok(Table {
            arr,
            nodes: vec![EMPTY; nodes].into_boxed_slice(),
            used: 0,
            last_free: nodes as u32,
            meta: None,
            moves: 0,
        })
    }

    /// The bytes the table owns, for the memory count.
    pub(crate) fn heap_size(&self) -> usize {
        self.arr.capacity() * size_of::<Value>() + self.nodes.len() * size_of::<Node>()
    }

    /// None for a long string when `strings` is not given: the
    /// interpreter's fast path leaves those keys to the slow path.
    fn hash(&self, key: Value, strings: Option<&Arena<LuaStr>>, seed: u64) -> Option<u64> {
        Some(match key {
            Value::Int(i) => number_hash(i as u64, seed),
            Value::Float(f) => number_hash(f.to_bits(), seed ^ 1),
            Value::Bool(b) => mix(u64::from(b) ^ seed ^ 2),
            Value::Str(s) => {
                if s.is_long() {
                    let strings = strings?;
                    let long = strings.get(s.idx, s.generation());
                    if !long.hashed() {
                        strings.add_work(long.len());
                    }
                    long.hash(seed)
                } else {
                    short_hash(s, seed)
                }
            }
            Value::Table(r) => mix((u64::from(r.idx) << 3 | 4) ^ seed),
            Value::Closure(r) => mix((u64::from(r.idx) << 3 | 5) ^ seed),
            Value::Native(r) => mix((u64::from(r.idx) << 3 | 6) ^ seed),
            Value::Thread(r) => mix((u64::from(r.idx) << 3 | 7) ^ seed),
            Value::Nil => 0,
        })
    }

    fn key_eq(a: Value, b: Value, strings: &Arena<LuaStr>) -> bool {
        match (a, b) {
            (Value::Int(x), Value::Int(y)) => x == y,
            (Value::Float(x), Value::Float(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Str(x), Value::Str(y)) => {
                x == y
                    || (x.is_long() && y.is_long() && {
                        let (x, y) = (
                            strings.get(x.idx, x.generation()),
                            strings.get(y.idx, y.generation()),
                        );
                        // A key found by its hash has the same one: mostly
                        // the same bytes, read through and counted.
                        x.len() == y.len() && {
                            strings.add_work(x.len());
                            x.bytes() == y.bytes()
                        }
                    })
            }
            (Value::Table(x), Value::Table(y)) => x == y,
            (Value::Closure(x), Value::Closure(y)) => x == y,
            (Value::Native(x), Value::Native(y)) => x == y,
            (Value::Thread(x), Value::Thread(y)) => x == y,
            _ => false,
        }
    }

    /// The node of `key` in the hash part, if it is there (alive or dead).
    /// A dead entry's key may be an object the collector has freed: it is
    /// compared by identity only, never by contents, as C Lua compares its
    /// dead keys; so is every key but a live long string's.
    fn find(&self, key: Value, strings: &Arena<LuaStr>, seed: u64) -> Option<usize> {
        let mask = self.nodes.len().checked_sub(1)?;
        let start = self.hash(key, Some(strings), seed)? as usize & mask;
        let (tag, bits) = encode(key);
        match key {
            Value::Str(y) if y.is_long() => self.walk(start, |n| {
                n.tag == K_STR
                    && (n.key == bits || !n.val.is_nil() && Self::key_eq(n.key(), key, strings))
            }),
            _ => self.walk(start, |n| n.tag == tag && n.key == bits),
        }
    }

    /// Follows the chain from `i` to the node `hit` accepts. The one
    /// probe loop: every lookup is this, with its own test.
    #[inline(always)]
    fn walk(&self, mut i: usize, hit: impl Fn(&Node) -> bool) -> Option<usize> {
        loop {
            let node = self.nodes.get(i)?;
            if hit(node) {
                return Some(i);
            }
            i = node.next as usize;
        }
    }

    /// The node of short string `s`, alive or dead. Short strings are
    /// interned, so each probe is one identity check, with no call: the
    /// commonest lookup there is (fields, methods, globals).
    #[inline(always)]
    fn find_short(&self, s: StrRef, seed: u64) -> Option<usize> {
        let mask = self.nodes.len().checked_sub(1)?;
        let bits = str_bits(s);
        self.walk(short_hash(s, seed) as usize & mask, |n| {
            n.tag == K_STR && n.key == bits
        })
    }

    /// The node of integer key `i` in the hash part, alive or dead.
    #[inline(always)]
    fn find_int(&self, i: i64, seed: u64) -> Option<usize> {
        let mask = self.nodes.len().checked_sub(1)?;
        self.walk(number_hash(i as u64, seed) as usize & mask, |n| {
            n.tag == K_INT && n.key == i as u64
        })
    }

    /// `t[s]` for a short string `s`, without metamethods.
    #[inline(always)]
    pub(crate) fn get_short(&self, s: StrRef, seed: u64) -> Value {
        match self.find_short(s, seed) {
            Some(i) => self.nodes[i].val,
            None => Value::Nil,
        }
    }

    /// `t[s] = v` when short string `s` is a key with a value already (so
    /// no `__newindex`, no new slot); false otherwise.
    #[inline(always)]
    pub(crate) fn set_existing_short(&mut self, s: StrRef, v: Value, seed: u64) -> bool {
        match self.find_short(s, seed) {
            Some(i) if !self.nodes[i].val.is_nil() => {
                self.nodes[i].val = v;
                true
            }
            _ => false,
        }
    }

    /// `t[s] = val` for a short string: in its node if `s` is a key, else
    /// into the hash part. False, with nothing done, when no node is free
    /// (or there is no hash part), or a long string key is in the way.
    #[inline(always)]
    fn set_short(&mut self, s: StrRef, val: Value, seed: u64) -> bool {
        if let Some(i) = self.find_short(s, seed) {
            self.nodes[i].val = val;
            return true;
        }
        val.is_nil() || self.insert_short(s, val, seed)
    }

    /// `insert` for a short string key, with no call: the interpreter's
    /// loop has it inline, and a call there costs registers on every path.
    #[inline(always)]
    fn insert_short(&mut self, s: StrRef, val: Value, seed: u64) -> bool {
        let Some(mask) = self.nodes.len().checked_sub(1) else {
            return false;
        };
        let main = short_hash(s, seed) as usize & mask;
        let here = self.nodes[main];
        let node = Node {
            val,
            key: str_bits(s),
            tag: K_STR,
            next: here.next,
        };
        if here.val.is_nil() {
            if here.tag == K_EMPTY {
                self.used += 1;
            }
            self.nodes[main] = node;
            return true;
        }
        let Some(free) = self.free_node() else {
            return false;
        };
        self.used += 1;
        self.nodes[free] = node;
        self.nodes[main].next = free as u32;
        true
    }

    /// Short strings and integers in the first two tables of `t[key]`.
    #[inline(always)]
    pub(crate) fn get_hot(&self, key: Value, seed: u64) -> Option<Value> {
        match key {
            Value::Str(s) if !s.is_long() => Some(self.get_short(s, seed)),
            Value::Int(i) if (i as u64).wrapping_sub(1) < self.arr.len() as u64 => {
                Some(self.arr[(i as u64).wrapping_sub(1) as usize])
            }
            Value::Int(i) => Some(match self.find_int(i, seed) {
                Some(j) => self.nodes[j].val,
                None => Value::Nil,
            }),
            _ => None,
        }
    }

    /// Keep integer hashing out of the loop over further `__index` tables.
    #[inline(always)]
    pub(crate) fn get_field(&self, key: Value, seed: u64) -> Option<Value> {
        match key {
            Value::Str(s) if !s.is_long() => Some(self.get_short(s, seed)),
            _ => None,
        }
    }

    /// `t[key] = val` for the interpreter's fast path, with no call and no
    /// allocation: into the array part (not an empty slot of a table with
    /// a metatable, whose `__newindex` may apply); an append within the
    /// array's capacity when the hash part has no key to move after it;
    /// a short string key the table has, or a new one a table with no
    /// metatable has room for. False, with nothing done, for anything
    /// else, which `set` does.
    #[inline(always)]
    pub(crate) fn set_hot(&mut self, key: Value, val: Value, seed: u64) -> bool {
        match key {
            Value::Int(i) => {
                let n = self.arr.len();
                if i >= 1 && (i as u64) <= n as u64 {
                    let empty = self.arr[(i - 1) as usize].is_nil();
                    if empty && self.meta.is_some() {
                        return false;
                    }
                    self.arr[(i - 1) as usize] = val;
                    return true;
                }
                if i as u64 == n as u64 + 1
                    && !val.is_nil()
                    && self.meta.is_none()
                    && self.used == 0
                    && n < self.arr.capacity()
                {
                    self.arr.push(val);
                    return true;
                }
                false
            }
            Value::Str(s) if !s.is_long() => {
                self.set_existing_short(s, val, seed)
                    || (self.meta.is_none() && self.set_short(s, val, seed))
            }
            _ => false,
        }
    }

    /// `t[key]` without metamethods.
    #[inline]
    pub(crate) fn get(&self, key: Value, strings: &Arena<LuaStr>, seed: u64) -> Value {
        match key {
            Value::Str(s) if !s.is_long() => self.get_short(s, seed),
            Value::Int(i) => self.get_int(i, strings, seed),
            Value::Float(f) => match float_to_int(f) {
                Some(i) => self.get_int(i, strings, seed),
                None => self.get_hash(key, strings, seed),
            },
            Value::Nil => Value::Nil,
            _ => self.get_hash(key, strings, seed),
        }
    }

    #[inline]
    pub(crate) fn get_int(&self, i: i64, strings: &Arena<LuaStr>, seed: u64) -> Value {
        if i >= 1 && (i as u64) <= self.arr.len() as u64 {
            return self.arr[(i - 1) as usize];
        }
        self.get_hash(Value::Int(i), strings, seed)
    }

    /// `t[s]` for a string key, the commonest case.
    #[inline]
    pub(crate) fn get_str(&self, s: StrRef, strings: &Arena<LuaStr>, seed: u64) -> Value {
        if s.is_long() {
            self.get_hash(Value::Str(s), strings, seed)
        } else {
            self.get_short(s, seed)
        }
    }

    pub(crate) fn get_hash(&self, key: Value, strings: &Arena<LuaStr>, seed: u64) -> Value {
        match self.find(key, strings, seed) {
            Some(i) => self.nodes[i].val,
            None => Value::Nil,
        }
    }

    /// `t[key] = val` without metamethods. The store into the array part
    /// is first and inline, where it needs no saved registers: saving and
    /// reloading one whose value comes late, as `#t` does after a search,
    /// costs far more than the store.
    #[inline]
    pub(crate) fn set(
        &mut self,
        key: Value,
        val: Value,
        strings: &Arena<LuaStr>,
        seed: u64,
        mem: &mut Mem,
    ) -> Result<(), KeyError> {
        if let Value::Int(i) = key
            && i >= 1
            && (i as u64) <= self.arr.len() as u64
        {
            self.arr[(i - 1) as usize] = val;
            return Ok(());
        }
        self.set_rest(key, val, strings, seed, mem)
    }

    /// The rest of `set`; a float key may still name a slot of the array
    /// part.
    #[inline(never)]
    fn set_rest(
        &mut self,
        key: Value,
        val: Value,
        strings: &Arena<LuaStr>,
        seed: u64,
        mem: &mut Mem,
    ) -> Result<(), KeyError> {
        let key = match normalize(key) {
            Value::Nil => return Err(KeyError::Nil),
            Value::Float(f) if f.is_nan() => return Err(KeyError::NaN),
            key => key,
        };
        if let Value::Int(i) = key {
            let n = self.arr.len();
            if i >= 1 && (i as u64) <= n as u64 {
                self.arr[(i - 1) as usize] = val;
                return Ok(());
            }
            if i as u64 == n as u64 + 1 && !val.is_nil() {
                return self.append(val, strings, seed, mem);
            }
        }
        if let Some(slot) = self.find(key, strings, seed) {
            self.nodes[slot].val = val;
            return Ok(());
        }
        if val.is_nil() || self.insert(key, val, Some(strings), seed) {
            return Ok(());
        }
        self.rehash(key, strings, seed, mem)?;
        // The rehash may have made room in the array part for the key.
        if let Value::Int(i) = key
            && i >= 1
            && (i as u64) <= self.arr.len() as u64
        {
            self.arr[(i - 1) as usize] = val;
            return Ok(());
        }
        // The rehash counted the key even if it now follows the array.
        // Use that node: another allocation could fail after the rebuild.
        self.insert(key, val, Some(strings), seed);
        Ok(())
    }

    /// Puts `key`, which the hash part does not hold, into it with a
    /// value that is not nil. False, with nothing done, when no node is
    /// free, or, without `strings`, when a long string would have to be
    /// hashed.
    fn insert(
        &mut self,
        key: Value,
        val: Value,
        strings: Option<&Arena<LuaStr>>,
        seed: u64,
    ) -> bool {
        let Some(mask) = self.nodes.len().checked_sub(1) else {
            return false;
        };
        let (tag, bits) = encode(key);
        let Some(main) = self.hash(key, strings, seed) else {
            return false;
        };
        let main = main as usize & mask;
        let here = self.nodes[main];
        if here.val.is_nil() {
            // Free, or a dead key's: the key takes it, and the node stays
            // in whatever chain runs through it.
            if here.tag == K_EMPTY {
                self.used += 1;
            }
            self.nodes[main] = Node {
                val,
                key: bits,
                tag,
                next: here.next,
            };
            return true;
        }
        // Taken: the key goes into a free node, linked in right after its
        // main position. Chains only gain nodes until the next rehash, so
        // the key is in the chain from its main position: no node moves.
        let Some(free) = self.free_node() else {
            return false;
        };
        self.used += 1;
        self.nodes[free] = Node {
            val,
            key: bits,
            tag,
            next: here.next,
        };
        self.nodes[main].next = free as u32;
        true
    }

    /// A node never used, looked for going down from the last one found.
    #[inline(always)]
    fn free_node(&mut self) -> Option<usize> {
        while self.last_free > 0 {
            self.last_free -= 1;
            if self.nodes[self.last_free as usize].tag == K_EMPTY {
                return Some(self.last_free as usize);
            }
        }
        None
    }

    /// `t[#arr + 1] = val`: grows the array part, then moves in the keys
    /// that follow from the hash part.
    fn append(
        &mut self,
        val: Value,
        strings: &Arena<LuaStr>,
        seed: u64,
        mem: &mut Mem,
    ) -> Result<(), KeyError> {
        if self.used == 0 {
            self.reserve_arr(1, mem)?;
            self.arr.push(val);
            return Ok(());
        }
        // Find the whole run before grow_array reserves and moves it.
        // A refused allocation must leave even the first slot untouched.
        let at = self.arr.len();
        let mut end = at + 1;
        while let Some(slot) = self.find_int(end as i64 + 1, seed) {
            if self.nodes[slot].val.is_nil() {
                break;
            }
            end += 1;
            crate::cov::hit_str("table: migrate");
        }
        self.grow_array(end, strings, seed, mem)?;
        self.arr[at] = val;
        Ok(())
    }

    /// Grows the array part to `n` slots, as C Lua does for a table
    /// constructor's items (`luaH_resizearray`): new slots are nil, or take
    /// the values of their keys from the hash part.
    #[inline(always)]
    pub(crate) fn grow_array(
        &mut self,
        n: usize,
        strings: &Arena<LuaStr>,
        seed: u64,
        mem: &mut Mem,
    ) -> Result<(), MemoryError> {
        let old = self.arr.len();
        if n <= old {
            return Ok(());
        }
        self.reserve_arr(n - old, mem)?;
        self.arr.resize(n, Value::Nil);
        if self.used > 0 {
            for k in old + 1..=n {
                if let Some(slot) = self.find(Value::Int(k as i64), strings, seed) {
                    let v = std::mem::replace(&mut self.nodes[slot].val, Value::Nil);
                    if !v.is_nil() {
                        self.arr[k - 1] = v;
                    }
                }
            }
        }
        self.moves = self.moves.wrapping_add(4);
        Ok(())
    }

    #[inline]
    fn reserve_arr(&mut self, extra: usize, mem: &mut Mem) -> Result<(), MemoryError> {
        let need = self.arr.len() + extra;
        if need > self.arr.capacity() {
            let before = self.arr.capacity();
            let after = need.max(before * 2).max(4);
            mem.resize(before, after, size_of::<Value>())?;
            self.arr.reserve_exact(after - self.arr.len());
        }
        Ok(())
    }

    /// Rebuilds the hash part for its live keys plus `extra`, choosing the
    /// array part's size as the manual's tables need: the largest `n` such
    /// that more than half of 1..n are in use.
    fn rehash(
        &mut self,
        extra: Value,
        strings: &Arena<LuaStr>,
        seed: u64,
        mem: &mut Mem,
    ) -> Result<(), KeyError> {
        // nums[b]: integer keys k with 2^(b-1) < k <= 2^b.
        let mut nums = [0usize; 65];
        let count_int = |k: i64, nums: &mut [usize; 65]| {
            if k >= 1 {
                let b = 64 - ((k - 1) as u64).leading_zeros() as usize;
                nums[b] += 1;
            }
        };
        let mut total_int = 0;
        for (i, v) in self.arr.iter().enumerate() {
            if !v.is_nil() {
                count_int(i as i64 + 1, &mut nums);
                total_int += 1;
            }
        }
        for node in self.nodes.iter() {
            if node.tag == K_INT && !node.val.is_nil() && node.key as i64 >= 1 {
                count_int(node.key as i64, &mut nums);
                total_int += 1;
            }
        }
        if let Value::Int(k) = extra
            && k >= 1
        {
            count_int(k, &mut nums);
            total_int += 1;
        }
        // The best array size.
        let mut accumulated = 0;
        let mut size = 0usize;
        for (b, &n) in nums.iter().enumerate() {
            let two_b = 1usize << b.min(62);
            if total_int <= two_b / 2 {
                break;
            }
            accumulated += n;
            if accumulated > two_b / 2 {
                size = two_b;
            }
        }
        let new_arr_len = size.max(self.arr.len().min(size));
        let in_arr = |k: i64| k >= 1 && (k as u64) <= new_arr_len as u64;
        // What the hash part will hold: its live keys that do not go to
        // the array part, the array's entries past its new size, and
        // `extra`. It is filled to the last node.
        let kept = new_arr_len.min(self.arr.len());
        let mut hash_count = usize::from(!matches!(extra, Value::Int(k) if in_arr(k)))
            + self.arr[kept..].iter().filter(|v| !v.is_nil()).count();
        for node in self.nodes.iter() {
            if !node.val.is_nil() && !(node.tag == K_INT && in_arr(node.key as i64)) {
                hash_count += 1;
            }
        }
        let new_nodes = if hash_count == 0 {
            0
        } else {
            hash_count.next_power_of_two()
        };
        // Count the memory before changing anything.
        let arr_cap = if new_arr_len > self.arr.capacity() {
            new_arr_len
        } else {
            self.arr.capacity()
        };
        mem.resize(self.arr.capacity(), arr_cap, size_of::<Value>())?;
        // Both capacities are live until the old keys have moved.
        if let Err(e) = mem.charge(new_nodes.saturating_mul(size_of::<Node>())) {
            mem.resize(arr_cap, self.arr.capacity(), size_of::<Value>())
                .ok();
            return Err(e.into());
        }
        // Rebuild: the new hash part, then every live entry moved in.
        crate::cov::hit_str("table: rehash");
        self.moves = self.moves.wrapping_add(4);
        let old = std::mem::replace(&mut self.nodes, vec![EMPTY; new_nodes].into_boxed_slice());
        self.used = 0;
        self.last_free = new_nodes as u32;
        // Two passes: first each key whose main position is free takes
        // it, then the others are linked in after theirs. So every chain
        // holds the keys of one main position, and a lookup walks no
        // other's.
        for first in [true, false] {
            for i in kept..self.arr.len() {
                let v = self.arr[i];
                if !v.is_nil() {
                    self.place(Value::Int(i as i64 + 1), v, first, strings, seed);
                }
            }
            for node in old.iter().filter(|n| !n.val.is_nil()) {
                match node.key() {
                    Value::Int(k) if in_arr(k) => {}
                    key => self.place(key, node.val, first, strings, seed),
                }
            }
        }
        self.arr.truncate(new_arr_len);
        if new_arr_len > self.arr.len() {
            self.arr.reserve_exact(arr_cap - self.arr.len());
            self.arr.resize(new_arr_len, Value::Nil);
        }
        // Trailing nils in the array part are allowed; the border search
        // handles them.
        for node in old.iter().filter(|n| !n.val.is_nil()) {
            if let Value::Int(k) = node.key()
                && in_arr(k)
            {
                self.arr[(k - 1) as usize] = node.val;
            }
        }
        mem.release(size_of_val(&*old));
        Ok(())
    }

    /// One of `rehash`'s passes for one key: in the first, into its main
    /// position if that is free; in the second, `insert`, unless the
    /// first put it there.
    fn place(&mut self, key: Value, val: Value, first: bool, strings: &Arena<LuaStr>, seed: u64) {
        let (Some(mask), Some(h)) = (
            self.nodes.len().checked_sub(1),
            self.hash(key, Some(strings), seed),
        ) else {
            return;
        };
        let main = h as usize & mask;
        let (tag, bits) = encode(key);
        let here = self.nodes[main];
        if first {
            if here.tag == K_EMPTY {
                self.used += 1;
                self.nodes[main] = Node {
                    val,
                    key: bits,
                    tag,
                    next: NONE,
                };
            }
        } else if !(here.tag == tag && here.key == bits) {
            self.insert(key, val, Some(strings), seed);
        }
    }

    /// `#t` for the interpreter's fast path, with no call, in its two
    /// constant cases: the array part ends in a value and the hash part
    /// holds nothing (its length), or it ends in nil after a value (one
    /// less: a pop). None for the rest, which `len` searches.
    #[inline(always)]
    pub(crate) fn len_hot(&self) -> Option<i64> {
        let n = self.arr.len();
        if n > 0 && self.arr[n - 1].is_nil() {
            return (n >= 2 && !self.arr[n - 2].is_nil()).then_some(n as i64 - 1);
        }
        (self.used == 0).then_some(n as i64)
    }

    /// `#t`: a border, as §3.4.7 defines it; past the constant cases, the
    /// one C Lua answers when the two array parts have the same size. The
    /// search runs over the array part's capacity, which doubles as it
    /// grows (`reserve_arr`), so it halves where C Lua's does. Each key is
    /// read where it lives, past the array part in the hash part: the
    /// search's ends are what they claim, and the answer is a border.
    pub(crate) fn len(&self, strings: &Arena<LuaStr>, seed: u64) -> i64 {
        if let Some(n) = self.len_hot() {
            return n;
        }
        // `t[k]` is not nil, for k >= 1.
        let n = self.arr.len() as u64;
        let present = |k: u64| match k.wrapping_sub(1) {
            i if i < n => !self.arr[i as usize].is_nil(),
            _ => self.used > 0 && !self.get_hash(Value::Int(k as i64), strings, seed).is_nil(),
        };
        let size = self.arr.capacity() as u64;
        // A border between `lo`, present (or 0), and `hi`, absent.
        let (mut lo, mut hi) = if size > 0 && !present(size) {
            if size == 1 || present(size - 1) {
                return size as i64 - 1;
            }
            (0, size)
        } else {
            // Past the array part: doubling until a key is absent.
            let (mut lo, mut hi) = (size, size + 1);
            while present(hi) {
                lo = hi;
                if hi > i64::MAX as u64 / 2 {
                    // Pathological: a linear search.
                    while present(lo + 1) {
                        lo += 1;
                    }
                    return lo as i64;
                }
                hi *= 2;
            }
            (lo, hi)
        };
        // An array part grown by doubling spans a power of two: halving a
        // step then reaches the same midpoints as halving the range, for
        // less.
        if (hi - lo).is_power_of_two() {
            let mut step = (hi - lo) / 2;
            while step > 0 {
                if present(lo + step) {
                    lo += step;
                }
                step /= 2;
            }
            return lo as i64;
        }
        while hi - lo > 1 {
            // No overflow: `hi` stays below 2^63.
            let m = (lo + hi) / 2;
            if present(m) {
                lo = m;
            } else {
                hi = m;
            }
        }
        lo as i64
    }

    /// The entry after `key` in traversal order (`next`): `None` when
    /// `key` is not in the table, `Some(None)` at the end.
    pub(crate) fn next(
        &self,
        key: Value,
        strings: &Arena<LuaStr>,
        seed: u64,
    ) -> Option<Option<(Value, Value)>> {
        let start = match normalize(key) {
            Value::Nil => 0,
            Value::Int(i) if i >= 1 && (i as u64) <= self.arr.len() as u64 => i as usize,
            key => self.arr.len() + self.find(key, strings, seed)? + 1,
        };
        // Empty slots passed over are counted as work (see `Arena::work`):
        // in a table mostly emptied, one call may pass over many.
        let arr = self.arr.get(start..).unwrap_or(&[]);
        if let Some(p) = arr.iter().position(|v| !v.is_nil()) {
            strings.add_work(p * SLOT_WORK);
            return Some(Some((Value::Int((start + p) as i64 + 1), arr[p])));
        }
        strings.add_work(arr.len() * SLOT_WORK);
        let from = start.saturating_sub(self.arr.len());
        let nodes = self.nodes.get(from..).unwrap_or(&[]);
        let found = nodes.iter().position(|node| !node.val.is_nil());
        strings.add_work(found.unwrap_or(nodes.len()) * SLOT_WORK);
        Some(found.map(|p| (nodes[p].key(), nodes[p].val)))
    }

    /// The positions of entries: the array part's, then the hash part's.
    pub(crate) fn positions(&self) -> usize {
        self.arr.len() + self.nodes.len()
    }

    /// Trace a range of positions directly, without copying the entries.
    /// Dead keys are compared by identity and generation only.
    pub(crate) fn mark_part(&self, from: usize, end: usize, gc: &mut Gc, mem: &mut Mem) -> usize {
        let mut work = 0;
        if from == 0
            && let Some(m) = self.meta
        {
            gc.mark(mem, Value::Table(m));
            work += 1;
        }
        let arr_end = end.min(self.arr.len());
        if from < arr_end {
            for &v in &self.arr[from..arr_end] {
                if !v.is_nil() {
                    gc.mark(mem, v);
                    work += 1;
                }
            }
        }
        let nodes_from = from.saturating_sub(self.arr.len());
        let nodes_end = end.saturating_sub(self.arr.len());
        if nodes_from < nodes_end {
            for node in &self.nodes[nodes_from..nodes_end] {
                if !node.val.is_nil() {
                    gc.mark(mem, node.key());
                    gc.mark(mem, node.val);
                    work += 2;
                }
            }
        }
        work
    }

    /// The live entries: the array part's (with integer keys), then the
    /// hash part's.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        self.entries_in(0, self.positions()).map(|(_, k, v)| (k, v))
    }

    /// Bound the scan by positions, including empty and dead slots.
    pub(crate) fn entries_in(
        &self,
        from: usize,
        end: usize,
    ) -> impl Iterator<Item = (usize, Value, Value)> + '_ {
        let n = self.arr.len();
        let arr = self.arr[from.min(n)..end.min(n)]
            .iter()
            .enumerate()
            .filter(|(_, v)| !v.is_nil())
            .map(move |(i, v)| (from + i, Value::Int((from + i + 1) as i64), *v));
        let hash = self.nodes[from.saturating_sub(n)..end.saturating_sub(n)]
            .iter()
            .enumerate()
            .filter(|(_, node)| !node.val.is_nil())
            .map(move |(i, node)| (from.max(n) + i, node.key(), node.val));
        arr.chain(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::Heap;

    fn setup() -> (Heap, TableRef) {
        let mut heap = Heap::new();
        let t = heap.new_table(0, 0).unwrap();
        (heap, t)
    }

    fn set(heap: &mut Heap, t: TableRef, k: Value, v: Value) {
        let Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = heap;
        tables
            .get_mut(t.idx, t.generation)
            .set(k, v, strings, *seed, mem)
            .unwrap();
    }

    fn get(heap: &Heap, t: TableRef, k: Value) -> Value {
        heap.table(t).get(k, &heap.strings, heap.seed)
    }

    fn len(heap: &Heap, t: TableRef) -> i64 {
        heap.table(t).len(&heap.strings, heap.seed)
    }

    /// At half load a drawn key shares its bucket with 0.25 earlier keys
    /// on average. Check each shape separately for every seed.
    #[test]
    fn number_buckets_spread_for_each_seed() {
        const N: usize = 1024;
        let (heap, t) = setup();
        let table = heap.table(t);
        let mut seed = 0x37b4_18fa_cade_42d1u64;
        for _ in 0..64 {
            for shape in 0..=57 {
                let mut buckets = [0u16; 2 * N];
                let mut pairs = 0;
                for i in 0..N {
                    let key = match shape {
                        55 => Value::Float(i as f64 + 0.5),
                        56 => Value::Float(-(i as f64) - 0.25),
                        57 => Value::Float(1.0 / (i as f64 + 2.0)),
                        // Slide ten varying bits across the whole word.
                        shift => Value::Int((i as i64) << shift),
                    };
                    let at = table.hash(key, None, seed).unwrap() as usize % buckets.len();
                    pairs += usize::from(buckets[at]);
                    buckets[at] += 1;
                }
                assert!(
                    pairs <= N / 2,
                    "seed {seed:x}, shape {shape}: {pairs} pairs"
                );
            }
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        }
    }

    #[test]
    fn integer_and_string_keys() {
        let (mut heap, t) = setup();
        for i in 1..=100 {
            set(&mut heap, t, Value::Int(i), Value::Int(i * 10));
        }
        let name = heap.new_str(b"name").unwrap();
        set(&mut heap, t, Value::Str(name), Value::Bool(true));
        let again = heap.new_str(b"name").unwrap();
        assert!(matches!(
            get(&heap, t, Value::Str(again)),
            Value::Bool(true)
        ));
        assert!(matches!(get(&heap, t, Value::Int(50)), Value::Int(500)));
        assert!(matches!(get(&heap, t, Value::Float(50.0)), Value::Int(500)));
        assert!(get(&heap, t, Value::Float(50.5)).is_nil());
        assert_eq!(len(&heap, t), 100);
    }

    /// A float key with an integer value is the integer key, whether the
    /// key is in the array part, is appended to it or is in the hash part.
    #[test]
    fn float_keys_store_at_the_integer() {
        let (mut heap, t) = setup();
        for i in 1..=3 {
            set(&mut heap, t, Value::Int(i), Value::Int(i));
        }
        for i in [2, 4, 100] {
            set(&mut heap, t, Value::Float(i as f64), Value::Int(i * 10));
            assert!(matches!(get(&heap, t, Value::Int(i)), Value::Int(v) if v == i * 10));
        }
        assert_eq!(heap.table(t).entries().count(), 5);
        assert_eq!(heap.table(t).arr.len(), 4);
    }

    #[test]
    fn long_string_keys_compare_by_content() {
        let (mut heap, t) = setup();
        let long = vec![b'x'; 100];
        let a = heap.new_str(&long).unwrap();
        let b = heap.new_str(&long).unwrap();
        assert_ne!(a, b);
        set(&mut heap, t, Value::Str(a), Value::Int(1));
        assert!(matches!(get(&heap, t, Value::Str(b)), Value::Int(1)));
    }

    #[test]
    fn keys_fill_in_reverse_and_sparse() {
        let (mut heap, t) = setup();
        for i in (1..=64).rev() {
            set(&mut heap, t, Value::Int(i), Value::Int(i));
        }
        assert_eq!(len(&heap, t), 64);
        for i in 1..=64 {
            assert!(matches!(get(&heap, t, Value::Int(i)), Value::Int(x) if x == i));
        }
        let (mut heap, t) = setup();
        set(&mut heap, t, Value::Int(1_000_000), Value::Int(1));
        set(&mut heap, t, Value::Int(-5), Value::Int(2));
        set(&mut heap, t, Value::Int(1 << 31), Value::Int(3));
        assert!(matches!(get(&heap, t, Value::Int(1 << 31)), Value::Int(3)));
        assert_eq!(len(&heap, t), 0);
    }

    #[test]
    fn border_rule() {
        let (mut heap, t) = setup();
        for i in 1..=10 {
            set(&mut heap, t, Value::Int(i), Value::Int(i));
        }
        set(&mut heap, t, Value::Int(10), Value::Nil);
        assert_eq!(len(&heap, t), 9);
        set(&mut heap, t, Value::Int(5), Value::Nil);
        let n = len(&heap, t);
        assert!(n == 4 || n == 9, "{n}");
    }

    /// Whatever a table went through, `#t` is a border (§3.4.7): `t[n]`
    /// present or n = 0, and `t[n + 1]` absent. Appends, removals at the
    /// end and changes anywhere, on tables made with no room, with an
    /// array part as a constructor makes it (its capacity then a power of
    /// two or not), and with room in the hash part.
    /// A rehash counts the key that caused it once. With 1, 2 and 3 in
    /// the array part, 6 makes 4 of 1..8 in use, not more than half, so
    /// the array part becomes 4 long and 6 goes to the hash part.
    #[test]
    fn rehash_counts_the_new_key_once() {
        let (mut heap, t) = setup();
        for k in [1, 2, 3, 6] {
            set(&mut heap, t, Value::Int(k), Value::Int(k * 10));
        }
        assert_eq!(heap.table(t).arr.len(), 4);
        for k in [1, 2, 3, 6] {
            assert!(matches!(get(&heap, t, Value::Int(k)), Value::Int(v) if v == k * 10));
        }
    }

    #[test]
    fn length_is_always_a_border() {
        let mut x: u64 = 1;
        let mut rnd = |n: u64| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) % n
        };
        for case in 0..300 {
            let mut heap = Heap::new();
            let narr = rnd(4) as usize * 5;
            let t = heap.new_table(narr, rnd(2) as usize * 4).unwrap();
            for step in 0..200 {
                let n = len(&heap, t);
                let present = |k: i64| !get(&heap, t, Value::Int(k)).is_nil();
                assert!(
                    (n == 0 || present(n)) && !present(n + 1),
                    "case {case} step {step}: {n}"
                );
                let (k, v) = match rnd(6) {
                    0 | 1 => (n + 1, Value::Int(step)),
                    2 => (n, Value::Nil),
                    3 => (rnd(80) as i64 + 1, Value::Nil),
                    _ => (rnd(80) as i64 + 1, Value::Int(step)),
                };
                if k >= 1 {
                    set(&mut heap, t, Value::Int(k), v);
                }
            }
        }
    }

    #[test]
    fn bad_keys() {
        let (mut heap, t) = setup();
        let Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = &mut heap;
        let table = tables.get_mut(t.idx, t.generation);
        assert_eq!(
            table.set(Value::Nil, Value::Int(1), strings, *seed, mem),
            Err(KeyError::Nil)
        );
        assert_eq!(
            table.set(Value::Float(f64::NAN), Value::Int(1), strings, *seed, mem),
            Err(KeyError::NaN)
        );
    }

    #[test]
    fn next_visits_everything_once_even_when_clearing() {
        let (mut heap, t) = setup();
        for i in 1..=20 {
            set(&mut heap, t, Value::Int(i), Value::Int(i));
            let k = heap.new_str(format!("k{i}").as_bytes()).unwrap();
            set(&mut heap, t, Value::Str(k), Value::Int(i));
        }
        let mut seen = 0;
        let mut key = Value::Nil;
        while let Some(Some((k, _))) = heap.table(t).next(key, &heap.strings, heap.seed) {
            seen += 1;
            // Clearing the current field during a traversal is allowed.
            set(&mut heap, t, k, Value::Nil);
            key = k;
        }
        assert_eq!(seen, 40);
        assert!(matches!(
            heap.table(t).next(Value::Nil, &heap.strings, heap.seed),
            Some(None)
        ));
        let missing = heap.new_str(b"missing").unwrap();
        assert!(
            heap.table(t)
                .next(Value::Str(missing), &heap.strings, heap.seed)
                .is_none()
        );
    }

    #[test]
    fn a_record_of_three_fields_takes_four_nodes() {
        // As the constructor `{x = 1, y = 2, name = 3}` makes it.
        let mut heap = Heap::new();
        let t = heap.new_table(0, 3).unwrap();
        for name in [&b"x"[..], b"y", b"name"] {
            let k = heap.new_str(name).unwrap();
            set(&mut heap, t, Value::Str(k), Value::Int(1));
        }
        assert_eq!(heap.table(t).heap_size(), 4 * size_of::<Node>());
        assert_eq!(size_of::<Node>(), 32);
    }

    /// Random sets, clears and reads against a map: keys of four kinds,
    /// so chains form, nodes move out of others' main positions, and the
    /// hash part fills to its last node before it is rebuilt.
    #[test]
    fn chains_agree_with_a_map() {
        let (mut heap, t) = setup();
        let mut want = std::collections::HashMap::new();
        let strs: Vec<Value> = (0..64)
            .map(|i| Value::Str(heap.new_str(format!("s{i}").as_bytes()).unwrap()))
            .collect();
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        for round in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let n = x >> 8;
            let (key, id) = match x % 4 {
                0 => (Value::Int((n % 200) as i64 - 50), n % 200),
                1 => (strs[(n % 64) as usize], 1000 + n % 64),
                2 => (Value::Float((n % 50) as f64 + 0.5), 2000 + n % 50),
                _ => (Value::Bool(n.is_multiple_of(2)), 3000 + n % 2),
            };
            if x.is_multiple_of(3) {
                set(&mut heap, t, key, Value::Nil);
                want.remove(&id);
            } else {
                set(&mut heap, t, key, Value::Int(round));
                want.insert(id, (key, round));
            }
        }
        for (k, v) in want.values() {
            assert!(matches!(get(&heap, t, *k), Value::Int(x) if x == *v));
        }
        let mut seen = 0;
        let mut key = Value::Nil;
        while let Some(Some((k, _))) = heap.table(t).next(key, &heap.strings, heap.seed) {
            seen += 1;
            key = k;
        }
        assert_eq!(seen, want.len());
    }

    #[test]
    fn memory_is_counted_and_limited() {
        let (mut heap, t) = setup();
        let before = heap.mem.used;
        for i in 1..=1000 {
            set(&mut heap, t, Value::Int(i), Value::Int(i));
        }
        assert!(heap.mem.used >= before + 1000 * 16);
        heap.mem.limit = heap.mem.used + 100;
        let Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = &mut heap;
        let table = tables.get_mut(t.idx, t.generation);
        let mut failed = false;
        for i in 1001..=5000 {
            if table
                .set(Value::Int(i), Value::Int(i), strings, *seed, mem)
                .is_err()
            {
                failed = true;
                break;
            }
        }
        assert!(failed);
        assert!(heap.mem.used <= heap.mem.limit);
    }
}
