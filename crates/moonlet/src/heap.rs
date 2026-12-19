//! The heap: typed arenas of objects, exact memory counting, interned
//! strings, and the mark-and-sweep collector.

use crate::proto::{Chunk, Proto};
use crate::table::Table;
use crate::value::{ClosureRef, NativeRef, StrRef, TableRef, ThreadRef, UpvalRef, Value};
use std::cell::Cell;
use std::hash::{BuildHasher, Hasher};
use std::rc::{Rc, Weak};

/// Strings this long or shorter are interned.
pub(crate) const SHORT_STRING: usize = 40;

/// The engine ran out of the memory it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryError;

/// Bytes the engine has asked for, and how many it may.
#[derive(Debug)]
pub(crate) struct Mem {
    /// Bytes of the live objects (each its arena slot) and what they own.
    pub used: usize,
    /// The part of `used` to check against the thread inventory.
    #[cfg(test)]
    pub thread_bytes: usize,
    /// Bytes of arena slots that hold no object: allocated, not in use.
    pub reserved: usize,
    /// The most `used + reserved` may be.
    pub limit: usize,
    /// When `used` passes this, the next safe point collects a step.
    pub threshold: usize,
}

impl Mem {
    /// All the bytes held: what the limit bounds.
    #[inline]
    pub(crate) fn total(&self) -> usize {
        self.used.saturating_add(self.reserved)
    }

    /// Counts `bytes` more, if the limit allows.
    #[inline]
    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), MemoryError> {
        if self.total().saturating_add(bytes) > self.limit {
            return Err(MemoryError);
        }
        self.used += bytes;
        Ok(())
    }

    /// Counts new free arena slots, if the limit allows.
    fn reserve(&mut self, bytes: usize) -> Result<(), MemoryError> {
        if self.total().saturating_add(bytes) > self.limit {
            return Err(MemoryError);
        }
        self.reserved += bytes;
        Ok(())
    }

    pub(crate) fn charge_thread(&mut self, bytes: usize) -> Result<(), MemoryError> {
        self.charge(bytes)?;
        #[cfg(test)]
        {
            self.thread_bytes += bytes;
        }
        Ok(())
    }

    pub(crate) fn release_thread(&mut self, bytes: usize) {
        self.release(bytes);
        #[cfg(test)]
        {
            self.thread_bytes -= bytes;
        }
    }

    /// An object takes a free slot.
    #[inline]
    fn take(&mut self, bytes: usize) {
        self.reserved = self.reserved.saturating_sub(bytes);
        self.used += bytes;
    }

    /// An object leaves its slot.
    #[inline]
    fn give_back(&mut self, bytes: usize) {
        debug_assert!(self.used >= bytes);
        self.used = self.used.saturating_sub(bytes);
        self.reserved += bytes;
    }

    #[inline]
    pub(crate) fn release(&mut self, bytes: usize) {
        debug_assert!(self.used >= bytes);
        self.used = self.used.saturating_sub(bytes);
    }

    /// Counts the change of a buffer's capacity from `before` to `after`
    /// elements of `size` bytes; only growth is checked against the limit.
    #[inline]
    pub(crate) fn resize(
        &mut self,
        before: usize,
        after: usize,
        size: usize,
    ) -> Result<(), MemoryError> {
        if after >= before {
            self.charge((after - before).saturating_mul(size))
        } else {
            self.release((before - after) * size);
            Ok(())
        }
    }
}

struct Slot<T> {
    generation: u32,
    obj: Option<T>,
}

/// Objects of one kind, in slots reused after they are freed.
pub(crate) struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    /// During a sweep, the slots below this one are done.
    swept: u32,
    /// For the strings' arena: bytes of long strings read through since
    /// the VM last charged them as steps (comparisons, first hashes),
    /// where no step count is at hand.
    pub(crate) work: std::cell::Cell<usize>,
}

/// A reference to a freed slot can only come from a bug in the collector.
#[cold]
#[inline(never)]
fn stale() -> ! {
    panic!("moonlet: reference to a freed object (a bug in moonlet)")
}

impl<T> Arena<T> {
    /// Counts bytes read through (see `work`).
    #[inline]
    pub(crate) fn add_work(&self, bytes: usize) {
        self.work.set(self.work.get().saturating_add(bytes));
    }

    /// The bytes of a slot: the slot, its place in the free list, its mark.
    const SLOT: usize = size_of::<Slot<T>>() + size_of::<u32>() + 1;

    fn new() -> Self {
        Arena {
            slots: Vec::new(),
            free: Vec::new(),
            swept: 0,
            work: std::cell::Cell::new(0),
        }
    }

    /// Stores `obj`, counting the arena's own growth; returns index and
    /// generation.
    fn insert(&mut self, obj: T, mem: &mut Mem) -> Result<(u32, u32), MemoryError> {
        if let Some(idx) = self.free.pop() {
            let slot = &mut self.slots[idx as usize];
            slot.obj = Some(obj);
            mem.take(Self::SLOT);
            return Ok((idx, slot.generation));
        }
        if self.slots.len() == self.slots.capacity() {
            let before = self.slots.capacity();
            let after = (before * 2).max(16);
            mem.reserve((after - before).saturating_mul(Self::SLOT))?;
            self.slots.reserve_exact(after - before);
        }
        mem.take(Self::SLOT);
        let idx = self.slots.len() as u32;
        self.slots.push(Slot {
            generation: 0,
            obj: Some(obj),
        });
        Ok((idx, 0))
    }

    /// The object at `idx`. A correct collector never leaves a stale
    /// reference, so the generation is checked in debug builds only.
    #[inline]
    pub(crate) fn get(&self, idx: u32, generation: u32) -> &T {
        match self.slots.get(idx as usize) {
            Some(Slot {
                generation: g,
                obj: Some(obj),
            }) => {
                debug_assert_eq!(*g, generation, "stale reference");
                let _ = (g, generation);
                obj
            }
            _ => stale(),
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, idx: u32, generation: u32) -> &mut T {
        match self.slots.get_mut(idx as usize) {
            Some(Slot {
                generation: g,
                obj: Some(obj),
            }) => {
                debug_assert_eq!(*g, generation, "stale reference");
                let _ = (g, generation);
                obj
            }
            _ => stale(),
        }
    }

    /// The object at `idx`, whatever its generation; for the collector.
    fn at(&self, idx: u32) -> Option<&T> {
        self.slots.get(idx as usize).and_then(|s| s.obj.as_ref())
    }

    fn at_mut(&mut self, idx: u32) -> Option<&mut T> {
        self.slots
            .get_mut(idx as usize)
            .and_then(|s| s.obj.as_mut())
    }

    /// Sweeps on from where the sweep is, a slot per unit of `budget`:
    /// frees what is not marked, calling `freed` with each object, and
    /// clears the marks of the rest. True when the arena is done.
    fn sweep_some(
        &mut self,
        marks: &mut [bool],
        mem: &mut Mem,
        budget: &mut usize,
        mut freed: impl FnMut(u32, &T) -> usize,
    ) -> bool {
        while let Some(slot) = self.slots.get_mut(self.swept as usize) {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            let i = self.swept as usize;
            self.swept += 1;
            match marks.get_mut(i) {
                Some(mark) if *mark => *mark = false,
                _ => {
                    if let Some(obj) = slot.obj.take() {
                        // What the object owned, then its slot.
                        mem.release(freed(i as u32, &obj));
                        mem.give_back(Self::SLOT);
                        slot.generation = (slot.generation + 1) & 0x7fff_ffff;
                        self.free.push(i as u32);
                    }
                }
            }
        }
        true
    }
}

/// Gives a new (or revived) object at `idx` its mark: alive for the rest
/// of a cycle that is marking; during a sweep, kept by it if its slot is
/// still to come (the sweep then clears the mark). True when the collector
/// must still trace what the object holds.
#[inline]
fn mark_new(marks: &mut Vec<bool>, swept: u32, idx: u32, phase: Phase) -> bool {
    let i = idx as usize;
    if marks.len() <= i {
        marks.resize(i + 1, false);
    }
    marks[i] = match phase {
        Phase::Pause => false,
        Phase::Mark => true,
        Phase::Sweep => idx >= swept,
    };
    phase == Phase::Mark
}

#[inline]
fn is_set(marks: &[bool], idx: u32) -> bool {
    marks.get(idx as usize).copied().unwrap_or(false)
}

/// Sets the mark of `idx`; true if it was not marked before.
#[inline]
fn set_mark(marks: &mut [bool], idx: u32) -> bool {
    match marks.get_mut(idx as usize) {
        Some(mark) if !*mark => {
            *mark = true;
            true
        }
        _ => false,
    }
}

/// Strings this long or shorter keep their bytes in their slot.
const INLINE: usize = 18;

/// The end of a chain of the intern table.
const NONE: u32 = u32::MAX;

/// A string, in its arena slot. Interned strings (up to `SHORT_STRING`
/// bytes) keep no hash: the intern table works it out again from the
/// bytes when it needs it, so the slot has room for 18 of them.
pub(crate) enum LuaStr {
    /// Interned, up to `INLINE` bytes: the slot is the whole string.
    Inline {
        /// The next string of its chain in the intern table.
        link: u32,
        len: u8,
        bytes: [u8; INLINE],
    },
    /// Longer, in a block shared with those that hold it (the library's
    /// functions, the host). Up to `SHORT_STRING` bytes it is interned and
    /// `word` is its link; longer, it is not, and `word` is its hash,
    /// worked out when first needed (0 until then), as C Lua does, so a
    /// large string never used as a key is never read through.
    Shared { word: Cell<u32>, rc: Rc<[u8]> },
}
// The size with 64-bit pointers; with 32-bit ones it is smaller.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Slot<LuaStr>>() == 32);

impl LuaStr {
    #[inline]
    pub(crate) fn bytes(&self) -> &[u8] {
        match self {
            LuaStr::Inline { len, bytes, .. } => bytes.get(..usize::from(*len)).unwrap_or_default(),
            LuaStr::Shared { rc, .. } => rc,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            LuaStr::Inline { len, .. } => usize::from(*len),
            LuaStr::Shared { rc, .. } => rc.len(),
        }
    }

    /// Whether a long string's hash is worked out already.
    #[inline]
    pub(crate) fn hashed(&self) -> bool {
        matches!(self, LuaStr::Shared { word, rc } if rc.len() > SHORT_STRING && word.get() != 0)
    }

    /// The string's hash under `seed` (the heap's): a long string keeps it.
    #[inline]
    pub(crate) fn hash(&self, seed: u64) -> u64 {
        match self {
            LuaStr::Shared { word, rc } if rc.len() > SHORT_STRING => {
                if word.get() == 0 {
                    word.set(intern_hash(seed, rc).max(1));
                }
                u64::from(word.get())
            }
            s => u64::from(intern_hash(seed, s.bytes())),
        }
    }

    /// An interned string's link: the next string of its chain.
    fn link(&self) -> Option<u32> {
        match self {
            LuaStr::Inline { link, .. } => Some(*link),
            LuaStr::Shared { word, rc } if rc.len() <= SHORT_STRING => Some(word.get()),
            LuaStr::Shared { .. } => None,
        }
    }

    fn set_link(&mut self, to: u32) {
        match self {
            LuaStr::Inline { link, .. } => *link = to,
            LuaStr::Shared { word, rc } if rc.len() <= SHORT_STRING => word.set(to),
            LuaStr::Shared { .. } => {}
        }
    }

    /// The bytes, to hold while the heap changes: copied when they fit in
    /// the slot, else shared.
    pub(crate) fn held(&self) -> HeldStr {
        match self {
            LuaStr::Inline { len, bytes, .. } => HeldStr::Inline(*len, *bytes),
            LuaStr::Shared { rc, .. } => HeldStr::Shared(rc.clone()),
        }
    }

    /// The bytes the host shares: those of a string in a block.
    pub(crate) fn shared(&self) -> Option<&Rc<[u8]>> {
        match self {
            LuaStr::Inline { .. } => None,
            LuaStr::Shared { rc, .. } => Some(rc),
        }
    }

    /// The bytes the string owns outside its slot, for the memory count.
    fn heap_size(&self) -> usize {
        match self {
            LuaStr::Inline { .. } => 0,
            LuaStr::Shared { rc, .. } => rc.len() + 2 * size_of::<usize>(),
        }
    }
}

/// Equal bytes.
impl PartialEq for LuaStr {
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }
}

/// A string's bytes held apart from the heap, so the heap may change
/// meanwhile: copied when they fit in a slot, else shared.
#[derive(Clone, Debug)]
pub(crate) enum HeldStr {
    Inline(u8, [u8; INLINE]),
    Shared(Rc<[u8]>),
}

impl HeldStr {
    pub(crate) fn new(bytes: &[u8]) -> HeldStr {
        let mut copy = [0; INLINE];
        match copy.get_mut(..bytes.len()) {
            Some(to) => {
                to.copy_from_slice(bytes);
                HeldStr::Inline(bytes.len() as u8, copy)
            }
            None => HeldStr::Shared(Rc::from(bytes)),
        }
    }
}

impl std::ops::Deref for HeldStr {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            HeldStr::Inline(len, bytes) => bytes.get(..usize::from(*len)).unwrap_or_default(),
            HeldStr::Shared(rc) => rc,
        }
    }
}

pub(crate) struct Closure {
    pub proto: Rc<Proto>,
    /// Shared with the frames that run it, so they need not look it up.
    pub upvals: Rc<[UpvalRef]>,
}

impl Closure {
    fn upval_bytes(count: usize) -> usize {
        2 * size_of::<usize>() + count * size_of::<UpvalRef>()
    }
}

pub(crate) enum Upval {
    /// Still a variable on a stack: of the thread with this id, at this
    /// index.
    Open {
        thread: u32,
        slot: u32,
    },
    Closed(Value),
}

/// A coroutine object: the id of its thread, whose stack and frames the
/// VM keeps.
pub(crate) struct Coroutine {
    pub id: u32,
}

/// A function written in Rust.
pub(crate) struct Native {
    pub kind: NativeKind,
    /// Values the function keeps, which the collector traces.
    pub upvals: Box<[Value]>,
    /// How many of them the debug library shows (`getupvalue` and the
    /// like): as many as C Lua's function has, so the state moonlet keeps
    /// where C Lua keeps none stays out of sight.
    pub shown: u8,
    /// Its name, qualified (`string.rep`) for a library's: read only by
    /// the fuzzer's coverage. Messages and tracebacks find a function in
    /// the loaded modules, as C Lua does.
    #[cfg_attr(not(feature = "coverage"), allow(dead_code))]
    pub name: std::borrow::Cow<'static, str>,
}

#[derive(Clone)]
pub(crate) enum NativeKind {
    /// A library function of the engine, with direct access to the state.
    Builtin(crate::vm::Builtin),
    /// A function of the host, called with the state released.
    Host(Rc<crate::api::HostFn>),
}

/// A seeded hash of bytes: fast, and with a seed a script cannot learn, so
/// it cannot choose keys that collide.
pub(crate) fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut h = seed ^ (bytes.len() as u64).wrapping_mul(K);
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
        h = (h ^ u64::from_le_bytes(*word)).wrapping_mul(K);
        h ^= h >> 29;
    }
    if !rest.is_empty() {
        // The tail's bytes at the bottom of a word, as a copy into a zeroed
        // word would put them, from reads of fixed size, which need no call:
        // the last 8 bytes, overlapping the words before, shifted down; in a
        // shorter string, its first and last 4 bytes, or its first, middle
        // and last byte, each at its place (where reads overlap, the same
        // byte meets itself).
        let word = if let Some(last) = bytes.last_chunk::<8>() {
            u64::from_le_bytes(*last) >> (64 - 8 * rest.len())
        } else if let (Some(first), Some(last)) =
            (bytes.first_chunk::<4>(), bytes.last_chunk::<4>())
        {
            u64::from(u32::from_le_bytes(*first))
                | u64::from(u32::from_le_bytes(*last)) << (8 * (bytes.len() - 4))
        } else {
            let at = |i: usize| u64::from(bytes.get(i).copied().unwrap_or(0)) << (8 * i);
            at(0) | at(bytes.len() / 2) | at(bytes.len() - 1)
        };
        h = (h ^ word).wrapping_mul(K);
        h ^= h >> 29;
    }
    h ^ (h >> 32)
}

/// Compiled code the heap counts, with the bytes counted for it: a
/// function, or what the functions of a chunk share. The size is a `u32`
/// so that an entry stays two words: one more in `Heap` moves the fields
/// of `Vm` after it, which the loop reads.
pub(crate) enum Compiled {
    Function(Weak<Proto>, u32),
    Chunk(Weak<Chunk>, u32),
}
const _: () = assert!(size_of::<Compiled>() <= 16);

/// Whether weak tables may lose this value: objects with an explicit
/// construction. Strings and numbers are values and are never removed.
fn is_collectable(v: Value) -> bool {
    matches!(
        v,
        Value::Table(_) | Value::Closure(_) | Value::Native(_) | Value::Thread(_)
    )
}

/// The hasher of maps whose keys are seeded hashes already: it passes
/// them on.
#[derive(Clone, Copy, Default)]
pub(crate) struct KeyIsHash;

pub(crate) struct KeyIsHashHasher(u64);

impl Hasher for KeyIsHashHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        // Only `u64` keys are hashed; this is for completeness.
        self.0 = hash_bytes(self.0, bytes);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

impl BuildHasher for KeyIsHash {
    type Hasher = KeyIsHashHasher;
    fn build_hasher(&self) -> KeyIsHashHasher {
        KeyIsHashHasher(0)
    }
}

/// The hash an interned string keeps, and a long string as a key.
fn intern_hash(seed: u64, bytes: &[u8]) -> u32 {
    hash_bytes(seed, bytes) as u32
}

/// A random seed from the standard library's own source of randomness.
fn random_seed() -> u64 {
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// Where the collector is in its cycle.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    /// Not collecting.
    Pause,
    /// Tracing, a step at a time, from the roots taken at the start; the
    /// write barriers are on.
    Mark,
    /// Freeing what was not reached, a step at a time.
    Sweep,
}

/// Tables with more entries than this are traced a part at a time, so
/// one large table does not make one long step.
const TABLE_PART: usize = 1024;

/// An object to trace.
#[derive(Clone, Copy)]
enum Gray {
    Table(u32),
    /// A large table traced up to position `from` while its entries had
    /// moved `moves` times.
    TablePart {
        idx: u32,
        from: u32,
        moves: u32,
    },
    Closure(u32),
    Upval(u32),
    Native(u32),
    Thread(u32),
}

/// The collector's state: where it is, the marks (one per arena slot) and
/// the objects still to trace. Apart from the arenas, so the VM can pass a
/// write barrier while it holds an object borrowed from one.
pub(crate) struct Gc {
    pub phase: Phase,
    strings: Vec<bool>,
    tables: Vec<bool>,
    closures: Vec<bool>,
    upvals: Vec<bool>,
    natives: Vec<bool>,
    threads: Vec<bool>,
    gray: Vec<Gray>,
    /// Per table slot: registered for finalization (`__gc`).
    fin: Vec<bool>,
}

impl Gc {
    /// Marks a value; an object holding others becomes gray.
    pub(crate) fn mark(&mut self, v: Value) {
        match v {
            Value::Str(s) => {
                set_mark(&mut self.strings, s.idx);
            }
            Value::Table(t) => {
                if set_mark(&mut self.tables, t.idx) {
                    self.gray.push(Gray::Table(t.idx));
                }
            }
            Value::Closure(c) => {
                if set_mark(&mut self.closures, c.idx) {
                    self.gray.push(Gray::Closure(c.idx));
                }
            }
            Value::Native(n) => {
                if set_mark(&mut self.natives, n.idx) {
                    self.gray.push(Gray::Native(n.idx));
                }
            }
            Value::Thread(t) => {
                if set_mark(&mut self.threads, t.idx) {
                    self.gray.push(Gray::Thread(t.idx));
                }
            }
            Value::Nil | Value::Bool(_) | Value::Int(_) | Value::Float(_) => {}
        }
    }

    pub(crate) fn mark_upval(&mut self, u: UpvalRef) {
        if set_mark(&mut self.upvals, u.idx) {
            self.gray.push(Gray::Upval(u.idx));
        }
    }

    /// The write barrier of tables: while marking, what is stored into a
    /// table the collector has reached is reached too, so a traced table
    /// never holds an object the sweep would free.
    #[inline(always)]
    pub(crate) fn barrier_table(&mut self, t: TableRef, k: Value, v: Value) {
        if self.phase == Phase::Mark {
            self.barrier_table_marking(t, k, v);
        }
    }

    /// Whether a store into table `t` needs the barrier now: for the
    /// interpreter's fast path, which leaves such a store to the slow path.
    #[inline(always)]
    pub(crate) fn table_store_needs_barrier(&self, t: TableRef) -> bool {
        self.phase == Phase::Mark && is_set(&self.tables, t.idx)
    }

    /// `t[k] = v` with no call (`Table::set_hot`); false, with nothing
    /// done, when it needs more (`__newindex`, a new slot, a barrier while
    /// the collector marks): the slow path. It takes the heap's parts, as
    /// the interpreter holds others, and the seed by reference: only a
    /// string key reads it.
    #[inline(always)]
    pub(crate) fn store_hot(
        &self,
        tables: &mut Arena<Table>,
        seed: &u64,
        t: TableRef,
        k: Value,
        v: Value,
    ) -> bool {
        !self.table_store_needs_barrier(t)
            && tables.get_mut(t.idx, t.generation).set_hot(k, v, *seed)
    }

    /// Whether a store into closed upvalue `u` needs the barrier now.
    #[inline(always)]
    pub(crate) fn upval_store_needs_barrier(&self, u: UpvalRef) -> bool {
        self.phase == Phase::Mark && is_set(&self.upvals, u.idx)
    }

    #[cold]
    #[inline(never)]
    fn barrier_table_marking(&mut self, t: TableRef, k: Value, v: Value) {
        if is_set(&self.tables, t.idx) {
            self.mark(k);
            self.mark(v);
        }
    }

    /// The write barrier of upvalues, as for tables.
    #[inline(always)]
    pub(crate) fn barrier_upval(&mut self, u: UpvalRef, v: Value) {
        if self.phase == Phase::Mark {
            self.barrier_upval_marking(u, v);
        }
    }

    #[cold]
    #[inline(never)]
    fn barrier_upval_marking(&mut self, u: UpvalRef, v: Value) {
        if is_set(&self.upvals, u.idx) {
            self.mark(v);
        }
    }

    pub(crate) fn is_marked(&self, v: Value) -> bool {
        match v {
            Value::Table(r) => is_set(&self.tables, r.idx),
            Value::Closure(r) => is_set(&self.closures, r.idx),
            Value::Native(r) => is_set(&self.natives, r.idx),
            Value::Thread(r) => is_set(&self.threads, r.idx),
            Value::Str(r) => is_set(&self.strings, r.idx),
            _ => true,
        }
    }
}

pub(crate) struct Heap {
    pub mem: Mem,
    pub gc: Gc,
    pub seed: u64,
    pub strings: Arena<LuaStr>,
    pub tables: Arena<Table>,
    pub closures: Arena<Closure>,
    pub upvals: Arena<Upval>,
    pub natives: Arena<Native>,
    pub threads: Arena<Coroutine>,
    /// Coroutine objects marked since the VM last looked: it traces their
    /// stacks, which the heap cannot see.
    pub thread_queue: Vec<u32>,
    /// Threads that open upvalues traced so far live on.
    pub upval_threads: Vec<u32>,
    /// Ids of coroutines the last sweep freed.
    pub freed_threads: Vec<u32>,
    /// The string `__mode`, to find weak tables.
    pub mode_key: Option<StrRef>,
    /// The string `__gc`, to find finalizers.
    pub gc_key: Option<StrRef>,
    /// Tables registered for finalization, in the order of registration.
    pub finobj: Vec<TableRef>,
    /// Tables found unreachable whose finalizers are to run, in the order
    /// to run them; kept alive until they have.
    pub tobefnz: std::collections::VecDeque<TableRef>,
    /// Weak tables found while marking: index, weak keys, weak values.
    weak: Vec<(u32, bool, bool)>,
    /// The interned strings: the first of each chain (`NONE` for none), by
    /// the low bits of the hash, the chains running through the strings'
    /// links. Each string keeps its hash, so growing hashes nothing again.
    intern: Vec<u32>,
    /// The strings in the chains; the table doubles before it would hold
    /// more than it has chains.
    interned: usize,
    /// Compiled code, each function by itself (a chunk's main function
    /// often goes before the functions made in it) and each chunk's
    /// shared part; freed when nothing holds it any more.
    compiled: Vec<Compiled>,
    /// Bumped at each collection, so a prototype is traced once.
    pub epoch: u32,
    /// How much the heap grows before a new cycle, in percent of what was
    /// alive after the last (`collectgarbage("setpause")`).
    pub pause: u32,
    /// The speed of the collector relative to allocation, in percent
    /// (`collectgarbage("setstepmul")`).
    pub stepmul: u32,
}

impl Heap {
    pub(crate) fn new() -> Self {
        let seed = random_seed();
        Heap {
            mem: Mem {
                used: 0,
                #[cfg(test)]
                thread_bytes: 0,
                reserved: 0,
                limit: usize::MAX,
                threshold: 256 << 10,
            },
            gc: Gc {
                phase: Phase::Pause,
                strings: Vec::new(),
                tables: Vec::new(),
                closures: Vec::new(),
                upvals: Vec::new(),
                natives: Vec::new(),
                threads: Vec::new(),
                gray: Vec::new(),
                fin: Vec::new(),
            },
            seed,
            strings: Arena::new(),
            tables: Arena::new(),
            closures: Arena::new(),
            upvals: Arena::new(),
            natives: Arena::new(),
            threads: Arena::new(),
            thread_queue: Vec::new(),
            upval_threads: Vec::new(),
            freed_threads: Vec::new(),
            mode_key: None,
            gc_key: None,
            finobj: Vec::new(),
            tobefnz: std::collections::VecDeque::new(),
            weak: Vec::new(),
            intern: Vec::new(),
            interned: 0,
            compiled: Vec::new(),
            epoch: 0,
            pause: 200,
            stepmul: 100,
        }
    }

    // ---- strings ----

    pub(crate) fn new_str(&mut self, bytes: &[u8]) -> Result<StrRef, MemoryError> {
        if bytes.len() > SHORT_STRING {
            return self.insert_long(Rc::from(bytes));
        }
        let h = intern_hash(self.seed, bytes);
        if let Some(found) = self.interned(bytes, h) {
            return Ok(found);
        }
        self.insert_short(bytes, h)
    }

    /// A string from bytes the host holds: a long one shares them.
    pub(crate) fn new_str_rc(&mut self, rc: Rc<[u8]>) -> Result<StrRef, MemoryError> {
        if rc.len() <= SHORT_STRING {
            return self.new_str(&rc);
        }
        self.insert_long(rc)
    }

    /// The interned string with these bytes and hash `h`, given its mark
    /// for this cycle (it is in use again), if there is one.
    fn interned(&mut self, bytes: &[u8], h: u32) -> Option<StrRef> {
        let found = self.find_interned(bytes, h)?;
        mark_new(
            &mut self.gc.strings,
            self.strings.swept,
            found.idx,
            self.gc.phase,
        );
        Some(found)
    }

    fn find_interned(&self, bytes: &[u8], h: u32) -> Option<StrRef> {
        // An empty table's mask is all ones, which finds no chain; a chain
        // ends at `NONE`, which finds no slot.
        let mut at = *self
            .intern
            .get(h as usize & self.intern.len().wrapping_sub(1))?;
        while let Some(slot) = self.strings.slots.get(at as usize) {
            let s = slot.obj.as_ref()?;
            if s.bytes() == bytes {
                return Some(StrRef::new(at, slot.generation, false));
            }
            at = s.link()?;
        }
        None
    }

    /// A long string and the buffer it comes from coexist briefly.
    pub(crate) fn check_str_buffer(&self, bytes: &Vec<u8>) -> Result<(), MemoryError> {
        if bytes.len() > SHORT_STRING {
            let both = bytes
                .capacity()
                .saturating_add(bytes.len() + 2 * size_of::<usize>());
            if self.mem.total().saturating_add(both) > self.mem.limit {
                return Err(MemoryError);
            }
        }
        Ok(())
    }

    pub(crate) fn new_str_vec(&mut self, bytes: Vec<u8>) -> Result<StrRef, MemoryError> {
        self.check_str_buffer(&bytes)?;
        self.new_str(&bytes)
    }

    fn insert_short(&mut self, bytes: &[u8], hash: u32) -> Result<StrRef, MemoryError> {
        if self.interned >= self.intern.len() {
            self.grow_intern()?;
        }
        let bucket = hash as usize & (self.intern.len() - 1);
        let link = self.intern[bucket];
        let s = if bytes.len() <= INLINE {
            let mut inline = [0; INLINE];
            inline[..bytes.len()].copy_from_slice(bytes);
            LuaStr::Inline {
                link,
                len: bytes.len() as u8,
                bytes: inline,
            }
        } else {
            LuaStr::Shared {
                word: Cell::new(link),
                rc: Rc::from(bytes),
            }
        };
        let size = s.heap_size();
        self.mem.charge(size)?;
        let (idx, generation) = match self.strings.insert(s, &mut self.mem) {
            Ok(at) => at,
            Err(e) => {
                self.mem.release(size);
                return Err(e);
            }
        };
        mark_new(&mut self.gc.strings, self.strings.swept, idx, self.gc.phase);
        self.intern[bucket] = idx;
        self.interned += 1;
        Ok(StrRef::new(idx, generation, false))
    }

    /// Doubles the intern table, counted, and moves each string to its
    /// chain there, hashing it again.
    fn grow_intern(&mut self) -> Result<(), MemoryError> {
        let before = self.intern.len();
        let after = (before * 2).max(64);
        self.mem.resize(before, after, size_of::<u32>())?;
        let mut heads = vec![NONE; after];
        for head in std::mem::take(&mut self.intern) {
            let mut at = head;
            while let Some(s) = self.strings.at_mut(at) {
                let Some(next) = s.link() else {
                    break;
                };
                let bucket = intern_hash(self.seed, s.bytes()) as usize & (after - 1);
                s.set_link(heads[bucket]);
                heads[bucket] = at;
                at = next;
            }
        }
        self.intern = heads;
        Ok(())
    }

    fn insert_long(&mut self, bytes: Rc<[u8]>) -> Result<StrRef, MemoryError> {
        let s = LuaStr::Shared {
            word: Cell::new(0),
            rc: bytes,
        };
        let size = s.heap_size();
        self.mem.charge(size)?;
        match self.strings.insert(s, &mut self.mem) {
            Ok((idx, generation)) => {
                mark_new(&mut self.gc.strings, self.strings.swept, idx, self.gc.phase);
                Ok(StrRef::new(idx, generation, true))
            }
            Err(e) => {
                self.mem.release(size);
                Err(e)
            }
        }
    }

    /// The interned string with these bytes, if there is one: a short
    /// string that does not exist cannot be a key of any table.
    pub(crate) fn str_ref(&self, bytes: &[u8]) -> Option<StrRef> {
        if bytes.len() > SHORT_STRING {
            return None;
        }
        self.find_interned(bytes, intern_hash(self.seed, bytes))
    }

    #[inline]
    pub(crate) fn str(&self, r: StrRef) -> &LuaStr {
        self.strings.get(r.idx, r.generation())
    }

    #[inline]
    pub(crate) fn bytes(&self, r: StrRef) -> &[u8] {
        self.strings.get(r.idx, r.generation()).bytes()
    }

    /// Whether two strings hold the same bytes.
    #[inline]
    pub(crate) fn str_eq(&self, a: StrRef, b: StrRef) -> bool {
        if a == b {
            return true;
        }
        if !(a.is_long() && b.is_long()) {
            return false;
        }
        let (a, b) = (self.str(a), self.str(b));
        if a.len() != b.len() {
            return false;
        }
        // Hashes known on both sides can tell a difference at once; else
        // the bytes, which stop at the first difference.
        if a.hashed() && b.hashed() && a.hash(self.seed) != b.hash(self.seed) {
            return false;
        }
        self.strings.add_work(a.len());
        a == b
    }

    // ---- other objects ----

    pub(crate) fn new_table(&mut self, narr: usize, nhash: usize) -> Result<TableRef, MemoryError> {
        let table = Table::with_capacity(narr, nhash, &mut self.mem)?;
        let size = table.heap_size();
        match self.tables.insert(table, &mut self.mem) {
            Ok((idx, generation)) => {
                // Empty: what is stored in it later passes the barrier.
                mark_new(&mut self.gc.tables, self.tables.swept, idx, self.gc.phase);
                if let Some(f) = self.gc.fin.get_mut(idx as usize) {
                    *f = false;
                }
                Ok(TableRef { idx, generation })
            }
            Err(e) => {
                self.mem.release(size);
                Err(e)
            }
        }
    }

    #[inline]
    pub(crate) fn table(&self, r: TableRef) -> &Table {
        self.tables.get(r.idx, r.generation)
    }

    #[inline]
    pub(crate) fn table_mut(&mut self, r: TableRef) -> &mut Table {
        self.tables.get_mut(r.idx, r.generation)
    }

    pub(crate) fn new_closure(
        &mut self,
        proto: Rc<Proto>,
        upvals: Rc<[UpvalRef]>,
    ) -> Result<ClosureRef, MemoryError> {
        let size = Closure::upval_bytes(upvals.len());
        self.mem.charge(size)?;
        match self
            .closures
            .insert(Closure { proto, upvals }, &mut self.mem)
        {
            Ok((idx, generation)) => {
                if mark_new(
                    &mut self.gc.closures,
                    self.closures.swept,
                    idx,
                    self.gc.phase,
                ) {
                    self.gc.gray.push(Gray::Closure(idx));
                }
                Ok(ClosureRef { idx, generation })
            }
            Err(e) => {
                self.mem.release(size);
                Err(e)
            }
        }
    }

    #[inline]
    pub(crate) fn closure(&self, r: ClosureRef) -> &Closure {
        self.closures.get(r.idx, r.generation)
    }

    pub(crate) fn new_upval(&mut self, upval: Upval) -> Result<UpvalRef, MemoryError> {
        let (idx, generation) = self.upvals.insert(upval, &mut self.mem)?;
        if mark_new(&mut self.gc.upvals, self.upvals.swept, idx, self.gc.phase) {
            self.gc.gray.push(Gray::Upval(idx));
        }
        Ok(UpvalRef { idx, generation })
    }

    #[inline]
    pub(crate) fn upval(&self, r: UpvalRef) -> &Upval {
        self.upvals.get(r.idx, r.generation)
    }

    #[inline]
    pub(crate) fn upval_mut(&mut self, r: UpvalRef) -> &mut Upval {
        self.upvals.get_mut(r.idx, r.generation)
    }

    pub(crate) fn new_thread(&mut self, id: u32) -> Result<ThreadRef, MemoryError> {
        let (idx, generation) = self.threads.insert(Coroutine { id }, &mut self.mem)?;
        if mark_new(&mut self.gc.threads, self.threads.swept, idx, self.gc.phase) {
            self.gc.gray.push(Gray::Thread(idx));
        }
        Ok(ThreadRef { idx, generation })
    }

    #[inline]
    pub(crate) fn thread(&self, r: ThreadRef) -> &Coroutine {
        self.threads.get(r.idx, r.generation)
    }

    /// The id of the thread of the coroutine object at arena index `idx`.
    pub(crate) fn thread_id_at(&self, idx: u32) -> Option<u32> {
        self.threads.at(idx).map(|c| c.id)
    }

    pub(crate) fn new_native(&mut self, native: Native) -> Result<NativeRef, MemoryError> {
        let size = native.upvals.len() * size_of::<Value>();
        self.mem.charge(size)?;
        match self.natives.insert(native, &mut self.mem) {
            Ok((idx, generation)) => {
                if mark_new(&mut self.gc.natives, self.natives.swept, idx, self.gc.phase) {
                    self.gc.gray.push(Gray::Native(idx));
                }
                Ok(NativeRef { idx, generation })
            }
            Err(e) => {
                self.mem.release(size);
                Err(e)
            }
        }
    }

    #[inline]
    pub(crate) fn native_mut(&mut self, r: NativeRef) -> &mut Native {
        self.natives.get_mut(r.idx, r.generation)
    }

    #[inline]
    pub(crate) fn native(&self, r: NativeRef) -> &Native {
        self.natives.get(r.idx, r.generation)
    }

    /// Counts a newly compiled chunk: each function by itself, and what
    /// they share, each with its entry here.
    pub(crate) fn add_proto(&mut self, proto: &Rc<Proto>) -> Result<(), MemoryError> {
        // Past a `u32`, a part is past any limit worth keeping.
        fn charge(mem: &mut Mem, size: usize) -> Result<u32, MemoryError> {
            let size = u32::try_from(size + size_of::<Compiled>()).map_err(|_| MemoryError)?;
            mem.charge(size as usize)?;
            Ok(size)
        }
        fn each(heap: &mut Heap, p: &Rc<Proto>) -> Result<(), MemoryError> {
            let size = charge(&mut heap.mem, p.heap_size())?;
            heap.compiled
                .push(Compiled::Function(Rc::downgrade(p), size));
            p.protos.iter().try_for_each(|inner| each(heap, inner))
        }
        let size = charge(&mut self.mem, proto.chunk.heap_size())?;
        self.compiled
            .push(Compiled::Chunk(Rc::downgrade(&proto.chunk), size));
        each(self, proto)
    }

    /// Raw equality: what `rawequal` and table keys use.
    #[inline]
    pub(crate) fn raw_eq(&self, a: Value, b: Value) -> bool {
        match (a, b) {
            (Value::Nil, Value::Nil) => true,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Int(x), Value::Int(y)) => x == y,
            (Value::Float(x), Value::Float(y)) => x == y,
            (Value::Int(i), Value::Float(f)) | (Value::Float(f), Value::Int(i)) => {
                crate::number::eq_int_float(i, f)
            }
            (Value::Str(x), Value::Str(y)) => self.str_eq(x, y),
            (Value::Table(x), Value::Table(y)) => x == y,
            (Value::Closure(x), Value::Closure(y)) => x == y,
            (Value::Native(x), Value::Native(y)) => x == y,
            (Value::Thread(x), Value::Thread(y)) => x == y,
            _ => false,
        }
    }

    // ---- the collector ----

    /// Starts a cycle: clears all marks. The caller then marks the roots.
    pub(crate) fn start_collection(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        let gc = &mut self.gc;
        for (marks, len) in [
            (&mut gc.strings, self.strings.slots.len()),
            (&mut gc.tables, self.tables.slots.len()),
            (&mut gc.closures, self.closures.slots.len()),
            (&mut gc.upvals, self.upvals.slots.len()),
            (&mut gc.natives, self.natives.slots.len()),
            (&mut gc.threads, self.threads.slots.len()),
        ] {
            marks.clear();
            marks.resize(len, false);
        }
        self.strings.swept = 0;
        self.tables.swept = 0;
        self.closures.swept = 0;
        self.upvals.swept = 0;
        self.natives.swept = 0;
        self.threads.swept = 0;
        gc.gray.clear();
        gc.phase = Phase::Mark;
        self.thread_queue.clear();
        self.upval_threads.clear();
        self.weak.clear();
    }

    #[inline]
    pub(crate) fn barrier_table(&mut self, t: TableRef, k: Value, v: Value) {
        self.gc.barrier_table(t, k, v);
    }

    #[inline]
    pub(crate) fn barrier_upval(&mut self, u: UpvalRef, v: Value) {
        self.gc.barrier_upval(u, v);
    }

    /// Marks a root.
    pub(crate) fn mark(&mut self, v: Value) {
        self.gc.mark(v);
    }

    /// The barrier for what the debug library stores into an object the
    /// collector may have traced (a native's upvalue, a closure's joined
    /// upvalue): while marking, it is reached too.
    pub(crate) fn barrier_stored(&mut self, v: Value, u: Option<UpvalRef>) {
        if self.gc.phase == Phase::Mark {
            self.gc.mark(v);
            if let Some(u) = u {
                self.gc.mark_upval(u);
            }
        }
    }

    pub(crate) fn closure_mut(&mut self, r: ClosureRef) -> &mut Closure {
        self.closures.get_mut(r.idx, r.generation)
    }

    pub(crate) fn mark_upval(&mut self, u: UpvalRef) {
        self.gc.mark_upval(u);
    }

    pub(crate) fn mark_table(&mut self, t: TableRef) {
        self.gc.mark(Value::Table(t));
    }

    /// Traces gray objects until `budget` units of work are spent (a unit
    /// is about one value looked at). Stacks are left to the VM, through
    /// `thread_queue` and `upval_threads`. True when nothing is gray.
    pub(crate) fn propagate_some(&mut self, budget: &mut usize) -> bool {
        let mut scratch: Vec<Value> = Vec::new();
        while *budget > 0 {
            let Some(gray) = self.gc.gray.pop() else {
                return true;
            };
            scratch.clear();
            match gray {
                Gray::Table(i) | Gray::TablePart { idx: i, .. } => {
                    if let Some(t) = self.tables.at(i) {
                        let (weak_keys, weak_values) = self.weakness(t);
                        if !(weak_keys || weak_values) {
                            // Entries that moved may have moved behind the
                            // position reached: then trace again from 0.
                            let from = match gray {
                                Gray::TablePart { from, moves, .. } if moves == t.moves => {
                                    crate::cov::hit_str("gc: table part");
                                    from as usize
                                }
                                _ => 0,
                            };
                            // Positions are kept as u32: a table with more
                            // is traced whole.
                            let part = if t.positions() <= u32::MAX as usize {
                                TABLE_PART
                            } else {
                                usize::MAX
                            };
                            if let Some(next) = t.values_for_gc_part(from, part, &mut scratch) {
                                self.gc.gray.push(Gray::TablePart {
                                    idx: i,
                                    from: next as u32,
                                    moves: t.moves,
                                });
                            }
                        } else {
                            // Strings are never removed from weak tables, so
                            // they stay alive; objects only through strong
                            // parts (and an ephemeron's value through its key).
                            // Dead entries keep nothing alive.
                            self.weak.push((i, weak_keys, weak_values));
                            if let Some(m) = t.meta {
                                scratch.push(Value::Table(m));
                            }
                            // A table weak both ways keeps nothing alive; the
                            // strings of the entries that stay are marked
                            // when the weak tables are cleared.
                            let entries = t.entries().take(if weak_keys && weak_values {
                                0
                            } else {
                                usize::MAX
                            });
                            for (k, v) in entries {
                                if !weak_keys || !is_collectable(k) {
                                    scratch.push(k);
                                }
                                let key_alive = !is_collectable(k) || self.gc.is_marked(k);
                                if (!weak_values || !is_collectable(v))
                                    && (!weak_keys || key_alive || !is_collectable(v))
                                {
                                    scratch.push(v);
                                }
                            }
                        }
                    }
                }
                Gray::Closure(i) => {
                    let mut ups = Vec::new();
                    if let Some(c) = self.closures.at(i) {
                        ups.extend_from_slice(&c.upvals);
                        c.proto.constants_for_gc(self.epoch, &mut scratch);
                    }
                    *budget = budget.saturating_sub(ups.len());
                    for u in ups {
                        self.gc.mark_upval(u);
                    }
                }
                Gray::Upval(i) => match self.upvals.at(i) {
                    Some(Upval::Closed(v)) => scratch.push(*v),
                    Some(Upval::Open { thread, .. }) => self.upval_threads.push(*thread),
                    None => {}
                },
                Gray::Thread(i) => self.thread_queue.push(i),
                Gray::Native(i) => {
                    if let Some(n) = self.natives.at(i) {
                        scratch.extend_from_slice(&n.upvals);
                    }
                }
            }
            *budget = budget.saturating_sub(1 + scratch.len());
            for &v in &scratch {
                self.gc.mark(v);
            }
        }
        self.gc.gray.is_empty()
    }

    /// Traces everything still gray, and the values of ephemerons whose
    /// keys turn out to be alive.
    /// Marks until nothing is gray; the units of work done.
    pub(crate) fn propagate(&mut self) -> usize {
        let mut work = 0usize;
        loop {
            let mut all = usize::MAX;
            self.propagate_some(&mut all);
            work = work.saturating_add(usize::MAX - all);
            self.mark_ephemerons();
            if self.gc.gray.is_empty() {
                break;
            }
        }
        work
    }

    /// The slots of the weak tables found this cycle, which clearing them
    /// looks at.
    pub(crate) fn weak_slots(&self) -> usize {
        self.weak
            .iter()
            .filter_map(|&(i, _, _)| self.tables.at(i))
            .map(|t| t.positions())
            .sum()
    }

    /// Whether a table's metatable makes its keys or values weak.
    fn weakness(&self, t: &Table) -> (bool, bool) {
        let (Some(m), Some(key)) = (t.meta, self.mode_key) else {
            return (false, false);
        };
        let Some(meta) = self.tables.at(m.idx) else {
            return (false, false);
        };
        match meta.get_str(key, &self.strings, self.seed) {
            Value::Str(s) => match self.strings.at(s.idx) {
                Some(mode) => (mode.bytes().contains(&b'k'), mode.bytes().contains(&b'v')),
                None => (false, false),
            },
            _ => (false, false),
        }
    }

    /// Marks the values of weak-key tables whose keys are alive.
    fn mark_ephemerons(&mut self) {
        let mut found = Vec::new();
        for &(i, weak_keys, weak_values) in &self.weak {
            if !weak_keys || weak_values {
                continue;
            }
            let Some(t) = self.tables.at(i) else { continue };
            for (k, v) in t.entries() {
                if is_collectable(v) && !self.gc.is_marked(v) && self.gc.is_marked(k) {
                    found.push(v);
                }
            }
        }
        for v in found {
            self.gc.mark(v);
        }
    }

    /// How many weak tables marking has found so far.
    pub(crate) fn weak_found(&self) -> usize {
        self.weak.len()
    }

    /// Clears the entries of weak tables (from the `from`th found) whose
    /// values were not reached; before the sweep frees them.
    pub(crate) fn clear_weak_values(&mut self, from: usize) {
        self.clear_weak(from, |gc, weak_keys, weak_values, k, v| {
            let _ = (weak_keys, k);
            weak_values && is_collectable(v) && !gc.is_marked(v)
        });
    }

    /// Clears the entries of weak-key tables whose keys were not reached.
    pub(crate) fn clear_weak_keys(&mut self) {
        self.clear_weak(0, |gc, weak_keys, weak_values, k, v| {
            let _ = (weak_values, v);
            weak_keys && is_collectable(k) && !gc.is_marked(k)
        });
    }

    fn clear_weak(&mut self, from: usize, doomed: impl Fn(&Gc, bool, bool, Value, Value) -> bool) {
        for &(i, weak_keys, weak_values) in self.weak.get(from..).unwrap_or(&[]) {
            let Some(t) = self.tables.at(i) else { continue };
            let mut gone = Vec::new();
            for (k, v) in t.entries() {
                if doomed(&self.gc, weak_keys, weak_values, k, v) {
                    gone.push(k);
                } else {
                    // Strings are values, never removed from weak tables:
                    // those of the entries that stay live on.
                    for x in [k, v] {
                        if let Value::Str(s) = x {
                            set_mark(&mut self.gc.strings, s.idx);
                        }
                    }
                }
            }
            if gone.is_empty() {
                continue;
            }
            crate::cov::hit_str("gc: weak cleared");
            let Heap {
                tables,
                strings,
                mem,
                seed,
                ..
            } = self;
            if let Some(t) = tables.at_mut(i) {
                for k in gone {
                    // Setting a present key to nil never allocates.
                    let _ = t.set(k, Value::Nil, strings, *seed, mem);
                }
            }
        }
    }

    // ---- finalizers ----

    /// Registers a table for finalization, once: `setmetatable` with a
    /// metatable that has a `__gc` field.
    pub(crate) fn register_finalizer(&mut self, t: TableRef) {
        let i = t.idx as usize;
        if self.gc.fin.len() <= i {
            self.gc.fin.resize(i + 1, false);
        }
        if !self.gc.fin[i] {
            self.gc.fin[i] = true;
            self.finobj.push(t);
        }
    }

    /// At the end of marking: registered tables not reached are to be
    /// finalized, the last registered first. They and what they reach are
    /// marked again (resurrected) until their finalizers have run. True if
    /// any was found.
    pub(crate) fn separate_unreached(&mut self) -> bool {
        let mut kept = Vec::with_capacity(self.finobj.len());
        let mut found = false;
        for t in std::mem::take(&mut self.finobj).into_iter().rev() {
            if self.gc.is_marked(Value::Table(t)) {
                kept.push(t);
            } else {
                if let Some(f) = self.gc.fin.get_mut(t.idx as usize) {
                    *f = false;
                }
                self.tobefnz.push_back(t);
                found = true;
            }
        }
        kept.reverse();
        self.finobj = kept;
        for i in 0..self.tobefnz.len() {
            let t = self.tobefnz[i];
            self.gc.mark(Value::Table(t));
        }
        found
    }

    /// When the state closes: every registered table is to be finalized,
    /// reachable or not, the last registered first, after those already
    /// waiting.
    pub(crate) fn separate_all(&mut self) {
        for t in std::mem::take(&mut self.finobj).into_iter().rev() {
            if let Some(f) = self.gc.fin.get_mut(t.idx as usize) {
                *f = false;
            }
            self.tobefnz.push_back(t);
            // While marking, a root found late is marked as a barrier
            // would (the roots are marked again at the end anyway).
            if self.gc.phase == Phase::Mark {
                self.gc.mark(Value::Table(t));
            }
        }
    }

    /// Tables waiting for their finalizers are roots.
    pub(crate) fn mark_finalizing(&mut self) {
        for i in 0..self.tobefnz.len() {
            let t = self.tobefnz[i];
            self.gc.mark(Value::Table(t));
        }
    }

    /// Sweeps on for about `budget` units (a slot each). When the sweep is
    /// over, frees unused prototypes, sets the threshold of the next cycle
    /// and returns true.
    pub(crate) fn sweep_some(&mut self, budget: &mut usize) -> bool {
        // Interned strings are weak: the dead ones this step frees leave
        // their chains first, while their neighbours can still be reached.
        let swept = self.strings.swept;
        let end = (swept as usize)
            .saturating_add(*budget)
            .min(self.strings.slots.len());
        for idx in swept..end as u32 {
            if is_set(&self.gc.strings, idx) {
                continue;
            }
            let Some(s) = self.strings.at(idx) else {
                continue;
            };
            let Some(next) = s.link() else {
                continue;
            };
            let mask = self.intern.len().wrapping_sub(1);
            let Some(head) = self
                .intern
                .get_mut(intern_hash(self.seed, s.bytes()) as usize & mask)
            else {
                continue;
            };
            self.interned -= 1;
            let mut at = *head;
            if at == idx {
                *head = next;
                continue;
            }
            while let Some(s) = self.strings.at_mut(at) {
                let Some(after) = s.link() else {
                    break;
                };
                if after == idx {
                    s.set_link(next);
                    break;
                }
                at = after;
            }
        }
        let Heap {
            mem,
            gc,
            strings,
            tables,
            closures,
            upvals,
            natives,
            threads,
            freed_threads,
            ..
        } = self;
        let done = strings.sweep_some(&mut gc.strings, mem, budget, |_, s| s.heap_size())
            && tables.sweep_some(&mut gc.tables, mem, budget, |_, t| t.heap_size())
            && closures.sweep_some(&mut gc.closures, mem, budget, |_, c| {
                Closure::upval_bytes(c.upvals.len())
            })
            && upvals.sweep_some(&mut gc.upvals, mem, budget, |_, _| 0)
            && natives.sweep_some(&mut gc.natives, mem, budget, |_, n| {
                n.upvals.len() * size_of::<Value>()
            })
            && threads.sweep_some(&mut gc.threads, mem, budget, |_, c| {
                freed_threads.push(c.id);
                0
            });
        if done {
            self.finish_cycle();
        }
        done
    }

    /// The end of a cycle: what the sweep left is alive.
    fn finish_cycle(&mut self) {
        crate::cov::hit_str("gc: finish");
        let mem = &mut self.mem;
        self.compiled.retain(|c| {
            let (alive, size) = match c {
                Compiled::Function(f, size) => (f.strong_count() > 0, size),
                Compiled::Chunk(c, size) => (c.strong_count() > 0, size),
            };
            if !alive {
                mem.release(*size as usize);
            }
            alive
        });
        // The next cycle when the heap has grown by the pause (by default
        // doubled), but well before the limit, so garbage rarely causes a
        // memory error.
        let live = mem.used;
        let grown = (live as u128 * self.pause as u128 / 100).min(usize::MAX as u128) as usize;
        let mut next = grown.max(live + (256 << 10));
        if mem.limit != usize::MAX {
            let headroom = (mem.limit.saturating_sub(mem.total())) / 2;
            next = next.min(live + headroom);
        }
        mem.threshold = next;
        self.gc.phase = Phase::Pause;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_an_empty_upvalue_list_has_an_rc_header() {
        let lua = crate::Lua::new();
        lua.load("function f() end").exec().unwrap();
        lua.gc_collect().unwrap();
        let mut vm = lua.inner.vm.borrow_mut();
        let heap = &mut vm.heap;
        let proto = heap
            .closures
            .slots
            .iter()
            .find_map(|s| {
                s.obj
                    .as_ref()
                    .filter(|c| c.upvals.is_empty())
                    .map(|c| c.proto.clone())
            })
            .unwrap();
        let before = heap.mem.used;
        heap.new_closure(proto, Rc::from([])).unwrap();
        assert_eq!(
            heap.mem.used - before,
            Arena::<Closure>::SLOT + 2 * size_of::<usize>()
        );
        vm.collect();
        assert_eq!(vm.heap.mem.used, before);
    }

    /// Every byte counts in a hash: one bit changed anywhere in a string
    /// of any short length changes it. A tail read wrong would skip some.
    #[test]
    fn every_byte_counts_in_the_hash() {
        for len in 0..=SHORT_STRING {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let h = hash_bytes(7, &bytes);
            for at in 0..len {
                for bit in 0..8 {
                    let mut changed = bytes.clone();
                    changed[at] ^= 1 << bit;
                    assert_ne!(
                        hash_bytes(7, &changed),
                        h,
                        "length {len}, byte {at}, bit {bit}"
                    );
                }
            }
        }
    }

    /// What a string adds to the count: its slot, its block if it has one,
    /// and the intern table's growth if it made the table grow.
    #[test]
    fn a_string_costs_its_slot_and_its_block() {
        let mut heap = Heap::new();
        let slot = Arena::<LuaStr>::SLOT;
        let rc = 2 * size_of::<usize>();
        for (bytes, block) in [
            (&[b'i'; 5][..], 0),
            (&[b'i'; 18][..], 0),
            (&[b'm'; 19][..], 19 + rc),
            (&[b'm'; 40][..], 40 + rc),
            (&[b'l'; 41][..], 41 + rc),
            (&[b'l'; 1000][..], 1000 + rc),
        ] {
            let (used, buckets) = (heap.mem.used, heap.intern.len());
            heap.new_str(bytes).unwrap();
            let grown = (heap.intern.len() - buckets) * size_of::<u32>();
            assert_eq!(
                heap.mem.used - used,
                slot + block + grown,
                "{}",
                bytes.len()
            );
        }
    }

    /// The intern table doubles when it would hold more strings than it
    /// has chains, and the doubling is counted: refused at the limit, it
    /// leaves no string made.
    #[test]
    fn the_intern_table_grows_within_the_limit() {
        let mut heap = Heap::new();
        // Both kinds, in the slot and in a block: both are hashed again.
        let name = |i: usize| match i % 2 {
            0 => format!("s{i}"),
            _ => format!("a string in a block, {i}"),
        };
        let mut i = 0;
        while heap.interned < heap.intern.len() || heap.intern.is_empty() {
            heap.new_str(name(i).as_bytes()).unwrap();
            i += 1;
        }
        let buckets = heap.intern.len();
        let grown = buckets * size_of::<u32>();
        // The growth is charged first: a slot is counted already when free,
        // and by the arena's own growth when not.
        heap.mem.limit = heap.mem.total() + grown - 1;
        assert!(heap.new_str(b"one more").is_err());
        assert!(heap.str_ref(b"one more").is_none());
        assert_eq!(heap.intern.len(), buckets);
        heap.mem.limit = usize::MAX;
        let used = heap.mem.used;
        let r = heap.new_str(b"one more").unwrap();
        assert_eq!(heap.intern.len(), 2 * buckets);
        assert_eq!(heap.mem.used - used, Arena::<LuaStr>::SLOT + grown);
        // Every string is still found after the chains were rebuilt.
        assert_eq!(heap.str_ref(b"one more"), Some(r));
        for k in 0..i {
            assert!(heap.str_ref(name(k).as_bytes()).is_some(), "{}", name(k));
        }
    }

    /// A dead interned string leaves its chain, at its head or inside it,
    /// and the live ones of the same chain are still found.
    #[test]
    fn a_dead_string_leaves_its_chain() {
        let mut vm = crate::vm::Vm::new().unwrap();
        let heap = &mut vm.heap;
        // Room for four more, so that the table keeps its size.
        while heap.interned + 4 > heap.intern.len() {
            heap.new_str(format!("filler{}", heap.interned).as_bytes())
                .unwrap();
        }
        let (seed, mask) = (heap.seed, heap.intern.len() - 1);
        let bucket = |name: &[u8]| intern_hash(seed, name) as usize & mask;
        // Four names of one chain, of both kinds: in a block, in the slot.
        let of_kind = |in_block: bool| {
            (0..)
                .map(move |i| {
                    if in_block {
                        format!("a string in a block, {i}").into_bytes()
                    } else {
                        format!("chain{i}").into_bytes()
                    }
                })
                .filter(move |n| bucket(n) == bucket(b"chain0"))
        };
        let (mut blocks, mut slots) = (of_kind(true), of_kind(false));
        let names: Vec<Vec<u8>> = (0..4)
            .filter_map(|k| {
                if k % 2 == 0 {
                    blocks.next()
                } else {
                    slots.next()
                }
            })
            .collect();
        let refs: Vec<StrRef> = names.iter().map(|n| heap.new_str(n).unwrap()).collect();
        // The newest is the head: 3, 2, 1, 0. The head and the third die,
        // both in their slots; the second, which links past the third, is
        // in a block.
        let mut chain = vec![heap.intern[bucket(&names[0])]];
        while let Some(next) = heap
            .strings
            .at(chain[chain.len() - 1])
            .and_then(LuaStr::link)
        {
            chain.push(next);
        }
        let idx: Vec<u32> = refs.iter().rev().map(|r| r.idx).collect();
        assert_eq!(chain[..4], idx[..]);
        let g = vm.globals;
        let Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = &mut vm.heap;
        for kept in [refs[2], refs[0]] {
            tables
                .get_mut(g.idx, g.generation)
                .set(Value::Str(kept), Value::Bool(true), strings, *seed, mem)
                .unwrap();
        }
        vm.collect();
        assert_eq!(vm.heap.str_ref(&names[3]), None);
        assert_eq!(vm.heap.str_ref(&names[1]), None);
        assert_eq!(vm.heap.str_ref(&names[2]), Some(refs[2]));
        assert_eq!(vm.heap.str_ref(&names[0]), Some(refs[0]));
        // Every chain holds live strings only, as many as are counted.
        let mut count = 0;
        for &head in &vm.heap.intern {
            let mut at = head;
            while let Some(next) = vm.heap.strings.at(at).and_then(LuaStr::link) {
                count += 1;
                at = next;
            }
            assert_eq!(at, NONE);
        }
        assert_eq!(count, vm.heap.interned);
    }
}
