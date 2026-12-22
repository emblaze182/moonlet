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
    temporary: Rc<Cell<usize>>,
    /// The part of `used` to check against the thread inventory.
    #[cfg(test)]
    pub thread_bytes: usize,
    /// In tests, refuse exactly the nth nonempty charge.
    #[cfg(test)]
    pub refuse: usize,
    /// Spare arena slots and the actual storage of bookkeeping lists.
    pub reserved: usize,
    /// The most `total()` may be.
    pub limit: usize,
    /// Live bytes at which the collector is due.
    pub threshold: usize,
    /// The same threshold in ordinary heap bytes. A drop can only
    /// make this early, so recheck on the slow path before doing work.
    pub trigger: Cell<usize>,
}

/// A temporary can outlive a call, even the thread that started it.
/// Keep its part of the total reachable when a continuation is dropped.
#[derive(Debug)]
pub(crate) struct Temporary {
    total: Rc<Cell<usize>>,
    bytes: usize,
}

impl Temporary {
    pub(crate) fn extend(&mut self, mem: &Mem, bytes: usize) -> Result<(), MemoryError> {
        let mut charge = mem.temporary(bytes)?;
        self.bytes += charge.bytes;
        charge.bytes = 0;
        Ok(())
    }

    pub(crate) fn transfer(&mut self, to: &mut Temporary, bytes: usize) {
        self.bytes -= bytes;
        to.bytes += bytes;
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        self.total.set(self.total.get() - bytes);
        self.bytes -= bytes;
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        self.total.set(self.total.get() - self.bytes);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Bytes {
    pub data: Vec<u8>,
    charge: Option<Temporary>,
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl Bytes {
    pub(crate) fn into_text(self) -> (String, Option<Temporary>) {
        (
            String::from_utf8(self.data).unwrap_or_default(),
            self.charge,
        )
    }

    pub(crate) fn copy(mem: &Mem, bytes: &[u8]) -> Result<Self, MemoryError> {
        Ok(Self {
            charge: Some(mem.temporary(bytes.len())?),
            data: bytes.to_vec(),
        })
    }

    /// Double if there is room. Otherwise take only the bytes required.
    #[inline]
    pub(crate) fn growth(&self, mem: &Mem, need: usize) -> Result<(usize, Temporary), MemoryError> {
        let old = self.data.capacity();
        let target = old.saturating_mul(2).max(64);
        if target > need
            && target <= isize::MAX as usize
            && let Ok(c) = mem.temporary(target - old)
        {
            return Ok((target, c));
        }
        Ok((need, mem.temporary(need - old)?))
    }

    #[inline]
    pub(crate) fn grow(
        &mut self,
        (size, mut charge): (usize, Temporary),
    ) -> Result<(), MemoryError> {
        self.data
            .try_reserve_exact(size - self.len())
            .map_err(|_| MemoryError)?;
        // An allocator may return more space than requested.
        let extra = self.data.capacity() - size;
        if extra != 0 {
            charge.total.set(charge.total.get().saturating_add(extra));
            charge.bytes += extra;
        }
        if let Some(held) = &mut self.charge {
            held.bytes += charge.bytes;
            charge.bytes = 0;
        } else {
            self.charge = Some(charge);
        }
        Ok(())
    }
}

/// Formatting can borrow the heap (a name, or an entire traceback).
/// Its caller retries the operation as a whole if it runs out of room.
struct Writer<'a> {
    buf: &'a mut Bytes,
    mem: &'a Mem,
    decode: bool,
}

impl std::fmt::Write for Writer<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let buf = &mut self.buf;
        if s.len() > buf.data.capacity() - buf.len() {
            let need = buf.len().checked_add(s.len()).ok_or(std::fmt::Error)?;
            let growth = buf.growth(self.mem, need).map_err(|_| std::fmt::Error)?;
            buf.grow(growth).map_err(|_| std::fmt::Error)?;
        }
        if self.decode && s.chars().any(crate::text::is_byte) {
            crate::text::decode_into(s, &mut buf.data);
        } else {
            buf.data.extend_from_slice(s.as_bytes());
        }
        Ok(())
    }
}

impl Bytes {
    pub(crate) fn write(
        &mut self,
        mem: &Mem,
        args: std::fmt::Arguments<'_>,
    ) -> Result<(), MemoryError> {
        std::fmt::write(
            &mut Writer {
                buf: self,
                mem,
                decode: true,
            },
            args,
        )
        .map_err(|_| MemoryError)
    }

    pub(crate) fn utf8(mem: &Mem, args: std::fmt::Arguments<'_>) -> Result<Self, MemoryError> {
        let mut out = Self::default();
        std::fmt::write(
            &mut Writer {
                buf: &mut out,
                mem,
                decode: false,
            },
            args,
        )
        .map_err(|_| MemoryError)?;
        Ok(out)
    }

    pub(crate) fn formatted(mem: &Mem, args: std::fmt::Arguments<'_>) -> Result<Self, MemoryError> {
        let mut out = Self::default();
        out.write(mem, args)?;
        Ok(out)
    }
}

impl Mem {
    pub(crate) fn set_threshold(&mut self, threshold: usize) {
        self.threshold = threshold;
        self.trigger
            .set(threshold.saturating_sub(self.temporary.get()));
    }

    #[inline]
    pub(crate) fn temporary(&self, bytes: usize) -> Result<Temporary, MemoryError> {
        self.check(bytes)?;
        let total = self.temporary.get() + bytes;
        self.temporary.set(total);
        self.trigger.set(self.threshold.saturating_sub(total));
        Ok(Temporary {
            total: self.temporary.clone(),
            bytes,
        })
    }

    /// All the bytes held: what the limit bounds.
    #[inline]
    pub(crate) fn total(&self) -> usize {
        self.live() + self.reserved
    }

    pub(crate) fn live(&self) -> usize {
        self.used + self.temporary.get()
    }

    #[inline]
    pub(crate) fn check(&self, bytes: usize) -> Result<(), MemoryError> {
        if self
            .total()
            .checked_add(bytes)
            .is_none_or(|n| n > self.limit)
        {
            return Err(MemoryError);
        }
        Ok(())
    }

    /// Counts `bytes` more, if the limit allows.
    #[inline]
    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), MemoryError> {
        #[cfg(test)]
        if bytes != 0 && self.refuse > 0 {
            self.refuse -= 1;
            if self.refuse == 0 {
                return Err(MemoryError);
            }
        }
        self.check(bytes)?;
        self.used += bytes;
        Ok(())
    }

    /// Checks storage for arena slots and bookkeeping before growth.
    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<(), MemoryError> {
        self.check(bytes)?;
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
    pub(crate) fn take(&mut self, bytes: usize) {
        self.reserved = self.reserved.saturating_sub(bytes);
        self.used += bytes;
    }

    /// An object leaves its slot.
    #[inline]
    pub(crate) fn give_back(&mut self, bytes: usize) {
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
    // A vacant slot links to the next one, last freed first.
    obj: Result<T, u32>,
}

/// Objects of one kind, in slots reused after they are freed.
pub(crate) struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: u32,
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

    const SLOT: usize = size_of::<Slot<T>>();

    fn new() -> Self {
        Arena {
            slots: Vec::new(),
            free: NONE,
            swept: 0,
            work: std::cell::Cell::new(0),
        }
    }

    /// Stores `obj`, counting the arena's own growth; returns index and
    /// generation.
    #[inline]
    fn insert(
        &mut self,
        obj: T,
        mem: &mut Mem,
        marks: &mut Vec<bool>,
    ) -> Result<(u32, u32), MemoryError> {
        let idx = self.free;
        if idx != NONE {
            let slot = &mut self.slots[idx as usize];
            self.free = slot.obj.as_ref().err().copied().unwrap_or(NONE);
            slot.obj = Ok(obj);
            mem.take(Self::SLOT);
            return Ok((idx, slot.generation));
        }
        if self.slots.len() == self.slots.capacity() {
            let before = self.slots.capacity();
            let after = (before * 2).max(16);
            if after > u32::MAX as usize || after > isize::MAX as usize / Self::SLOT {
                return Err(MemoryError);
            }
            let bytes = (after - before) * (Self::SLOT + 1);
            mem.reserve(bytes)?;
            if self.slots.try_reserve_exact(after - before).is_err() {
                mem.reserved -= bytes;
                return Err(MemoryError);
            }
            // Touch one mark per insertion. Initializing the whole next
            // block here would pause a large state for millions of slots.
            marks.reserve_exact(after - before);
        }
        mem.take(Self::SLOT);
        marks.push(false);
        let idx = self.slots.len() as u32;
        self.slots.push(Slot {
            generation: 0,
            obj: Ok(obj),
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
                obj: Ok(obj),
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
                obj: Ok(obj),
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
        self.slots
            .get(idx as usize)
            .and_then(|s| s.obj.as_ref().ok())
    }

    fn at_mut(&mut self, idx: u32) -> Option<&mut T> {
        self.slots
            .get_mut(idx as usize)
            .and_then(|s| s.obj.as_mut().ok())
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
        let start = self.swept as usize;
        let end = start.saturating_add(*budget).min(self.slots.len());
        *budget -= end - start;
        for (i, mark) in marks.iter_mut().enumerate().take(end).skip(start) {
            if std::mem::take(mark) {
                continue;
            }
            let slot = &mut self.slots[i];
            let Ok(obj) = &slot.obj else { continue };
            mem.release(freed(i as u32, obj));
            mem.give_back(Self::SLOT);
            slot.generation = (slot.generation + 1) & 0x7fff_ffff;
            slot.obj = Err(self.free);
            self.free = i as u32;
        }
        self.swept = end as u32;
        end == self.slots.len()
    }
}

/// Gives a new (or revived) object at `idx` its mark: alive for the rest
/// of a cycle that is marking; during a sweep, kept by it if its slot is
/// still to come (the sweep then clears the mark). True when the collector
/// must still trace what the object holds.
#[inline]
fn mark_new(marks: &mut [bool], swept: u32, idx: u32, phase: Phase) -> bool {
    // The sweep clears old marks and new slots start clear.
    if phase == Phase::Pause {
        return false;
    }
    marks[idx as usize] = phase == Phase::Mark || idx >= swept;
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
    fn block(len: usize) -> usize {
        2 * size_of::<usize>() + len.next_multiple_of(align_of::<usize>())
    }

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
            LuaStr::Shared { rc, .. } => Self::block(rc.len()),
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

impl NativeRef {
    // Arena generations use 31 bits. The kind never changes while a
    // function lives, so dispatch can skip a second arena lookup.
    pub(crate) const HOST: u32 = 1 << 31;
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

impl Native {
    fn heap_size(&self) -> usize {
        let name = match &self.name {
            std::borrow::Cow::Borrowed(_) => 0,
            std::borrow::Cow::Owned(s) => s.capacity(),
        };
        let callback = match &self.kind {
            NativeKind::Builtin(_) => 0,
            NativeKind::Host(f) => Self::callback_bytes(&**f),
        };
        size_of_val(&*self.upvals) + name + callback
    }

    pub(crate) fn callback_bytes(f: &crate::api::HostFn) -> usize {
        // The Rc header precedes the capture, with padding for its alignment.
        let align = align_of_val(f).max(align_of::<usize>());
        (2 * size_of::<usize>()).next_multiple_of(align) + size_of_val(f).next_multiple_of(align)
    }
}

#[derive(Clone)]
pub(crate) enum NativeKind {
    /// A library function of the engine, with direct access to the state.
    Builtin(crate::vm::Builtin),
    /// A function of the host, called with the state released.
    Host(Rc<crate::api::HostFn>),
}

/// Fold each word with a per-heap odd multiplier so the mixing between
/// words depends on the seed. For some seeds, regularly spaced keys still
/// share low bits. Take the bucket bits from the high half of a final
/// multiplication, where differences in the low bits also reach.
pub(crate) fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mix = |word: u64| {
        let product = u128::from(word) * u128::from(seed | 1);
        product as u64 ^ (product >> 64) as u64
    };
    let mut h = seed.rotate_left(32) ^ (bytes.len() as u64).wrapping_mul(K);
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
        h = mix(h ^ u64::from_le_bytes(*word));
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
        h = mix(h ^ word);
    }
    h.wrapping_mul(K) >> 32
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
const BATCH: usize = 16;
const GRAY: usize = 64;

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

/// Marking never reuses a live arena slot. Allocate heads only for
/// arenas with unresolved keys. Between steps entries can move or change,
/// so a link names a table and key. During atomic (owner NONE) the value
/// cannot change and can go straight into the link.
#[derive(Default)]
pub(crate) struct Ephemerons {
    heads: [Vec<u32>; 4],
    links: Vec<(Value, u32, u32)>,
    scanned: usize,
    position: usize,
    moves: u32,
    refused: bool,
    pub(crate) bytes: usize,
}

impl Ephemerons {
    /// False means the slice ended while initializing heads. Retry this entry.
    fn wait(
        &mut self,
        mem: &mut Mem,
        gc: &Gc,
        key: Value,
        entry: (Value, u32),
        work: &mut usize,
        limit: usize,
    ) -> Result<bool, MemoryError> {
        let (kind, slot, len) = match key {
            Value::Table(t) => (0, t.idx, gc.tables.len()),
            Value::Closure(c) => (1, c.idx, gc.closures.len()),
            Value::Native(n) => (2, n.idx, gc.natives.len()),
            Value::Thread(t) => (3, t.idx, gc.threads.len()),
            _ => return Ok(true),
        };
        let heads = &mut self.heads[kind];
        if heads.capacity() == 0 {
            let bytes = len.checked_mul(size_of::<u32>()).ok_or(MemoryError)?;
            mem.charge(bytes)?;
            self.bytes += bytes;
            heads.try_reserve_exact(len).map_err(|_| MemoryError)?;
        }
        // Reserve once, but initialize only as much as this slice pays
        // for. A high slot can take several slices before we link it.
        let slot = slot as usize;
        if slot >= heads.len() {
            let left = heads.capacity() - heads.len();
            let add = left.min(limit.saturating_sub(*work));
            heads.resize(heads.len() + add, NONE);
            *work = work.saturating_add(add);
            if slot >= heads.len() && slot < heads.capacity() {
                return Ok(false);
            }
        }
        let head = heads.get_mut(slot).ok_or(MemoryError)?;
        let i = self.links.len();
        if i >= NONE as usize {
            return Err(MemoryError);
        }
        if i == self.links.capacity() {
            let add = i.max(16);
            let bytes = add
                .checked_mul(size_of::<(Value, u32, u32)>())
                .ok_or(MemoryError)?;
            mem.charge(bytes)?;
            self.bytes += bytes;
            self.links.try_reserve_exact(add).map_err(|_| MemoryError)?;
        }
        self.links.push((entry.0, entry.1, *head));
        *head = i as u32;
        Ok(true)
    }

    pub(crate) fn release(&mut self, mem: &mut Mem) {
        let bytes = self.bytes;
        *self = Self::default();
        mem.release(bytes);
    }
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
}

// Marking cannot refuse a push. Charge the actual growth immediately.
macro_rules! push_kept {
    ($mem:expr, $list:expr, $value:expr) => {{
        let value = $value;
        if $list.len() == $list.capacity() {
            let before = $list.capacity();
            $list.reserve(1);
            $mem.reserved += ($list.capacity() - before) * size_of_val(&value);
        }
        $list.push(value);
    }};
}

impl Gc {
    #[inline(always)]
    fn enqueue(&mut self, mem: &mut Mem, gray: Gray) {
        push_kept!(mem, self.gray, gray);
    }

    /// Marks a value; an object holding others becomes gray.
    #[inline(always)]
    pub(crate) fn mark(&mut self, mem: &mut Mem, v: Value) {
        match v {
            Value::Str(s) => {
                set_mark(&mut self.strings, s.idx);
            }
            Value::Table(t) => {
                if set_mark(&mut self.tables, t.idx) {
                    self.enqueue(mem, Gray::Table(t.idx));
                }
            }
            Value::Closure(c) => {
                if set_mark(&mut self.closures, c.idx) {
                    self.enqueue(mem, Gray::Closure(c.idx));
                }
            }
            Value::Native(n) => {
                if set_mark(&mut self.natives, n.idx) {
                    self.enqueue(mem, Gray::Native(n.idx));
                }
            }
            Value::Thread(t) => {
                if set_mark(&mut self.threads, t.idx) {
                    self.enqueue(mem, Gray::Thread(t.idx));
                }
            }
            Value::Nil | Value::Bool(_) | Value::Int(_) | Value::Float(_) => {}
        }
    }

    pub(crate) fn mark_upval(&mut self, mem: &mut Mem, u: UpvalRef) {
        if set_mark(&mut self.upvals, u.idx) {
            self.enqueue(mem, Gray::Upval(u.idx));
        }
    }

    /// The write barrier of tables: while marking, what is stored into a
    /// table the collector has reached is reached too, so a traced table
    /// never holds an object the sweep would free.
    #[inline(always)]
    pub(crate) fn barrier_table(&mut self, mem: &mut Mem, t: TableRef, k: Value, v: Value) {
        if self.phase == Phase::Mark {
            self.barrier_table_marking(mem, t, k, v);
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
    fn barrier_table_marking(&mut self, mem: &mut Mem, t: TableRef, k: Value, v: Value) {
        if is_set(&self.tables, t.idx) {
            self.mark(mem, k);
            self.mark(mem, v);
        }
    }

    /// The write barrier of upvalues, as for tables.
    #[inline(always)]
    pub(crate) fn barrier_upval(&mut self, mem: &mut Mem, u: UpvalRef, v: Value) {
        if self.phase == Phase::Mark {
            self.barrier_upval_marking(mem, u, v);
        }
    }

    #[cold]
    #[inline(never)]
    fn barrier_upval_marking(&mut self, mem: &mut Mem, u: UpvalRef, v: Value) {
        if is_set(&self.upvals, u.idx) {
            self.mark(mem, v);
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
    /// During marking, object indices whose stacks need tracing. During
    /// sweep, the ids of dead threads. Each thread can occur only once.
    pub thread_queue: Vec<u32>,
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
    weak_count: usize,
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
    /// Marking done before and after separating unreachable finalizers.
    pub mark_work: usize,
    pub revival_work: usize,
}

impl Heap {
    pub(crate) fn new() -> Self {
        let seed = random_seed();
        Heap {
            mem: Mem {
                temporary: Rc::default(),
                threshold: 256 << 10,
                trigger: Cell::new(256 << 10),
                used: 0,
                #[cfg(test)]
                thread_bytes: 0,
                #[cfg(test)]
                refuse: 0,
                reserved: GRAY * size_of::<Gray>(),
                limit: usize::MAX,
            },
            gc: Gc {
                phase: Phase::Pause,
                strings: Vec::new(),
                tables: Vec::new(),
                closures: Vec::new(),
                upvals: Vec::new(),
                natives: Vec::new(),
                threads: Vec::new(),
                gray: Vec::with_capacity(GRAY),
            },
            seed,
            strings: Arena::new(),
            tables: Arena::new(),
            closures: Arena::new(),
            upvals: Arena::new(),
            natives: Arena::new(),
            threads: Arena::new(),
            thread_queue: Vec::new(),
            mode_key: None,
            gc_key: None,
            finobj: Vec::new(),
            tobefnz: std::collections::VecDeque::new(),
            weak: Vec::new(),
            weak_count: 0,
            intern: Vec::new(),
            interned: 0,
            compiled: Vec::new(),
            epoch: 0,
            pause: 200,
            stepmul: 100,
            mark_work: 0,
            revival_work: 0,
        }
    }

    // ---- strings ----

    #[inline]
    pub(crate) fn long_bytes(&mut self, bytes: &[u8]) -> Result<Rc<[u8]>, MemoryError> {
        self.mem.charge(LuaStr::block(bytes.len()))?;
        Ok(Rc::from(bytes))
    }

    pub(crate) fn new_str(&mut self, bytes: &[u8]) -> Result<StrRef, MemoryError> {
        if bytes.len() > SHORT_STRING {
            let rc = self.long_bytes(bytes)?;
            return self.insert_long(rc);
        }
        let h = intern_hash(self.seed, bytes);
        if let Some(found) = self.interned(bytes, h) {
            return Ok(found);
        }
        self.insert_short(bytes, h)
    }

    /// A slot number alone may belong to another state. Only the same
    /// allocation can revive the original slot.
    #[inline]
    pub(crate) fn host_string(
        &mut self,
        idx: u32,
        bytes: &Rc<[u8]>,
    ) -> Result<StrRef, MemoryError> {
        if let Some(slot) = self.strings.slots.get(idx as usize)
            && let Some(rc) = slot.obj.as_ref().ok().and_then(LuaStr::shared)
            && Rc::ptr_eq(rc, bytes)
        {
            mark_new(&mut self.gc.strings, self.strings.swept, idx, self.gc.phase);
            return Ok(StrRef::new(
                idx,
                slot.generation,
                bytes.len() > SHORT_STRING,
            ));
        }
        self.new_str(bytes)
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
            let s = slot.obj.as_ref().ok()?;
            if s.bytes() == bytes {
                return Some(StrRef::new(at, slot.generation, false));
            }
            at = s.link()?;
        }
        None
    }

    pub(crate) fn mapped_string(
        &mut self,
        bytes: impl ExactSizeIterator<Item = u8>,
    ) -> Result<StrRef, MemoryError> {
        let len = bytes.len();
        if len <= SHORT_STRING {
            let mut short = [0; SHORT_STRING];
            for (dst, b) in short.iter_mut().zip(bytes) {
                *dst = b;
            }
            return self.new_str(&short[..len]);
        }
        self.mem.charge(LuaStr::block(len))?;
        self.insert_long(bytes.collect())
    }

    fn insert_short(&mut self, bytes: &[u8], hash: u32) -> Result<StrRef, MemoryError> {
        if self.interned >= self.intern.len() {
            self.grow_intern()?;
        }
        let bucket = hash as usize & (self.intern.len() - 1);
        let link = self.intern[bucket];
        let size;
        let s = if bytes.len() <= INLINE {
            size = 0;
            if self.mem.total() > self.mem.limit {
                return Err(MemoryError);
            }
            let mut inline = [0; INLINE];
            inline[..bytes.len()].copy_from_slice(bytes);
            LuaStr::Inline {
                link,
                len: bytes.len() as u8,
                bytes: inline,
            }
        } else {
            size = LuaStr::block(bytes.len());
            self.mem.charge(size)?;
            LuaStr::Shared {
                word: Cell::new(link),
                rc: Rc::from(bytes),
            }
        };
        let (idx, generation) = match self.strings.insert(s, &mut self.mem, &mut self.gc.strings) {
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
        self.intern.resize(after, NONE);
        // Doubling splits each chain between its old bucket and a new one.
        for i in 0..before {
            let mut at = std::mem::replace(&mut self.intern[i], NONE);
            while let Some(s) = self.strings.at_mut(at) {
                let Some(next) = s.link() else {
                    break;
                };
                let bucket = intern_hash(self.seed, s.bytes()) as usize & (after - 1);
                s.set_link(self.intern[bucket]);
                self.intern[bucket] = at;
                at = next;
            }
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn insert_long(&mut self, bytes: Rc<[u8]>) -> Result<StrRef, MemoryError> {
        let s = LuaStr::Shared {
            word: Cell::new(0),
            rc: bytes,
        };
        let size = s.heap_size();
        match self.strings.insert(s, &mut self.mem, &mut self.gc.strings) {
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

    #[inline]
    pub(crate) fn new_table(&mut self, narr: usize, nhash: usize) -> Result<TableRef, MemoryError> {
        let table = Table::with_capacity(narr, nhash, &mut self.mem)?;
        let size = table.heap_size();
        match self
            .tables
            .insert(table, &mut self.mem, &mut self.gc.tables)
        {
            Ok((idx, generation)) => {
                // Empty: what is stored in it later passes the barrier.
                mark_new(&mut self.gc.tables, self.tables.swept, idx, self.gc.phase);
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
        match self.closures.insert(
            Closure { proto, upvals },
            &mut self.mem,
            &mut self.gc.closures,
        ) {
            Ok((idx, generation)) => {
                if mark_new(
                    &mut self.gc.closures,
                    self.closures.swept,
                    idx,
                    self.gc.phase,
                ) {
                    self.gc.enqueue(&mut self.mem, Gray::Closure(idx));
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
        let (idx, generation) = self
            .upvals
            .insert(upval, &mut self.mem, &mut self.gc.upvals)?;
        if mark_new(&mut self.gc.upvals, self.upvals.swept, idx, self.gc.phase) {
            self.gc.enqueue(&mut self.mem, Gray::Upval(idx));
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
        if self.threads.free == NONE && self.threads.slots.len() == self.thread_queue.capacity() {
            let more = self.thread_queue.capacity().max(4);
            self.mem.reserve(more * size_of::<u32>())?;
            self.thread_queue
                .reserve_exact(self.thread_queue.capacity() + more - self.thread_queue.len());
        }
        let (idx, generation) =
            self.threads
                .insert(Coroutine { id }, &mut self.mem, &mut self.gc.threads)?;
        if mark_new(&mut self.gc.threads, self.threads.swept, idx, self.gc.phase) {
            self.gc.enqueue(&mut self.mem, Gray::Thread(idx));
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

    #[inline]
    pub(crate) fn new_native(&mut self, native: Native) -> Result<NativeRef, MemoryError> {
        let size = native.heap_size();
        self.mem.charge(size)?;
        self.insert_native(native, size)
    }

    #[inline(always)]
    pub(crate) fn insert_native(
        &mut self,
        native: Native,
        size: usize,
    ) -> Result<NativeRef, MemoryError> {
        let host = matches!(native.kind, NativeKind::Host(_));
        match self
            .natives
            .insert(native, &mut self.mem, &mut self.gc.natives)
        {
            Ok((idx, generation)) => {
                if mark_new(&mut self.gc.natives, self.natives.swept, idx, self.gc.phase) {
                    self.gc.enqueue(&mut self.mem, Gray::Native(idx));
                }
                let generation = if host {
                    generation | NativeRef::HOST
                } else {
                    generation
                };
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
        self.natives.get_mut(r.idx, r.generation & !NativeRef::HOST)
    }

    #[inline]
    pub(crate) fn native(&self, r: NativeRef) -> &Native {
        self.natives.get(r.idx, r.generation & !NativeRef::HOST)
    }

    /// Counts a newly compiled chunk: each function by itself, and what
    /// they share, each with its entry here.
    pub(crate) fn add_proto(
        &mut self,
        proto: &Rc<Proto>,
        held: Temporary,
    ) -> Result<(), MemoryError> {
        fn count(p: &Proto) -> Result<usize, MemoryError> {
            u32::try_from(p.heap_size()).map_err(|_| MemoryError)?;
            p.protos.iter().try_fold(1usize, |n, child| {
                n.checked_add(count(child)?).ok_or(MemoryError)
            })
        }
        fn register(list: &mut Vec<Compiled>, p: &Rc<Proto>) {
            list.push(Compiled::Function(Rc::downgrade(p), p.heap_size() as u32));
            for child in &p.protos {
                register(list, child);
            }
        }
        let size = u32::try_from(proto.chunk.heap_size()).map_err(|_| MemoryError)?;
        let need = count(proto)?.checked_add(1).ok_or(MemoryError)?;
        let spare = self.compiled.capacity() - self.compiled.len();
        if need > spare {
            let more = need - spare;
            let target = self.compiled.capacity().max(4).max(more);
            let unit = size_of::<Compiled>();
            let grow = if self.mem.check(target.saturating_mul(unit)).is_ok() {
                target
            } else {
                more
            };
            let bytes = grow.checked_mul(unit).ok_or(MemoryError)?;
            self.mem.reserve(bytes)?;
            if self.compiled.try_reserve_exact(spare + grow).is_err() {
                self.mem.reserved -= bytes;
                return Err(MemoryError);
            }
        }
        // Every allocation is already paid for. No fallible step after transfer.
        self.mem.used += held.bytes;
        drop(held);
        self.compiled
            .push(Compiled::Chunk(Rc::downgrade(&proto.chunk), size));
        register(&mut self.compiled, proto);
        Ok(())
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
        self.mark_work = 0;
        self.revival_work = 0;
        let gc = &mut self.gc;
        if gc.phase != Phase::Pause {
            for marks in [
                &mut gc.strings,
                &mut gc.tables,
                &mut gc.closures,
                &mut gc.upvals,
                &mut gc.natives,
                &mut gc.threads,
            ] {
                marks.fill(false);
            }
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
        self.weak.clear();
    }

    #[inline]
    pub(crate) fn barrier_table(&mut self, t: TableRef, k: Value, v: Value) {
        self.gc.barrier_table(&mut self.mem, t, k, v);
    }

    #[inline]
    pub(crate) fn barrier_upval(&mut self, u: UpvalRef, v: Value) {
        self.gc.barrier_upval(&mut self.mem, u, v);
    }

    /// Marks a root.
    pub(crate) fn mark(&mut self, v: Value) {
        self.gc.mark(&mut self.mem, v);
    }

    /// The barrier for what the debug library stores into an object the
    /// collector may have traced (a native's upvalue, a closure's joined
    /// upvalue): while marking, it is reached too.
    pub(crate) fn barrier_stored(&mut self, v: Value, u: Option<UpvalRef>) {
        if self.gc.phase == Phase::Mark {
            self.gc.mark(&mut self.mem, v);
            if let Some(u) = u {
                self.gc.mark_upval(&mut self.mem, u);
            }
        }
    }

    pub(crate) fn closure_mut(&mut self, r: ClosureRef) -> &mut Closure {
        self.closures.get_mut(r.idx, r.generation)
    }

    pub(crate) fn mark_upval(&mut self, u: UpvalRef) {
        self.gc.mark_upval(&mut self.mem, u);
    }

    pub(crate) fn mark_table(&mut self, t: TableRef) {
        self.gc.mark(&mut self.mem, Value::Table(t));
    }

    /// Bound the gray stack when roots alone can fill it.
    pub(crate) fn trace_batch(
        &mut self,
        pending: &mut Ephemerons,
        info: &[crate::coro::Info],
    ) -> usize {
        if self.gc.gray.len() < BATCH {
            return 0;
        }
        let mut budget = BATCH;
        self.propagate_some(pending, info, &mut budget);
        BATCH - budget
    }

    /// Traces gray objects until `budget` units of work are spent (a unit
    /// is about one value looked at). Stacks are left to the VM, through
    /// `thread_queue`. False if the budget ran out.
    pub(crate) fn propagate_some(
        &mut self,
        pending: &mut Ephemerons,
        info: &[crate::coro::Info],
        budget: &mut usize,
    ) -> bool {
        let mut scratch: Vec<Value> = Vec::new();
        if pending.links.is_empty() {
            while *budget > 0 {
                let Some(gray) = self.gc.gray.pop() else {
                    return true;
                };
                self.trace(gray, info, budget, &mut scratch);
            }
        } else {
            while *budget > 0 {
                let Some(gray) = self.gc.gray.pop() else {
                    return true;
                };
                let (kind, slot) = match gray {
                    Gray::Table(i) => (0, i),
                    Gray::Closure(i) => (1, i),
                    Gray::Native(i) => (2, i),
                    Gray::Thread(i) => (3, i),
                    Gray::TablePart { .. } | Gray::Upval(_) => {
                        self.trace(gray, info, budget, &mut scratch);
                        continue;
                    }
                };
                if let Some(head) = pending.heads[kind].get_mut(slot as usize) {
                    let mut link = std::mem::replace(head, NONE);
                    while link != NONE {
                        let (item, owner, next) = pending.links[link as usize];
                        if owner == NONE {
                            self.gc.mark(&mut self.mem, item);
                        } else if let Some(t) = self.tables.at(owner) {
                            self.gc
                                .mark(&mut self.mem, t.get_hash(item, &self.strings, self.seed));
                        }
                        *budget -= 1;
                        if *budget == 0 {
                            // One key can occur in many weak tables. Finish
                            // its list and trace the key in a later slice.
                            *head = next;
                            self.gc.enqueue(&mut self.mem, gray);
                            return false;
                        }
                        link = next;
                    }
                }
                self.trace(gray, info, budget, &mut scratch);
            }
        }
        self.gc.gray.is_empty()
    }

    #[inline(always)]
    fn trace(
        &mut self,
        gray: Gray,
        info: &[crate::coro::Info],
        budget: &mut usize,
        scratch: &mut Vec<Value>,
    ) {
        match gray {
            Gray::Table(i) | Gray::TablePart { idx: i, .. } => {
                if let Some(t) = self.tables.at(i) {
                    if t.positions() == 0 {
                        if let Some(m) = t.meta {
                            self.gc.mark(&mut self.mem, Value::Table(m));
                        }
                        *budget -= 1;
                        return;
                    }
                    let (weak_keys, weak_values) = if t.meta.is_none() {
                        (false, false)
                    } else {
                        self.weakness(t)
                    };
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
                        let part = if t.positions() > u32::MAX as usize {
                            usize::MAX
                        } else if t.positions() <= BATCH
                            || self.mem.limit.saturating_sub(self.mem.total()) >= 128 << 10
                        {
                            // Amortize the continuation on large tables
                            // when the gray stack has room to grow.
                            1024
                        } else {
                            BATCH
                        };
                        let next = from.saturating_add(part).min(t.positions());
                        if next < t.positions() {
                            self.gc.enqueue(
                                &mut self.mem,
                                Gray::TablePart {
                                    idx: i,
                                    from: next as u32,
                                    moves: t.moves,
                                },
                            );
                        }
                        let work = t.mark_part(from, next, &mut self.gc, &mut self.mem);
                        *budget = budget.saturating_sub(work);
                    } else {
                        push_kept!(self.mem, self.weak, (i, weak_keys, weak_values));
                        if let Some(m) = t.meta {
                            self.gc.mark(&mut self.mem, Value::Table(m));
                        }
                        // Process weak keys together after tracing the roots.
                        // Clearing marks surviving strings.
                        if !weak_keys {
                            *budget = budget.saturating_sub(t.positions());
                            for (k, _) in t.entries() {
                                self.gc.mark(&mut self.mem, k);
                            }
                        }
                    }
                }
            }
            Gray::Closure(i) => {
                if let Some(c) = self.closures.at(i) {
                    c.proto.constants_for_gc(self.epoch, scratch);
                    *budget = budget.saturating_sub(c.upvals.len());
                    for &u in c.upvals.iter() {
                        self.gc.mark_upval(&mut self.mem, u);
                    }
                }
            }
            Gray::Upval(i) => match self.upvals.at(i) {
                Some(Upval::Closed(v)) => scratch.push(*v),
                Some(Upval::Open { thread, .. }) => {
                    if let Some(o) = info.get(*thread as usize).and_then(|i| i.object) {
                        self.gc.mark(&mut self.mem, Value::Thread(o));
                    }
                }
                None => {}
            },
            Gray::Thread(i) => {
                self.thread_queue.push(i);
            }
            Gray::Native(i) => {
                if let Some(n) = self.natives.at(i) {
                    scratch.extend_from_slice(&n.upvals);
                }
            }
        }
        *budget = budget.saturating_sub(1 + scratch.len());
        for &v in scratch.iter() {
            if !matches!(
                v,
                Value::Nil | Value::Bool(_) | Value::Int(_) | Value::Float(_)
            ) {
                self.gc.mark(&mut self.mem, v);
            }
        }
        scratch.clear();
    }

    /// Traces everything still gray, and the values of ephemerons whose
    /// keys turn out to be alive.
    /// Stops when the VM needs to trace stacks. Returns the units of work done.
    pub(crate) fn propagate(
        &mut self,
        pending: &mut Ephemerons,
        info: &[crate::coro::Info],
    ) -> usize {
        let mut work = 0usize;
        loop {
            let mut all = usize::MAX;
            self.propagate_some(pending, info, &mut all);
            work = work.saturating_add(usize::MAX - all);
            if !self.thread_queue.is_empty() {
                break;
            }
            work = work.saturating_add(self.mark_ephemerons(pending, None));
            if self.gc.gray.is_empty() {
                if !self.weak.is_empty() {
                    pending.release(&mut self.mem);
                }
                break;
            }
        }
        work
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

    /// A key already marked needs no link. Other keys pass through the
    /// gray stack if reached, including through a suspended thread.
    /// New entries in a scanned table pass the normal write barrier.
    /// Only atomic runs without a budget.
    pub(crate) fn mark_ephemerons(
        &mut self,
        pending: &mut Ephemerons,
        budget: Option<usize>,
    ) -> usize {
        let limit = budget.unwrap_or(usize::MAX);
        if budget.is_some() && pending.refused {
            return 0;
        }
        let mut work = 0usize;
        'scan: while pending.scanned < self.weak.len() && work < limit {
            let (i, weak_keys, weak_values) = self.weak[pending.scanned];
            let Some(t) = self.tables.at(i).filter(|_| weak_keys && !weak_values) else {
                work = work.saturating_add(1);
                pending.scanned += 1;
                continue;
            };
            // A rehash can move an unseen key behind the cursor. Existing
            // links still look up the current entry by key.
            let from = if pending.moves == t.moves {
                pending.position
            } else {
                0
            };
            pending.moves = t.moves;
            let end = if budget.is_some() {
                t.positions().min(from.saturating_add(1024))
            } else {
                t.positions()
            };
            for (pos, k, v) in t.entries_in(from, end) {
                if !is_collectable(v) || self.gc.is_marked(v) {
                    continue;
                }
                if !is_collectable(k) || self.gc.is_marked(k) {
                    self.gc.mark(&mut self.mem, v);
                    continue;
                }
                if pending.refused {
                    continue;
                }
                let entry = if budget.is_some() { (k, i) } else { (v, NONE) };
                match pending.wait(&mut self.mem, &self.gc, k, entry, &mut work, limit) {
                    Ok(true) => {}
                    Ok(false) => {
                        pending.position = pos;
                        return work.saturating_add((pos + 1 - from) * 2);
                    }
                    Err(_) => {
                        // A partial index cannot prove convergence. Give it
                        // back and pay for full passes in atomic.
                        work = work.saturating_add((pos + 1 - from).saturating_mul(2));
                        pending.release(&mut self.mem);
                        pending.refused = true;
                        if budget.is_some() {
                            return work;
                        }
                        continue 'scan;
                    }
                }
            }
            work = work.saturating_add((end - from).saturating_mul(2).max(1));
            if end == t.positions() {
                pending.scanned += 1;
                pending.position = 0;
            } else {
                pending.position = end;
            }
        }
        if pending.refused {
            pending.scanned = 0;
        }
        work
    }

    /// How many weak tables marking has found so far.
    pub(crate) fn weak_found(&self) -> usize {
        self.weak.len()
    }

    /// Clear weak values before resurrection, weak keys afterwards.
    pub(crate) fn clear_weak(&mut self, from: usize, keys: bool) -> usize {
        let mut work = 0usize;
        for &(i, weak_keys, weak_values) in self.weak.get(from..).unwrap_or(&[]) {
            work = work.saturating_add(1);
            let weak = if keys { weak_keys } else { weak_values };
            if !weak {
                continue;
            }
            let Some(t) = self.tables.at(i) else { continue };
            work = work.saturating_add(t.positions().saturating_mul(2));
            let mut gone = Vec::new();
            for (k, v) in t.entries() {
                let weak = if keys { k } else { v };
                if is_collectable(weak) && !self.gc.is_marked(weak) {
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
        work
    }

    // ---- finalizers ----

    /// Reserve weak and finalization storage before changing the table.
    /// Pending finalizers must fit even during an emergency collection.
    #[inline]
    pub(crate) fn register(
        &mut self,
        t: TableRef,
        weak: bool,
        fin: bool,
    ) -> Result<(), MemoryError> {
        let flags = self.table(t).moves;
        let add = weak && flags & Table::WEAK == 0;
        let fin = fin && flags & Table::FINALIZER == 0;
        macro_rules! room {
            ($list:expr,$len:expr,$ty:ty) => {
                if $len == $list.capacity() {
                    let more = $list.capacity().max(4);
                    self.mem.reserve(more * size_of::<$ty>())?;
                    $list.reserve_exact($list.capacity() + more - $list.len());
                }
            };
        }
        if add {
            room!(self.weak, self.weak_count, (u32, bool, bool));
        }
        if fin {
            room!(self.finobj, self.finobj.len(), TableRef);
            room!(
                self.tobefnz,
                self.tobefnz.len() + self.finobj.len(),
                TableRef
            );
            self.finobj.push(t);
            self.table_mut(t).moves |= Table::FINALIZER;
        }
        if add {
            self.weak_count += 1;
            self.table_mut(t).moves |= Table::WEAK;
        } else if !weak && flags & Table::WEAK != 0 {
            self.weak_count -= 1;
            self.table_mut(t).moves &= !Table::WEAK;
        }
        Ok(())
    }

    /// At the end of marking: registered tables not reached are to be
    /// finalized, the last registered first. They and what they reach are
    /// marked again (resurrected) until their finalizers have run. True if
    /// any was found.
    pub(crate) fn separate_unreached(&mut self) -> bool {
        let before = self.tobefnz.len();
        self.finobj.reverse();
        self.finobj.retain(|&t| {
            if self.gc.tables[t.idx as usize] {
                return true;
            }
            self.tables.get_mut(t.idx, t.generation).moves &= !Table::FINALIZER;
            self.tobefnz.push_back(t);
            false
        });
        self.finobj.reverse();
        self.tobefnz.len() != before
    }

    /// When the state closes: every registered table is to be finalized,
    /// reachable or not, the last registered first, after those already
    /// waiting.
    pub(crate) fn separate_all(&mut self) {
        for t in self.finobj.drain(..).rev() {
            self.tables.get_mut(t.idx, t.generation).moves &= !Table::FINALIZER;
            self.tobefnz.push_back(t);
            // While marking, a root found late is marked as a barrier
            // would (the roots are marked again at the end anyway).
            if self.gc.phase == Phase::Mark {
                self.gc.mark(&mut self.mem, Value::Table(t));
            }
        }
    }

    /// Tables waiting for their finalizers are roots.
    pub(crate) fn mark_finalizing(
        &mut self,
        pending: &mut Ephemerons,
        info: &[crate::coro::Info],
    ) -> usize {
        let mut work = 0usize;
        for i in 0..self.tobefnz.len() {
            let t = self.tobefnz[i];
            self.gc.mark(&mut self.mem, Value::Table(t));
            work = work.saturating_add(self.trace_batch(pending, info));
        }
        work
    }

    /// Sweeps up to `budget` slots. True after the last arena.
    pub(crate) fn sweep_some(&mut self, budget: &mut usize) -> bool {
        // Drop captured host strings before testing their sharing counts.
        if !self
            .natives
            .sweep_some(&mut self.gc.natives, &mut self.mem, budget, |_, n| {
                n.heap_size()
            })
        {
            return false;
        }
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
            // A host handle or a waiting library call shares this block.
            // Reimport never makes another slot with the same Rc.
            if s.shared().is_some_and(|rc| Rc::strong_count(rc) > 1) {
                self.gc.strings[idx as usize] = true;
                continue;
            }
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
            threads,
            thread_queue,
            weak_count,
            ..
        } = self;
        strings.sweep_some(&mut gc.strings, mem, budget, |_, s| s.heap_size())
            && tables.sweep_some(&mut gc.tables, mem, budget, |_, t| {
                *weak_count -= usize::from(t.moves & Table::WEAK != 0);
                t.heap_size()
            })
            && closures.sweep_some(&mut gc.closures, mem, budget, |_, c| {
                Closure::upval_bytes(c.upvals.len())
            })
            && upvals.sweep_some(&mut gc.upvals, mem, budget, |_, _| 0)
            && threads.sweep_some(&mut gc.threads, mem, budget, |_, c| {
                thread_queue.push(c.id);
                0
            })
    }

    /// The VM has returned the dead threads' stacks and released the
    /// handles and buffers owned by dead callbacks.
    pub(crate) fn finish_cycle(&mut self) {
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
        macro_rules! trim {
            ($list:expr,$need:expr,$ty:ty) => {{
                let before = $list.capacity();
                let need = $need;
                if need <= before / 4 && before != 0 {
                    $list.shrink_to(need);
                    mem.reserved -= (before - $list.capacity()) * size_of::<$ty>();
                }
            }};
        }
        trim!(
            self.gc.gray,
            GRAY.max(mem.used / 256 / size_of::<Gray>()),
            Gray
        );
        self.weak.clear();
        trim!(self.weak, self.weak_count, (u32, bool, bool));
        trim!(self.compiled, self.compiled.len(), Compiled);
        let registered = self.finobj.len() + self.tobefnz.len();
        trim!(self.finobj, registered, TableRef);
        trim!(self.tobefnz, registered, TableRef);
        self.gc.phase = Phase::Pause;
        // Estimate the share held only for finalization from the work
        // tracing it. All bytes still count, but only ordinary survivors
        // earn room to grow before the next cycle.
        let used = mem.live();
        let mut live = used as u128;
        if self.revival_work != 0 {
            live = live * self.mark_work as u128
                / (self.mark_work as u128 + self.revival_work as u128);
        }
        let growth = live * self.pause.saturating_sub(100) as u128 / 100;
        let mut next = (used as u128 + growth.max(256 << 10)).min(usize::MAX as u128) as usize;
        if mem.limit != usize::MAX {
            let headroom = (mem.limit.saturating_sub(mem.total())) / 2;
            next = next.min(used + headroom);
        }
        mem.set_threshold(next);
    }

    #[cfg(test)]
    pub(crate) fn inventory(&self) -> usize {
        let mut bytes = self.gc.gray.capacity() * size_of::<Gray>()
            + (self.thread_queue.capacity() + self.intern.capacity()) * size_of::<u32>()
            + (self.finobj.capacity() + self.tobefnz.capacity()) * size_of::<TableRef>()
            + self.weak.capacity() * size_of::<(u32, bool, bool)>()
            + self.compiled.capacity() * size_of::<Compiled>();
        for entry in &self.compiled {
            let size = match entry {
                Compiled::Chunk(_, size) | Compiled::Function(_, size) => *size,
            };
            bytes += size as usize;
        }
        macro_rules! arena {
            ($name:ident, $ty:ty, $owned:expr) => {{
                let arena = &self.$name;
                bytes += arena.slots.capacity() * size_of::<Slot<$ty>>();
                bytes += self.gc.$name.capacity();
                for obj in arena.slots.iter().filter_map(|slot| slot.obj.as_ref().ok()) {
                    bytes += ($owned)(obj);
                }
            }};
        }
        arena!(strings, LuaStr, LuaStr::heap_size);
        arena!(tables, Table, Table::heap_size);
        arena!(closures, Closure, |c: &Closure| Closure::upval_bytes(
            c.upvals.len()
        ));
        arena!(natives, Native, Native::heap_size);
        arena!(threads, Coroutine, |_| 0usize);
        arena!(upvals, Upval, |_| 0usize);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(h: &mut Heap, t: TableRef, key: Value, value: Value) {
        h.tables
            .get_mut(t.idx, t.generation)
            .set(key, value, &h.strings, h.seed, &mut h.mem)
            .unwrap();
        h.barrier_table(t, key, value);
    }

    #[test]
    fn waiting_entries_follow_edits_between_slices() {
        let mut h = Heap::new();
        let key = Value::Table(h.new_table(0, 0).unwrap());
        let old = Value::Table(h.new_table(0, 0).unwrap());
        let kept = Value::Table(h.new_table(0, 0).unwrap());
        let mut owners = Vec::new();
        for i in 0..32 {
            let t = h.new_table(0, 1).unwrap();
            let v = match i {
                0 | 1 => old,
                2 => kept,
                _ => Value::Table(h.new_table(0, 0).unwrap()),
            };
            store(&mut h, t, key, v);
            owners.push(t);
        }
        h.start_collection();
        let mut pending = Ephemerons::default();
        for &t in &owners {
            set_mark(&mut h.gc.tables, t.idx);
            push_kept!(h.mem, h.weak, (t.idx, true, false));
        }
        h.mark_ephemerons(&mut pending, Some(usize::MAX));
        assert_eq!(pending.links.len(), owners.len());
        assert_eq!(h.mem.total(), h.inventory() + pending.bytes);
        let young = Value::Table(h.new_table(0, 0).unwrap());
        store(&mut h, owners[0], key, Value::Nil);
        store(&mut h, owners[1], key, young);
        for i in 1..100 {
            store(&mut h, owners[2], Value::Int(i), Value::Int(i));
        }
        assert!(!h.propagate_some(&mut pending, &[], &mut 1));
        assert!(h.propagate(&mut pending, &[]) >= owners.len() - 1);
        assert!(h.gc.is_marked(young) && h.gc.is_marked(kept));
        assert!(!h.gc.is_marked(old));
        assert_eq!(pending.bytes, 0);
        assert_eq!(h.mem.total(), h.inventory() + pending.bytes);
    }

    fn chain_work(n: usize, many: bool, order: usize, refuse: usize, slice: usize) -> usize {
        let mut h = Heap::new();
        h.seed = 17;
        let mode = h.new_str(b"__mode").unwrap();
        let k = h.new_str(b"k").unwrap();
        h.mode_key = Some(mode);
        let mt = h.new_table(0, 1).unwrap();
        store(&mut h, mt, Value::Str(mode), Value::Str(k));
        let keys: Vec<_> = (0..=n)
            .map(|_| Value::Table(h.new_table(0, 0).unwrap()))
            .collect();
        let mut tables = Vec::new();
        for j in 0..n {
            if many || j == 0 {
                let t = h.new_table(0, 0).unwrap();
                h.table_mut(t).meta = Some(mt);
                tables.push(t);
            }
            let i = match order {
                0 => j,
                1 => n - 1 - j,
                _ => (j * 137 + 31) % n,
            };
            let bridge = h.new_table(1, 0).unwrap();
            store(&mut h, bridge, Value::Int(1), keys[i + 1]);
            store(
                &mut h,
                *tables.last().unwrap(),
                keys[i],
                Value::Table(bridge),
            );
        }
        h.start_collection();
        let mut pending = Ephemerons::default();
        for t in tables {
            h.mark_table(t);
            let mut budget = usize::MAX;
            h.propagate_some(&mut pending, &[], &mut budget);
        }
        // A root reached after the weak tables have been traced.
        h.mark(keys[0]);
        let before = h.mem.used;
        if refuse == usize::MAX {
            h.mem.limit = h.mem.total();
        } else {
            h.mem.refuse = refuse;
        }
        let mut work = 0;
        if slice != 0 {
            loop {
                let scan = h.mark_ephemerons(&mut pending, Some(slice));
                assert!(scan <= slice + 2048, "{scan} units in a slice of {slice}");
                if scan == 0 {
                    break;
                }
                work += scan;
            }
            assert_eq!(pending.scanned, h.weak.len());
        }
        work += h.propagate(&mut pending, &[]);
        assert!(keys.iter().all(|&v| h.gc.is_marked(v)));
        assert_eq!(before, h.mem.used);
        assert_eq!(h.inventory(), h.mem.total());
        assert!(work >= n * 2, "unpaid scans: {work} for {n} links");
        work
    }

    #[test]
    fn rehash_during_ephemeron_scan() {
        let mut h = Heap::new();
        let mut pending = Ephemerons::default();
        let t = h.new_table(0, 2048).unwrap();
        let mut keys = Vec::new();
        for _ in 0..1500 {
            let k = Value::Table(h.new_table(0, 0).unwrap());
            let v = Value::Table(h.new_table(0, 0).unwrap());
            store(&mut h, t, k, v);
            keys.push((k, v));
        }
        h.start_collection();
        set_mark(&mut h.gc.tables, t.idx);
        push_kept!(h.mem, h.weak, (t.idx, true, false));
        h.mark_ephemerons(&mut pending, Some(3500));
        assert_eq!(pending.position, 1024);
        for i in 1..=2048 {
            store(&mut h, t, Value::Int(-i), Value::Int(i));
        }
        assert_ne!(pending.moves, h.table(t).moves);
        while h.mark_ephemerons(&mut pending, Some(100)) != 0 {}
        for &(k, _) in &keys {
            h.mark(k);
        }
        h.propagate(&mut pending, &[]);
        assert!(keys.iter().all(|&(_, v)| h.gc.is_marked(v)));
    }

    #[test]
    fn ephemeron_scans_stop_within_one_part() {
        for many in [false, true] {
            chain_work(8192, many, 2, 0, 127);
        }
    }

    #[test]
    fn ephemeron_work_tracks_links() {
        for many in [false, true] {
            for order in 0..3 {
                let small = chain_work(128, many, order, 0, 0);
                let large = chain_work(1024, many, order, 0, 0);
                assert!(large <= 10 * small);
                // One head array and links of capacities 16, 32, 64, 128.
                // With no index only one bridge per pass becomes reachable.
                for refuse in (1..=5).chain([usize::MAX]) {
                    let work = chain_work(128, many, order, refuse, 0);
                    assert!(work >= 128 * 128);
                }
            }
        }
    }

    #[test]
    fn waiting_threads_do_not_end_marking() {
        let mut h = Heap::new();
        h.start_collection();
        let mut pending = Ephemerons::default();
        for i in 0..32 {
            let t = h.new_thread(i).unwrap();
            h.mark(Value::Thread(t));
        }
        assert!(h.propagate_some(&mut pending, &[], &mut 128));
    }

    #[test]
    fn sweep_needs_no_extra_room() {
        let mut h = Heap::new();
        for _ in 0..64 {
            h.new_table(0, 0).unwrap();
        }
        h.mem.limit = h.mem.total();
        h.start_collection();
        let mut all = usize::MAX;
        h.sweep_some(&mut all);
        assert!(h.mem.total() <= h.mem.limit);
    }

    #[test]
    fn small_root_lists_are_reused() {
        let lua = crate::Lua::new();
        drop(lua.loaded().unwrap());
        assert!(lua.inner.vm.borrow().roots.capacity() > 0);
    }

    #[test]
    fn a_limit_with_room_keeps_large_marking_steps() {
        let mut h = Heap::new();
        h.mem.limit = 1 << 26;
        let t = h.new_table(1024, 0).unwrap();
        h.start_collection();
        let mut pending = Ephemerons::default();
        h.mark_table(t);
        h.propagate_some(&mut pending, &[], &mut 1);
        assert!(h.gc.gray.is_empty());
    }

    #[test]
    fn queued_finalizers_have_room_at_registration() {
        let mut h = Heap::new();
        for _ in 0..2048 {
            let t = h.new_table(0, 0).unwrap();
            h.register(t, false, true).unwrap();
        }
        h.start_collection();
        let mut pending = Ephemerons::default();
        h.mark_table(h.finobj[0]);
        let before = h.mem.total();
        assert!(h.separate_unreached());
        h.mark_finalizing(&mut pending, &[]);
        assert_eq!(h.inventory(), h.mem.total());
        assert!(h.mem.total() <= before + 4096);
    }

    #[test]
    fn starting_a_cycle_does_not_trace_host_roots() {
        let lua = crate::Lua::new();
        let f = lua.load("return 1").into_function().unwrap();
        let threads: Vec<_> = (0..64)
            .map(|_| lua.create_thread(f.clone()).unwrap())
            .collect();
        let mut vm = lua.inner.vm.borrow_mut();
        vm.gc_work(0, None);
        assert!(vm.heap.thread_queue.is_empty());
        drop(vm);
        drop(threads);
    }

    #[test]
    fn arena_and_collector_storage() {
        let mut h = Heap::new();
        let t = h.new_table(0, 0).unwrap();
        let slots = h.tables.slots.capacity() * size_of::<Slot<Table>>();
        assert_eq!(
            h.mem.total(),
            slots + h.gc.tables.capacity() + GRAY * size_of::<Gray>()
        );
        let before = h.mem.total();
        h.register(t, false, true).unwrap();
        h.start_collection();
        h.mark_table(t);
        assert_eq!(
            h.mem.total() - before,
            (h.finobj.capacity() + h.tobefnz.capacity()) * size_of::<TableRef>()
        );
    }

    #[test]
    fn compiled_storage_is_released() {
        let lua = crate::Lua::new_with(crate::StdLib::NONE, crate::LuaOptions::new()).unwrap();
        let fs: Vec<_> = (0..100)
            .map(|_| lua.load("return 1").into_function().unwrap())
            .collect();
        drop(fs);
        lua.gc_collect().unwrap();
        assert_eq!(lua.inner.vm.borrow().heap.compiled.capacity(), 0);
    }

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
                    .ok()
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

    /// At half load a drawn key shares its bucket with 0.25 earlier keys
    /// on average. Check each seed separately so a bad one cannot hide.
    #[test]
    fn buckets_spread_each_shape_for_each_seed() {
        const N: usize = 1024;
        let strings: Vec<_> = (0..N)
            .map(|i| {
                [
                    format!("x{i}"),
                    format!("{i:08x}"),
                    format!("user:{i}:name"),
                ]
            })
            .collect();
        let mut seed = 0x37b4_18fa_cade_42d1u64;
        for _ in 0..64 {
            for shape in 0..=57 {
                let mut buckets = [0u16; 2 * N];
                let mut pairs = 0;
                for (i, names) in strings.iter().enumerate() {
                    // Move the ten varying bits through every position in a word.
                    let word;
                    let key = if shape <= 54 {
                        word = (((i as u64) << shape) ^ 0x1234567).to_le_bytes();
                        &word[..]
                    } else {
                        names[shape - 55].as_bytes()
                    };
                    let at = intern_hash(seed, key) as usize % buckets.len();
                    pairs += usize::from(buckets[at]);
                    buckets[at] += 1;
                }
                assert!(
                    pairs <= N / 2,
                    "seed {seed:x}, shape {shape}: {pairs} pairs for {N} keys"
                );
            }
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        }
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
                slot + block.next_multiple_of(align_of::<usize>()) + grown,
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
