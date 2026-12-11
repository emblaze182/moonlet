//! The heap: typed arenas of objects, exact memory counting, interned
//! strings, and the mark-and-sweep collector.

use crate::proto::{Chunk, Proto};
use crate::table::Table;
use crate::value::{ClosureRef, NativeRef, StrRef, TableRef, ThreadRef, UpvalRef, Value};
use std::collections::HashMap;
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

    /// An object takes a free slot.
    #[inline]
    fn take(&mut self, bytes: usize) {
        self.reserved = self.reserved.saturating_sub(bytes);
        self.used += bytes;
    }

    /// An object leaves its slot.
    #[inline]
    fn give_back(&mut self, bytes: usize) {
        self.used = self.used.saturating_sub(bytes);
        self.reserved += bytes;
    }

    #[inline]
    pub(crate) fn release(&mut self, bytes: usize) {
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

pub(crate) struct LuaStr {
    pub bytes: Rc<[u8]>,
    /// Its hash; for a long string worked out when first needed (0 until
    /// then), as C Lua does, so a large string never used as a key is
    /// never read through.
    hash: std::cell::Cell<u64>,
}

impl LuaStr {
    /// Whether the hash is worked out already (a short string's always is).
    #[inline]
    pub(crate) fn hashed(&self) -> bool {
        self.hash.get() != 0
    }

    /// The string's hash under `seed` (the heap's).
    #[inline]
    pub(crate) fn hash(&self, seed: u64) -> u64 {
        let h = self.hash.get();
        if h != 0 {
            return h;
        }
        let h = hash_bytes(seed, &self.bytes).max(1);
        self.hash.set(h);
        h
    }

    /// The bytes the string owns, for the memory count.
    fn heap_size(&self) -> usize {
        self.bytes.len() + 2 * size_of::<usize>()
    }
}

pub(crate) struct Closure {
    pub proto: Rc<Proto>,
    /// Shared with the frames that run it, so they need not look it up.
    pub upvals: Rc<[UpvalRef]>,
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
    /// Its name for messages: qualified (`string.rep`) for a library's.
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
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        h = (h ^ u64::from_le_bytes(word)).wrapping_mul(K);
        h ^= h >> 29;
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut word = [0u8; 8];
        word[..rest.len()].copy_from_slice(rest);
        h = (h ^ u64::from_le_bytes(word)).wrapping_mul(K);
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

/// The intern table's hasher: its keys are the strings' own seeded
/// hashes already, so it passes them on.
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

/// The interned strings with one hash: almost always one.
pub(crate) enum Bucket {
    One(StrRef),
    Many(Vec<StrRef>),
}

/// The hash a short string keeps: never 0, which a long string's hash
/// cell holds until it is computed.
fn short_str_hash(seed: u64, bytes: &[u8]) -> u64 {
    hash_bytes(seed, bytes).max(1)
}

/// Takes the string at `idx`, with hash `h`, out of the intern table;
/// true if it was there.
fn unintern(intern: &mut HashMap<u64, Bucket, KeyIsHash>, h: u64, idx: u32) -> bool {
    let Some(bucket) = intern.get_mut(&h) else {
        return false;
    };
    match bucket {
        Bucket::One(r) if r.idx == idx => {
            intern.remove(&h);
            true
        }
        Bucket::One(_) => false,
        Bucket::Many(list) => {
            let Some(i) = list.iter().position(|r| r.idx == idx) else {
                return false;
            };
            list.swap_remove(i);
            if let [only] = list[..] {
                *bucket = Bucket::One(only);
            }
            true
        }
    }
}

/// A random seed from the standard library's own source of randomness.
fn random_seed() -> u64 {
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// The bytes one entry of the intern table costs, roughly.
const INTERN_ENTRY: usize = size_of::<(u64, Bucket)>() + 8;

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
    /// Short strings by their hash: each is hashed once, when it is made,
    /// and growing the table hashes nothing again.
    intern: HashMap<u64, Bucket, KeyIsHash>,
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
            intern: HashMap::with_hasher(KeyIsHash),
            compiled: Vec::new(),
            epoch: 0,
            pause: 200,
            stepmul: 100,
        }
    }

    // ---- strings ----

    pub(crate) fn new_str(&mut self, bytes: &[u8]) -> Result<StrRef, MemoryError> {
        if bytes.len() <= SHORT_STRING {
            let h = short_str_hash(self.seed, bytes);
            if let Some(found) = self.interned(bytes, h) {
                return Ok(found);
            }
            self.insert_short(Rc::from(bytes), h)
        } else {
            self.insert_long(Rc::from(bytes))
        }
    }

    /// A string from bytes the host already holds; a long one shares them.
    pub(crate) fn new_str_rc(&mut self, rc: Rc<[u8]>) -> Result<StrRef, MemoryError> {
        if rc.len() <= SHORT_STRING {
            let h = short_str_hash(self.seed, &rc);
            if let Some(found) = self.interned(&rc, h) {
                return Ok(found);
            }
            self.insert_short(rc, h)
        } else {
            self.insert_long(rc)
        }
    }

    /// The interned string with these bytes and hash `h`, given its mark
    /// for this cycle (it is in use again), if there is one.
    fn interned(&mut self, bytes: &[u8], h: u64) -> Option<StrRef> {
        let found = self.find_interned(bytes, h)?;
        mark_new(
            &mut self.gc.strings,
            self.strings.swept,
            found.idx,
            self.gc.phase,
        );
        Some(found)
    }

    fn find_interned(&self, bytes: &[u8], h: u64) -> Option<StrRef> {
        let same = |r: &StrRef| &*self.strings.get(r.idx, r.generation()).bytes == bytes;
        match self.intern.get(&h)? {
            Bucket::One(r) => same(r).then_some(*r),
            Bucket::Many(list) => list.iter().copied().find(|r| same(r)),
        }
    }

    /// A string made from `bytes` without copying them again.
    pub(crate) fn new_str_vec(&mut self, bytes: Vec<u8>) -> Result<StrRef, MemoryError> {
        if bytes.len() <= SHORT_STRING {
            return self.new_str(&bytes);
        }
        // The buffer and its copy are both held for a moment (as C Lua's
        // buffer and string, both counted there): room for both first.
        let both = bytes
            .capacity()
            .saturating_add(bytes.len() + 2 * size_of::<usize>());
        if self.mem.total().saturating_add(both) > self.mem.limit {
            return Err(MemoryError);
        }
        self.insert_long(Rc::from(bytes))
    }

    fn insert_short(&mut self, rc: Rc<[u8]>, hash: u64) -> Result<StrRef, MemoryError> {
        let s = LuaStr {
            bytes: rc,
            hash: std::cell::Cell::new(hash),
        };
        let size = s.heap_size() + INTERN_ENTRY;
        self.mem.charge(size)?;
        let (idx, generation) = match self.strings.insert(s, &mut self.mem) {
            Ok(at) => at,
            Err(e) => {
                self.mem.release(size);
                return Err(e);
            }
        };
        mark_new(&mut self.gc.strings, self.strings.swept, idx, self.gc.phase);
        let r = StrRef::new(idx, generation, false);
        match self.intern.entry(hash) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(Bucket::One(r));
            }
            std::collections::hash_map::Entry::Occupied(mut e) => match e.get_mut() {
                Bucket::One(first) => {
                    let first = *first;
                    *e.get_mut() = Bucket::Many(vec![first, r]);
                }
                Bucket::Many(list) => list.push(r),
            },
        }
        Ok(r)
    }

    fn insert_long(&mut self, rc: Rc<[u8]>) -> Result<StrRef, MemoryError> {
        let s = LuaStr {
            bytes: rc,
            hash: std::cell::Cell::new(0),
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
        self.find_interned(bytes, short_str_hash(self.seed, bytes))
    }

    #[inline]
    pub(crate) fn str(&self, r: StrRef) -> &LuaStr {
        self.strings.get(r.idx, r.generation())
    }

    #[inline]
    pub(crate) fn bytes(&self, r: StrRef) -> &[u8] {
        &self.strings.get(r.idx, r.generation()).bytes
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
        if a.bytes.len() != b.bytes.len() {
            return false;
        }
        // Hashes known on both sides can tell a difference at once; else
        // the bytes, which stop at the first difference.
        let (ha, hb) = (a.hash.get(), b.hash.get());
        if ha != 0 && hb != 0 && ha != hb {
            return false;
        }
        self.strings.add_work(a.bytes.len());
        a.bytes == b.bytes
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
        let size = upvals.len() * size_of::<UpvalRef>();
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
                Some(mode) => (mode.bytes.contains(&b'k'), mode.bytes.contains(&b'v')),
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
            intern,
            ..
        } = self;
        let done = strings.sweep_some(&mut gc.strings, mem, budget, |idx, s| {
            // Interned strings are weak: a dead one leaves the intern table.
            let interned = s.bytes.len() <= SHORT_STRING && unintern(intern, s.hash.get(), idx);
            s.heap_size() + if interned { INTERN_ENTRY } else { 0 }
        }) && tables.sweep_some(&mut gc.tables, mem, budget, |_, t| t.heap_size())
            && closures.sweep_some(&mut gc.closures, mem, budget, |_, c| {
                c.upvals.len() * size_of::<UpvalRef>()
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
