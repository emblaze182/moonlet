//! The embedding API, shaped like mlua's: a program that uses mlua today
//! changes little to use moonlet.

use crate::error::{Error, Result};
use crate::heap::{LuaStr, MemoryError, Native, NativeKind};
use crate::stack::StackGuard;
use crate::value::Value as V;
use crate::vm::{Exit, MAX_HOST_DEPTH, Raised, RtError, Vm};
use std::cell::RefCell;
use std::fmt;
use std::rc::{Rc, Weak};

/// A host function as the engine keeps it.
pub(crate) type HostFn = dyn Fn(&Lua, &mut Exchange, usize) -> std::result::Result<(), RtError>;

#[cold]
#[inline(never)]
fn callback_error(e: Error) -> RtError {
    match e {
        Error::MemoryError(_) => RtError::memory(),
        Error::StepLimit => RtError::steps(),
        other => RtError::host(other),
    }
}

// Calls with scalar arguments or results need neither handles nor drops.
// Keep enough inline for the largest tuple.
pub(crate) struct Exchange {
    count: usize,
    inline: [V; 12],
    values: Vec<Value>,
}

pub(crate) struct Inner {
    pub vm: RefCell<Vm>,
    globals: Table,
    /// Root slots of dropped handles, to free at the next chance.
    pub released: RefCell<Vec<u32>>,
}

/// A Lua state.
///
/// A state is used from one thread: it is neither `Send` nor `Sync`.
/// Cloning a `Lua` gives another handle to the same state.
#[derive(Clone)]
pub struct Lua {
    pub(crate) inner: Rc<Inner>,
}

/// The standard libraries a state can have. The base library (`print`,
/// `pairs`, `pcall` and the rest) is always there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdLib(u32);

impl StdLib {
    /// `string`, with patterns, `format` and `pack`; strings also get it
    /// as their metatable's `__index` (`s:upper()`).
    pub const STRING: StdLib = StdLib(1);
    /// `table`.
    pub const TABLE: StdLib = StdLib(1 << 1);
    /// `math`, with C Lua's random generator.
    pub const MATH: StdLib = StdLib(1 << 2);
    /// `utf8`.
    pub const UTF8: StdLib = StdLib(1 << 3);
    /// `os.time`, `os.clock`, `os.date`, `os.difftime` and a "C"-only
    /// `os.setlocale`: no files, processes or environment.
    pub const OS: StdLib = StdLib(1 << 4);
    /// `coroutine`.
    pub const COROUTINE: StdLib = StdLib(1 << 5);
    /// `debug`, as C Lua's (being built up to all of it): it reaches into
    /// other functions' locals, upvalues and metatables, so a sandbox
    /// leaves it out.
    pub const DEBUG: StdLib = StdLib(1 << 6);
    /// None but the base library.
    pub const NONE: StdLib = StdLib(0);
    /// Every library but `OS` and `DEBUG`.
    pub const ALL_SAFE: StdLib = StdLib(1 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 5);

    /// Whether every library of `other` is in `self`.
    pub fn contains(self, other: StdLib) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for StdLib {
    type Output = StdLib;
    fn bitor(self, rhs: StdLib) -> StdLib {
        StdLib(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for StdLib {
    fn bitor_assign(&mut self, rhs: StdLib) {
        self.0 |= rhs.0;
    }
}

/// Options for a new state. There are none yet; this keeps mlua's shape.
#[derive(Clone, Debug, Default)]
pub struct LuaOptions {}

impl LuaOptions {
    /// The default options.
    pub fn new() -> Self {
        LuaOptions {}
    }
}

/// A Lua value as the host sees it.
#[derive(Clone, Default)]
pub enum Value {
    /// `nil`.
    #[default]
    Nil,
    /// `true` or `false`.
    Boolean(bool),
    /// A number of the integer subtype.
    Integer(i64),
    /// A number of the float subtype.
    Number(f64),
    /// A string: bytes, not necessarily UTF-8.
    String(String),
    /// A table, held for the host.
    Table(Table),
    /// A function, Lua's or the host's.
    Function(Function),
    /// A coroutine, which the host can only hold and give back.
    Thread(Thread),
}

impl Value {
    // Scalars own nothing. Avoid calling the destructor across the
    // crate boundary for each one that crosses the host boundary.
    #[inline]
    fn scalar(self) -> std::result::Result<V, Self> {
        let v = match self {
            Self::Nil => V::Nil,
            Self::Boolean(b) => V::Bool(b),
            Self::Integer(i) => V::Int(i),
            Self::Number(f) => V::Float(f),
            _ => return Err(self),
        };
        std::mem::forget(self);
        Ok(v)
    }

    /// The name `type()` gives the value: "nil", "number", "string"...
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Boolean(_) => "boolean",
            Value::Integer(_) | Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Table(_) => "table",
            Value::Function(_) => "function",
            Value::Thread(_) => "thread",
        }
    }

    /// Whether the value is `nil`.
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// The boolean, if the value is one.
    pub fn as_boolean(&self) -> Option<bool> {
        match self {
            Value::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    /// The integer, if the value is an integer (not a float).
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            _ => None,
        }
    }

    /// The float, if the value is a float (not an integer).
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The value as an `i64`: an integer, or a float with an integral value
    /// in range.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            Value::Number(n) => crate::number::float_to_int(*n),
            _ => None,
        }
    }

    /// The value as an `f64`: a float, or an integer converted.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Integer(i) => Some(*i as f64),
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The text, if the value is a string of valid UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => s.to_str().ok(),
            _ => None,
        }
    }

    /// The string, if the value is one.
    pub fn as_string(&self) -> Option<&String> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The table, if the value is one.
    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    /// The function, if the value is one.
    pub fn as_function(&self) -> Option<&Function> {
        match self {
            Value::Function(f) => Some(f),
            _ => None,
        }
    }

    /// The coroutine, if the value is one.
    pub fn as_thread(&self) -> Option<&Thread> {
        match self {
            Value::Thread(t) => Some(t),
            _ => None,
        }
    }

    /// Whether the value is a boolean.
    pub fn is_boolean(&self) -> bool {
        matches!(self, Value::Boolean(_))
    }

    /// Whether the value is an integer.
    pub fn is_integer(&self) -> bool {
        matches!(self, Value::Integer(_))
    }

    /// Whether the value is a float.
    pub fn is_number(&self) -> bool {
        matches!(self, Value::Number(_))
    }

    /// Whether the value is a string.
    pub fn is_string(&self) -> bool {
        matches!(self, Value::String(_))
    }

    /// Whether the value is a table.
    pub fn is_table(&self) -> bool {
        matches!(self, Value::Table(_))
    }

    /// Whether the value is a function.
    pub fn is_function(&self) -> bool {
        matches!(self, Value::Function(_))
    }

    /// Whether the value is a coroutine.
    pub fn is_thread(&self) -> bool {
        matches!(self, Value::Thread(_))
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Nil => write!(f, "nil"),
            Value::Boolean(b) => write!(f, "{b}"),
            Value::Integer(i) => write!(f, "{i}"),
            Value::Number(n) => write!(f, "{n}"),
            Value::String(s) => write!(f, "{:?}", s.to_string_lossy()),
            Value::Table(_) => write!(f, "table"),
            Value::Function(_) => write!(f, "function"),
            Value::Thread(_) => write!(f, "thread"),
        }
    }
}

/// Several values: arguments or results.
#[derive(Clone, Debug, Default)]
pub struct MultiValue(Vec<Value>);

impl MultiValue {
    /// No values.
    pub fn new() -> Self {
        MultiValue(Vec::new())
    }
    /// These values, in order.
    pub fn from_vec(v: Vec<Value>) -> Self {
        MultiValue(v)
    }
    /// The values, in order.
    pub fn into_vec(self) -> Vec<Value> {
        self.0
    }
}

impl std::ops::Deref for MultiValue {
    type Target = Vec<Value>;
    fn deref(&self) -> &Vec<Value> {
        &self.0
    }
}

impl std::ops::DerefMut for MultiValue {
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        &mut self.0
    }
}

/// A Lua string: bytes, not necessarily UTF-8. It holds nothing of the
/// state: a long string shares its bytes with it, a short one is a copy,
/// in the value itself up to 7 bytes.
#[derive(Clone)]
pub struct String {
    bytes: Bytes,
}

#[derive(Clone)]
enum Bytes {
    Inline(u8, [u8; 7]),
    Shared(Rc<[u8]>, u32),
}
// The slot beside the Rc avoids a second allocation on export. It fits
// in Value's existing space even though String needs a third word.
// The sizes with 64-bit pointers; with 32-bit ones they are smaller.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<String>() == 24 && size_of::<Value>() == 24);

impl String {
    #[inline(always)]
    fn create(vm: &mut Vm, bytes: &[u8]) -> Result<String> {
        vm.check_gc();
        // Long strings have a fresh slot. Keep the host's reference
        // directly instead of looking the allocation up again.
        if bytes.len() > crate::heap::SHORT_STRING {
            return with_room(vm, |vm| {
                let rc = vm.heap.long_bytes(bytes)?;
                let s = vm.heap.insert_long(rc.clone())?;
                Ok(String {
                    bytes: Bytes::Shared(rc, s.idx),
                })
            });
        }
        let s = with_room(vm, |vm| vm.heap.new_str(bytes))?;
        Ok(String::of(s.idx, vm.heap.str(s)))
    }

    /// The host's copy of a string of the state.
    #[inline]
    fn of(slot: u32, s: &LuaStr) -> String {
        match s {
            LuaStr::Shared { rc, .. } => String {
                bytes: Bytes::Shared(rc.clone(), slot),
            },
            // The inline slot already has zeroes past the end. Copy its
            // first seven bytes in one piece even for a shorter string.
            LuaStr::Inline { len, bytes, .. } if *len <= 7 => {
                let mut inline = [0; 7];
                inline.copy_from_slice(&bytes[..7]);
                String {
                    bytes: Bytes::Inline(*len, inline),
                }
            }
            LuaStr::Inline { .. } => String::copy(s.bytes()),
        }
    }

    #[inline]
    fn copy(bytes: &[u8]) -> String {
        let mut inline = [0; 7];
        let bytes = match inline.get_mut(..bytes.len()) {
            Some(to) => {
                to.copy_from_slice(bytes);
                Bytes::Inline(bytes.len() as u8, inline)
            }
            None => Bytes::Shared(Rc::from(bytes), u32::MAX),
        };
        String { bytes }
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Inline(len, bytes) => bytes.get(..usize::from(*len)).unwrap_or_default(),
            Bytes::Shared(s, _) => s,
        }
    }

    /// The text, if it is UTF-8.
    pub fn to_str(&self) -> Result<&str> {
        std::str::from_utf8(self.as_bytes()).map_err(|e| Error::FromLuaConversionError {
            from: "string",
            to: "&str".into(),
            message: Some(e.to_string()),
        })
    }

    /// The text, with invalid UTF-8 replaced.
    pub fn to_string_lossy(&self) -> std::string::String {
        std::string::String::from_utf8_lossy(self.as_bytes()).into_owned()
    }
}

/// Equal bytes.
impl PartialEq for String {
    fn eq(&self, other: &String) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for String {}

impl std::hash::Hash for String {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl fmt::Debug for String {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.to_string_lossy())
    }
}

impl PartialEq<str> for String {
    fn eq(&self, other: &str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl PartialEq<&str> for String {
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

/// Keeps an object alive while the host holds it.
pub(crate) struct Root {
    lua: Weak<Inner>,
    /// Globals are marked directly and need no slot (u32::MAX).
    slot: u32,
    /// The object: alive while the root is, so no other
    /// object has its reference meanwhile.
    obj: V,
}

/// Whether two roots hold the same object: as `rawequal`, of the same
/// live state.
fn same_object(a: &Rc<Root>, b: &Rc<Root>) -> bool {
    if Rc::ptr_eq(a, b) {
        return true;
    }
    if a.lua.strong_count() == 0 || !Weak::ptr_eq(&a.lua, &b.lua) {
        return false;
    }
    match (a.obj, b.obj) {
        (V::Table(x), V::Table(y)) => x == y,
        (V::Closure(x), V::Closure(y)) => x == y,
        (V::Native(x), V::Native(y)) => x == y,
        (V::Thread(x), V::Thread(y)) => x == y,
        _ => false,
    }
}

const ROOT_BYTES: usize = size_of::<Root>() + 2 * size_of::<usize>();

impl Drop for Root {
    fn drop(&mut self) {
        let Some(inner) = self.lua.upgrade() else {
            return;
        };
        if let Ok(mut vm) = inner.vm.try_borrow_mut() {
            release_root(&mut vm, self.slot);
        } else if let Ok(mut list) = inner.released.try_borrow_mut() {
            // A finalizer or the collector can drop a host closure holding handles.
            list.push(self.slot);
        }
    }
}

/// A Lua table held by the host.
#[derive(Clone)]
pub struct Table {
    root: Rc<Root>,
}

/// A Lua function held by the host.
#[derive(Clone)]
pub struct Function {
    root: Rc<Root>,
}

/// A coroutine held by the host: made by `Lua::create_thread` (or got from
/// a script), run with `Thread::resume`, as mlua's `Thread`.
///
/// ```
/// use moonlet::{Lua, ThreadStatus};
/// let lua = Lua::new();
/// let f: moonlet::Function = lua
///     .load("return function(a) local b = coroutine.yield(a + 1) return a + b end")
///     .eval()?;
/// let co = lua.create_thread(f)?;
/// assert_eq!(co.resume::<i64>(1)?, 2);
/// assert_eq!(co.status(), ThreadStatus::Resumable);
/// assert_eq!(co.resume::<i64>(10)?, 11);
/// assert_eq!(co.status(), ThreadStatus::Finished);
/// # Ok::<(), moonlet::Error>(())
/// ```
#[derive(Clone)]
pub struct Thread {
    root: Rc<Root>,
}

/// Where a coroutine held by the host stands (mlua's `ThreadStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    /// Not started yet, or waiting after a yield: `resume` goes on with it.
    Resumable,
    /// Running, or waiting for a coroutine it resumed.
    Running,
    /// Its function returned.
    Finished,
    /// It ended with an error.
    Error,
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Table({})", self.root.slot)
    }
}

/// Two handles are equal when they hold the same table, as `rawequal`
/// compares (`__eq` is not asked). A handle whose state is gone is equal
/// only to its own clones.
impl PartialEq for Table {
    fn eq(&self, other: &Self) -> bool {
        same_object(&self.root, &other.root)
    }
}

/// Two handles are equal when they hold the same function, as `rawequal`
/// compares. A handle whose state is gone is equal only to its own clones.
impl PartialEq for Function {
    fn eq(&self, other: &Self) -> bool {
        same_object(&self.root, &other.root)
    }
}

/// Two handles are equal when they hold the same coroutine. A handle whose
/// state is gone is equal only to its own clones.
impl PartialEq for Thread {
    fn eq(&self, other: &Self) -> bool {
        same_object(&self.root, &other.root)
    }
}

/// A byte buffer for a host library to build its results in (an encoder's
/// text, say) as the engine's own library functions build theirs: its
/// bytes count against the state's memory limit while it holds them, its
/// spare capacity included, and scripts see them in
/// `collectgarbage("count")`. Made by [`Lua::create_buffer`]; dropping it
/// gives the memory back.
///
/// ```
/// let lua = moonlet::Lua::new();
/// let times = lua.create_function(|lua, (text, n): (moonlet::String, usize)| {
///     let mut out = lua.create_buffer()?;
///     for _ in 0..n {
///         out.push(text.as_bytes())?;
///     }
///     out.take_string()
/// })?;
/// lua.globals().set("times", times)?;
/// lua.set_memory_limit(1 << 20)?;
/// assert_eq!(lua.load("return times('ab', 3)").eval::<String>()?, "ababab");
/// // Past the limit, a memory error, which the script may catch.
/// assert!(!lua.load("return pcall(times, 'x', 1 << 21)").eval::<bool>()?);
/// # Ok::<(), moonlet::Error>(())
/// ```
pub struct Buffer {
    lua: Weak<Inner>,
    bytes: crate::heap::Bytes,
    /// Bytes pushed since a step was last charged for them.
    uncharged: usize,
}

impl Buffer {
    fn state(&self) -> Result<Rc<Inner>> {
        self.lua
            .upgrade()
            .ok_or(Error::StateUnavailable("the Lua state is gone"))
    }

    /// Adds `bytes` at the end, and charges a step for each KB added, as
    /// the engine's library functions do (see [`Lua::charge_steps`]).
    /// Fails with [`Error::MemoryError`] rather than pass the memory limit
    /// (after collecting garbage, as the engine does for its own), or with
    /// [`Error::StepLimit`] past the step limit; the buffer is then as it
    /// was.
    pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
        let uncharged = self.uncharged + bytes.len();
        if bytes.len() <= self.bytes.data.capacity() - self.bytes.data.len()
            && uncharged < crate::stdlib::BYTES_PER_STEP
            && self.lua.strong_count() > 0
        {
            self.bytes.data.extend_from_slice(bytes);
            self.uncharged = uncharged;
            return Ok(());
        }
        self.push_counted(bytes)
    }

    /// `push` when the buffer grows or a step is due.
    fn push_counted(&mut self, bytes: &[u8]) -> Result<()> {
        let inner = self.state()?;
        let mut vm = inner.vm()?;
        let needed = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or_else(memory_error)?;
        if needed > self.bytes.data.capacity() {
            self.grow(&mut vm, needed)?;
        }
        let uncharged = self.uncharged + bytes.len();
        charge(&mut vm, (uncharged / crate::stdlib::BYTES_PER_STEP) as u64)?;
        self.uncharged = uncharged % crate::stdlib::BYTES_PER_STEP;
        self.bytes.data.extend_from_slice(bytes);
        Ok(())
    }

    /// Room for `needed` bytes: twice the capacity if the limit allows,
    /// else just what is needed.
    fn grow(&mut self, vm: &mut Vm, needed: usize) -> Result<()> {
        vm.check_gc();
        let growth = with_room(vm, |vm| self.bytes.growth(&vm.heap.mem, needed))?;
        self.bytes.grow(growth).map_err(|_| memory_error())
    }

    /// The bytes pushed so far; none once the state is gone.
    pub fn as_bytes(&self) -> &[u8] {
        if self.lua.strong_count() == 0 {
            return &[];
        }
        &self.bytes
    }

    /// The number of bytes pushed so far; 0 once the state is gone.
    #[inline(always)]
    pub fn len(&self) -> usize {
        if self.lua.strong_count() == 0 {
            0
        } else {
            self.bytes.data.len()
        }
    }

    /// Whether the buffer holds no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Keeps the first `len` bytes, or all if there are fewer. The
    /// capacity stays, and is still counted.
    pub fn truncate(&mut self, len: usize) {
        self.bytes.data.truncate(len);
    }

    /// Takes all the bytes away. The capacity stays, and is still counted.
    pub fn clear(&mut self) {
        self.bytes.data.clear();
    }

    /// The bytes as a Lua string; the buffer is empty afterwards, keeps its
    /// capacity and may be used again. The string is a copy in the state's
    /// memory, so it needs room of its own while the buffer still holds
    /// the bytes: past the limit, [`Error::MemoryError`], and the buffer as
    /// it was.
    pub fn take_string(&mut self) -> Result<String> {
        let inner = self.state()?;
        let out = String::create(&mut *inner.vm()?, &self.bytes)?;
        self.bytes.data.clear();
        Ok(out)
    }
}

impl fmt::Debug for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Buffer({} bytes)", self.len())
    }
}

impl fmt::Debug for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Function({})", self.root.slot)
    }
}

// ---- conversion between the engine's values and the host's ----

fn busy() -> Error {
    Error::StateUnavailable("the state is in use (called from inside one of its own operations)")
}

impl Vm {
    fn keep_helper(&mut self, which: usize, v: V) {
        let before = self.helpers.capacity();
        if self.helpers.len() <= which {
            self.helpers.resize(which + 1, None);
        }
        self.helpers[which] = Some(v);
        self.heap.mem.reserved += (self.helpers.capacity() - before) * size_of::<Option<V>>();
        self.keep_values(|out| out.push(v));
    }
}

impl Inner {
    fn vm(&self) -> Result<std::cell::RefMut<'_, Vm>> {
        self.vm.try_borrow_mut().map_err(|_| busy())
    }
}

impl Vm {
    #[inline]
    fn root_bytes(&self) -> usize {
        if self.free_roots.is_empty() && self.roots.len() == self.roots.capacity() {
            return ROOT_BYTES + self.roots.len().max(4) * size_of::<Option<V>>();
        }
        ROOT_BYTES
    }

    /// A callback dropped during a sweep cannot borrow the VM. Its
    /// handles were roots of this cycle, so their objects need another.
    pub(crate) fn release_dropped(&mut self) -> bool {
        let Some(inner) = self.host.upgrade() else {
            return false;
        };
        if inner.released.borrow().is_empty() {
            return false;
        }
        for slot in inner.released.take() {
            release_root(self, slot);
        }
        true
    }
}

/// Charges a host function's `steps` (see `Lua::charge_steps`).
fn charge(vm: &mut Vm, steps: u64) -> Result<()> {
    if vm.host_depth == 0 {
        return Ok(());
    }
    let n = i64::try_from(steps).unwrap_or(i64::MAX);
    if vm.step_limit.is_none() {
        // No limit: the work may end a slice, never the call.
        if vm.slack > 0 {
            vm.steps = vm.steps.saturating_sub(n).max(-vm.slack);
        }
        return Ok(());
    }
    vm.steps = vm.steps.saturating_sub(n);
    vm.charge_steps(0).map_err(|_| Error::StepLimit)
}

/// Runs `f`; if the memory limit stops it, collects garbage and runs it
/// once more, as the engine does for its own instructions. The collection
/// costs steps as an explicit one does.
#[inline(always)]
fn with_room<T>(
    vm: &mut Vm,
    mut f: impl FnMut(&mut Vm) -> std::result::Result<T, MemoryError>,
) -> Result<T> {
    if let Ok(v) = f(vm) {
        return Ok(v);
    }
    collect_for_host(vm)?;
    f(vm).map_err(|_| memory_error())
}

#[cold]
fn collect_for_host(vm: &mut Vm) -> Result<()> {
    for _ in 0..2 {
        charge(
            vm,
            (vm.heap.mem.total() / crate::stdlib::BYTES_PER_STEP) as u64,
        )?;
        if !vm.collect_from(None) {
            break;
        }
    }
    Ok(())
}

#[inline]
fn release_root(vm: &mut Vm, slot: u32) {
    if slot as usize >= vm.roots.len() {
        return;
    }
    vm.heap.mem.release(ROOT_BYTES);
    if vm.roots.capacity() > 16 && vm.free_roots.len() + 1 == vm.roots.len() {
        vm.heap.mem.reserved -= vm.free_roots.capacity() * size_of::<u32>()
            + vm.roots.capacity() * size_of::<Option<V>>();
        vm.free_roots = Vec::new();
        vm.roots = Vec::new();
        return;
    }
    if slot as usize + 1 == vm.roots.len() {
        vm.roots.pop();
        return;
    }
    vm.roots[slot as usize] = None;
    let before = vm.free_roots.capacity();
    vm.free_roots.push(slot);
    vm.heap.mem.reserved += (vm.free_roots.capacity() - before) * size_of::<u32>();
}

impl Lua {
    /// Keep room for the handle while making its object. A collection
    /// between making the object and rooting it would lose the object.
    #[inline(always)]
    fn create_root(
        &self,
        mut make: impl FnMut(&mut Vm) -> std::result::Result<V, MemoryError>,
    ) -> Result<Rc<Root>> {
        let mut vm = self.inner.vm()?;
        vm.check_gc();
        let v = with_room(&mut vm, |vm| {
            let need = vm.root_bytes();
            vm.heap.mem.charge(need)?;
            let result = make(vm);
            vm.heap.mem.release(need);
            result
        })?;
        Ok(self.root(&mut vm, v))
    }

    #[inline]
    fn root(&self, vm: &mut Vm, v: V) -> Rc<Root> {
        let slot = match vm.free_roots.pop() {
            Some(slot) => {
                vm.roots[slot as usize] = Some(v);
                slot
            }
            None => {
                let before = vm.roots.capacity();
                vm.roots.push(Some(v));
                vm.heap.mem.reserved += (vm.roots.capacity() - before) * size_of::<Option<V>>();
                (vm.roots.len() - 1) as u32
            }
        };
        vm.heap.mem.used += ROOT_BYTES;
        Rc::new(Root {
            lua: Rc::downgrade(&self.inner),
            slot,
            obj: v,
        })
    }

    fn existing_root(&self, vm: &mut Vm, v: V, keep: V) -> Result<Rc<Root>> {
        if vm.root_bytes() > vm.heap.mem.limit.saturating_sub(vm.heap.mem.total()) {
            // The value may have just been compiled or read from a weak table.
            let roots = vm.keep_values(|out| out.extend([v, keep]));
            let result = collect_for_host(vm);
            vm.registry.truncate(roots);
            result?;
            if vm.root_bytes() > vm.heap.mem.limit.saturating_sub(vm.heap.mem.total()) {
                return Err(memory_error());
            }
        }
        Ok(self.root(vm, v))
    }

    /// The host's view of an engine value.
    #[inline(always)]
    fn host_value(&self, vm: &mut Vm, v: V, keep: V) -> Result<Value> {
        Ok(match v {
            V::Nil => Value::Nil,
            V::Bool(b) => Value::Boolean(b),
            V::Int(i) => Value::Integer(i),
            V::Float(f) => Value::Number(f),
            V::Str(s) => Value::String(String::of(s.idx, vm.heap.str(s))),
            V::Table(_) => Value::Table(Table {
                root: self.existing_root(vm, v, keep)?,
            }),
            V::Closure(_) | V::Native(_) => Value::Function(Function {
                root: self.existing_root(vm, v, keep)?,
            }),
            V::Thread(_) => Value::Thread(Thread {
                root: self.existing_root(vm, v, keep)?,
            }),
        })
    }

    #[inline]
    fn rooted(&self, vm: &Vm, root: &Root) -> Result<V> {
        if root.lua.as_ptr() != Rc::as_ptr(&self.inner) {
            return Err(Error::StateUnavailable("a value of another Lua state"));
        }
        // Only the last owner's drop can release this slot.
        debug_assert!(root.slot == u32::MAX || vm.roots[root.slot as usize].is_some());
        Ok(root.obj)
    }

    /// Reimport both values on retry. An inline string has no root
    /// between the failed store and the second attempt.
    #[inline(always)]
    fn store(
        &self,
        vm: &mut Vm,
        t: crate::value::TableRef,
        key: &Value,
        value: &Value,
    ) -> Result<()> {
        if matches!(key, Value::String(_)) || matches!(value, Value::String(_)) {
            vm.check_gc();
        }
        let k = self.engine_value(vm, key)?;
        let v = self.engine_value(vm, value)?;
        match vm.raw_set(t, k, v) {
            Ok(()) => Ok(()),
            Err(e) if matches!(*e.0, Raised::Memory) => {
                collect_for_host(vm)?;
                let k = self.engine_value(vm, key)?;
                let v = self.engine_value(vm, value)?;
                vm.raw_set(t, k, v).map_err(|e| to_error(vm, e))
            }
            Err(e) => Err(to_error(vm, e)),
        }
    }

    /// The engine's value for a host value.
    #[inline]
    pub(crate) fn engine_value(&self, vm: &mut Vm, v: &Value) -> Result<V> {
        Ok(match v {
            Value::Nil => V::Nil,
            Value::Boolean(b) => V::Bool(*b),
            Value::Integer(i) => V::Int(*i),
            Value::Number(f) => V::Float(*f),
            Value::String(s) => V::Str(
                match &s.bytes {
                    Bytes::Shared(s, slot) => vm.heap.host_string(*slot, s),
                    Bytes::Inline(..) => vm.heap.new_str(s.as_bytes()),
                }
                .map_err(|_| memory_error())?,
            ),
            Value::Table(t) => self.rooted(vm, &t.root)?,
            Value::Function(f) => self.rooted(vm, &f.root)?,
            Value::Thread(t) => self.rooted(vm, &t.root)?,
        })
    }
}

fn memory_error() -> Error {
    Error::MemoryError("not enough memory".into())
}

/// Turns an engine error into the host's.
fn to_error(vm: &mut Vm, e: RtError) -> Error {
    match *e.0 {
        Raised::Memory => memory_error(),
        Raised::Steps => Error::StepLimit,
        Raised::Formatted(b) => {
            Error::RuntimeError(std::string::String::from_utf8_lossy(&b).into_owned())
        }
        Raised::Msg(m) => Error::RuntimeError(crate::text::for_host(m)),
        Raised::Host(e) => *e,
        Raised::Handled { value, .. } => to_error(vm, RtError::value(value)),
        // Never leaves a coroutine being closed.
        Raised::Closing => Error::RuntimeError("moonlet: a close escaped its coroutine".into()),
        Raised::Value(v) => Error::RuntimeError(match v {
            V::Str(s) => std::string::String::from_utf8_lossy(vm.heap.bytes(s)).into_owned(),
            V::Int(_) | V::Float(_) => vm
                .tostring_basic(v)
                .map(|b| std::string::String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default(),
            other => format!("(error object is a {} value)", vm.type_name_of(other)),
        }),
    }
}

impl Lua {
    /// A state with all the safe standard libraries.
    pub fn new() -> Lua {
        match Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new()) {
            Ok(lua) => lua,
            // Only a memory limit could fail this, and a new state has none.
            Err(e) => panic!("moonlet: cannot create a state: {e}"),
        }
    }

    /// A state with the base library and the libraries in `libs`.
    pub fn new_with(libs: StdLib, _options: LuaOptions) -> Result<Lua> {
        let mut vm = Vm::new().map_err(|_| memory_error())?;
        crate::stdlib::open(&mut vm, libs).map_err(|e| to_error(&mut vm, e))?;
        vm.heap.mem.charge(ROOT_BYTES).map_err(|_| memory_error())?;
        Ok(Lua {
            inner: Rc::new_cyclic(|host| {
                vm.host = host.clone();
                Inner {
                    globals: Table {
                        root: Rc::new(Root {
                            lua: host.clone(),
                            slot: u32::MAX,
                            obj: V::Table(vm.globals),
                        }),
                    },
                    vm: RefCell::new(vm),
                    released: RefCell::new(Vec::new()),
                }
            }),
        })
    }

    /// The table of loaded modules, `_LOADED` in the registry: the table
    /// `package.loaded` is in C Lua, where `require` keeps the modules it
    /// loads. A function in one of its modules is named after it where its
    /// caller gives it no name: "bad argument #1 to 'json.decode' (...)".
    /// If the registry holds something else under `_LOADED`, a new table
    /// is put there, as the manual's `luaL_getsubtable` does.
    pub fn loaded(&self) -> Result<Table> {
        let mut vm = self.inner.vm()?;
        let registry = vm
            .registry_table
            .ok_or_else(|| Error::runtime("moonlet: the state has no registry"))?;
        let key = vm
            .new_string(b"_LOADED")
            .map_err(|e| to_error(&mut vm, e))?;
        let t = match vm.raw_get(registry, key) {
            V::Table(t) => t,
            _ => {
                let t = vm.heap.new_table(0, 0).map_err(|_| memory_error())?;
                vm.raw_set(registry, key, V::Table(t))
                    .map_err(|e| to_error(&mut vm, e))?;
                t
            }
        };
        Ok(Table {
            root: self.existing_root(&mut vm, V::Table(t), V::Nil)?,
        })
    }

    /// The table of global variables.
    pub fn globals(&self) -> Table {
        self.inner.globals.clone()
    }

    /// A string with these bytes.
    #[inline(always)]
    pub fn create_string(&self, bytes: impl AsRef<[u8]>) -> Result<String> {
        String::create(&mut *self.inner.vm()?, bytes.as_ref())
    }

    /// An empty table.
    #[inline]
    pub fn create_table(&self) -> Result<Table> {
        Ok(Table {
            root: self.create_root(|vm| vm.heap.new_table(0, 0).map(V::Table))?,
        })
    }

    /// A new table with room for `narr` items in its array part and
    /// `nrec` other entries.
    pub fn create_table_with_capacity(&self, narr: usize, nrec: usize) -> Result<Table> {
        Ok(Table {
            root: self.create_root(|vm| vm.heap.new_table(narr, nrec).map(V::Table))?,
        })
    }

    /// A new table with these entries, set without metamethods.
    pub fn create_table_from<K: IntoLua, W: IntoLua>(
        &self,
        entries: impl IntoIterator<Item = (K, W)>,
    ) -> Result<Table> {
        let t = self.create_table()?;
        for (k, v) in entries {
            t.raw_set(k, v)?;
        }
        Ok(t)
    }

    /// A new table with these values at 1, 2, 3...
    pub fn create_sequence_from<W: IntoLua>(
        &self,
        values: impl IntoIterator<Item = W>,
    ) -> Result<Table> {
        let t = self.create_table()?;
        for (i, v) in values.into_iter().enumerate() {
            t.raw_set(i as i64 + 1, v)?;
        }
        Ok(t)
    }

    /// A Lua function that runs `f`. Its arguments are converted to `A`
    /// and its results from `R`.
    pub fn create_function<A, R, F>(&self, f: F) -> Result<Function>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&Lua, A) -> Result<R> + 'static,
    {
        let callback = move |lua: &Lua, buf: &mut Exchange, n: usize| {
            let args = if n != 0 {
                A::take_args(
                    buf.inline[..n].iter().map(|v| match *v {
                        V::Int(i) => Value::Integer(i),
                        V::Float(f) => Value::Number(f),
                        V::Bool(b) => Value::Boolean(b),
                        _ => Value::Nil,
                    }),
                    lua,
                )
            } else {
                A::take_args(buf.values.drain(..), lua)
            }
            .map_err(callback_error)?;
            let mut count = 0;
            f(lua, args)
                .map_err(callback_error)?
                .push_results(
                    lua,
                    |v, out| {
                        if count < buf.inline.len() && out.is_empty() {
                            match v.scalar() {
                                Ok(v) => {
                                    buf.inline[count] = v;
                                    count += 1;
                                }
                                Err(v) => {
                                    std::hint::cold_path();
                                    out.push(v)
                                }
                            }
                        } else {
                            out.push(v)
                        }
                    },
                    &mut buf.values,
                )
                .map_err(callback_error)?;
            buf.count = count;
            Ok(())
        };
        let bytes = Native::callback_bytes(&callback);
        let mut callback = Some(callback);
        let mut wrapped = None;
        let root = self.create_root(|vm| {
            vm.heap.mem.charge(bytes)?;
            if let Some(f) = callback.take() {
                wrapped = Some(Rc::new(f) as Rc<HostFn>);
            }
            vm.heap
                .insert_native(
                    Native {
                        kind: NativeKind::Host(wrapped.clone().ok_or(MemoryError)?),
                        upvals: Box::new([]),
                        shown: 0,
                        name: std::borrow::Cow::Borrowed("?"),
                    },
                    bytes,
                )
                .map(V::Native)
        })?;
        Ok(Function { root })
    }

    /// A chunk of Lua source to load.
    pub fn load(&self, source: impl AsRef<[u8]>) -> Chunk<'_> {
        Chunk {
            lua: self,
            source: source.as_ref().to_vec(),
            name: None,
            env: None,
        }
    }

    /// Limits the memory the state may use, in bytes; 0 for no limit.
    /// Returns the limit before.
    pub fn set_memory_limit(&self, limit: usize) -> Result<usize> {
        let mut vm = self.inner.vm()?;
        let before = if vm.heap.mem.limit == usize::MAX {
            0
        } else {
            vm.heap.mem.limit
        };
        vm.heap.mem.limit = if limit == 0 { usize::MAX } else { limit };
        Ok(before)
    }

    /// Bytes the state holds now: its objects, the host's buffers
    /// ([`Buffer`]), and the room kept for objects it freed. This is what
    /// the memory limit bounds; scripts see the first two in
    /// `collectgarbage("count")`.
    pub fn used_memory(&self) -> usize {
        self.inner
            .vm()
            .map(|mut vm| {
                vm.release_dropped();
                vm.heap.mem.total()
            })
            .unwrap_or(0)
    }

    /// Limits the steps one call from the host may run; `None` for no
    /// limit. A step is one instruction of the Lua machine, or a unit of
    /// work in a library function. A call that runs out ends with
    /// [`Error::StepLimit`], which `pcall` in the script cannot catch.
    pub fn set_step_limit(&self, steps: Option<u64>) {
        if let Ok(mut vm) = self.inner.vm() {
            vm.step_limit = steps;
        }
    }

    /// Charges `steps` of a host function's work against the step limit of
    /// the call that runs it. The engine's library functions charge a step
    /// for each KB they build and one for each 64 bytes they parse or
    /// decode (a step is what one instruction of a script costs); a
    /// host library that charges at those rates is limited as they are.
    ///
    /// Past the limit it returns [`Error::StepLimit`]: returned from the
    /// host function, it stops the script, and `pcall` cannot catch it. The
    /// steps stay spent if the error is dropped, so the script stops when
    /// the host function returns. In a pausable call ([`Function::start`]),
    /// steps that use up the slice make the call pause when the host
    /// function returns. With no call running, or with no step limit
    /// outside a pausable call, it charges nothing.
    ///
    /// ```
    /// let lua = moonlet::Lua::new();
    /// lua.set_step_limit(Some(10_000));
    /// let parse = lua.create_function(|lua, text: moonlet::String| {
    ///     lua.charge_steps(text.as_bytes().len() as u64 / 64)?;
    ///     Ok(text.as_bytes().len())
    /// })?;
    /// lua.globals().set("parse", parse)?;
    /// assert_eq!(lua.load("return parse(('x'):rep(1000))").eval::<i64>()?, 1000);
    /// let e = lua.load("pcall(parse, ('x'):rep(1000000))").exec().unwrap_err();
    /// assert!(matches!(e, moonlet::Error::StepLimit));
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn charge_steps(&self, steps: u64) -> Result<()> {
        let mut vm = self.inner.vm()?;
        charge(&mut vm, steps)
    }

    /// An empty byte buffer whose bytes count against the state's memory
    /// limit (see [`Buffer`]).
    pub fn create_buffer(&self) -> Result<Buffer> {
        Ok(Buffer {
            lua: Rc::downgrade(&self.inner),
            bytes: crate::heap::Bytes::default(),
            uncharged: 0,
        })
    }

    /// The error a library function raises: the message after the
    /// position of the Lua code that called the running host function
    /// (`"handler.lua:10: message"`), as C Lua's `luaL_error` writes it.
    /// With no Lua code calling (the host called the function, or a
    /// library function such as `pcall` did), or outside a host function,
    /// the message alone. A script sees the text as it is.
    ///
    /// ```
    /// let lua = moonlet::Lua::new();
    /// let check = lua.create_function(|lua, n: i64| {
    ///     if n < 0 {
    ///         return Err(lua.error_with_position("negative"));
    ///     }
    ///     Ok(n)
    /// })?;
    /// lua.globals().set("check", check)?;
    /// let (ok, e): (bool, String) = lua
    ///     .load("return pcall(function()\n  check(-1)\nend)")
    ///     .set_name("=handler")
    ///     .eval()?;
    /// assert_eq!((ok, e.as_str()), (false, "handler:2: negative"));
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn error_with_position(&self, message: impl fmt::Display) -> Error {
        let at = self
            .inner
            .vm()
            .ok()
            .and_then(|vm| vm.host_caller_position());
        Error::RuntimeError(match at {
            Some(at) => format!("{at} {message}"),
            None => message.to_string(),
        })
    }

    /// A function that yields to the host from a pausable call (`Call`):
    /// the script calls it to wait, `Call::resume` returns `Yielded` with
    /// its arguments, and the next `resume`'s values are what it returns.
    /// Outside a pausable call (or coroutine) it is an error, as
    /// `coroutine.yield` is.
    pub fn yield_function(&self) -> Result<Function> {
        Ok(Function {
            root: self.create_root(|vm| {
                vm.builtin_named(std::borrow::Cow::Borrowed("yield"), crate::coro::yield_)
            })?,
        })
    }

    /// Where `warn` messages and errors in finalizers go: `f` gets each
    /// message while warnings are on. Scripts turn them on and off with
    /// `warn("@on")` and `warn("@off")`; they start off, as in `lua`.
    pub fn set_warning_function(&self, f: impl Fn(&str) + 'static) {
        if let Ok(mut vm) = self.inner.vm() {
            vm.warn_fn = Some(Rc::new(f));
        }
    }

    /// Turns warnings on or off, as `warn("@on")` and `warn("@off")` do.
    pub fn set_warnings(&self, on: bool) {
        if let Ok(mut vm) = self.inner.vm() {
            vm.warn_on = on;
        }
    }

    /// A full garbage collection.
    pub fn gc_collect(&self) -> Result<()> {
        let mut vm = self.inner.vm()?;
        vm.collect();
        Ok(())
    }

    /// Closes the state, as C Lua's `lua_close` does: runs the finalizer
    /// (`__gc`) of every table that has one, reachable or not, each once,
    /// the last registered first. Dropping a state runs none; a host whose
    /// scripts count on them calls this first.
    ///
    /// It is one call from the host: the step and memory limits apply to
    /// all the finalizers together. An error in a finalizer is a warning
    /// (see `set_warning_function`), as in C Lua, and the next one runs.
    /// Running out of steps ends the close there with `Error::StepLimit`;
    /// calling `close` again runs the finalizers left.
    ///
    /// After it, calls into the state fail with `Error::StateUnavailable`
    /// and no finalizer is registered any more; the state's values can
    /// still be read. It cannot be called from inside a call into the
    /// state (from a host function).
    ///
    /// ```
    /// use moonlet::Lua;
    /// let lua = Lua::new();
    /// lua.globals().set("log", lua.create_table()?)?;
    /// lua.load("keep = setmetatable({}, {__gc = function() table.insert(log, 'closed') end})")
    ///     .exec()?;
    /// lua.close()?;
    /// let log: moonlet::Table = lua.globals().get("log")?;
    /// assert_eq!(log.get::<String>(1)?, "closed");
    /// assert!(lua.load("return 1").exec().is_err());
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn close(&self) -> Result<()> {
        if self.inner.vm()?.host_depth > 0 {
            return Err(busy());
        }
        self.call_with(|vm| vm.start_close()).map(|_| ())
    }

    /// Calls `f` with `args` and returns its results.
    pub(crate) fn call_raw(&self, f: &Root, args: MultiValue) -> Result<MultiValue> {
        self.call_with(|vm| {
            // close stops registration immediately. Its callbacks may
            // still enter Lua until the outermost call returns.
            if vm.closed && vm.host_depth == 1 {
                return Err(RtError::host(Error::StateUnavailable(
                    "the state is closed",
                )));
            }
            let fv = self.rooted(vm, f).map_err(RtError::host)?;
            vm.check_gc();
            let at = vm.or_collect(None, |vm| {
                let at = vm.prepare_call(args.len())?;
                for (i, arg) in args.iter().enumerate() {
                    vm.stack[at + 2 + i] = self.engine_value(vm, arg).map_err(|e| match e {
                        Error::MemoryError(_) => RtError::memory(),
                        other => RtError::host(other),
                    })?;
                }
                Ok(at)
            })?;
            vm.start_call(at, fv, args.len())
        })
    }

    /// Runs a call from the host that `start` sets up (a boundary frame,
    /// and what runs on it), within the limits, to its end; its results.
    fn call_with(
        &self,
        start: impl FnOnce(&mut Vm) -> std::result::Result<usize, RtError>,
    ) -> Result<MultiValue> {
        let mut vm = self.inner.vm()?;
        let outermost = vm.host_depth == 0;
        if !outermost && vm.host_depth >= MAX_HOST_DEPTH {
            return Err(Error::RuntimeError("C stack overflow".into()));
        }
        if outermost {
            let limit = vm
                .step_limit
                .map_or(i64::MAX, |s| s.min(i64::MAX as u64) as i64);
            // A slice counts down in `steps`; the rest of the limit waits
            // as slack.
            match vm.slice.take().map(|s| s.min(i64::MAX as u64) as i64) {
                Some(s) if s < limit => {
                    vm.steps = s;
                    vm.slack = limit - s;
                }
                _ => {
                    vm.steps = limit;
                    vm.slack = 0;
                }
            }
            vm.guard = Some(StackGuard::new());
            // Long strings the host read through between calls are not the
            // script's to pay for.
            vm.heap.strings.work.set(0);
            vm.release_dropped();
        } else if vm.guard.is_some_and(|g| g.exhausted()) {
            return Err(Error::RuntimeError("C stack overflow".into()));
        }
        vm.host_depth += 1;
        let result = self.drive(vm, start);
        if let Ok(mut vm) = self.inner.vm() {
            vm.host_depth -= 1;
            if outermost {
                vm.guard = None;
                vm.slack = 0;
            }
        }
        result
    }

    fn drive<'a>(
        &'a self,
        mut vm: std::cell::RefMut<'a, Vm>,
        start: impl FnOnce(&mut Vm) -> std::result::Result<usize, RtError>,
    ) -> Result<MultiValue> {
        let func = match start(&mut vm) {
            Ok(func) => func,
            Err(e) => return Err(to_error(&mut vm, e)),
        };
        // One buffer per interpreter entry. Reentrant calls have their own.
        // Snapshot all arguments before releasing the VM: even the first
        // conversion can call back into Lua and run the collector.
        let mut buf = Exchange {
            count: 0,
            inline: [V::Nil; 12],
            values: Vec::new(),
        };
        // Only the innermost host floor is consulted. Each reentrant
        // driver saves the enclosing floor on the Rust stack.
        let outer = vm.host_floor;
        loop {
            if let Some((pending, host_fn)) = vm.take_pending() {
                let native = pending.native;
                let first = pending.func + 1;
                let end = first + pending.nargs;
                let args = if pending.nargs == 1
                    && let v @ (V::Nil | V::Bool(_) | V::Int(_) | V::Float(_)) = vm.stack[first]
                {
                    buf.inline[0] = v;
                    Ok(1)
                } else {
                    match &vm.stack[first..end] {
                        args if args.len() <= buf.inline.len()
                            && args.iter().zip(&mut buf.inline).all(|(v, dst)| {
                                *dst = *v;
                                matches!(v, V::Nil | V::Bool(_) | V::Int(_) | V::Float(_))
                            }) =>
                        {
                            Ok(args.len())
                        }
                        _ => self
                            .read_values(&mut vm, first, end, &mut buf.values)
                            .map(|()| 0),
                    }
                };
                drop(vm);
                let outcome = args
                    .map_err(callback_error)
                    .and_then(|n| host_fn(self, &mut buf, n));
                vm = self.inner.vm()?;
                let outcome = match outcome.map(|()| buf.count) {
                    Ok(n)
                        if buf.values.is_empty()
                            && first + n + crate::vm::MIN_NATIVE_STACK <= vm.stack.len() =>
                    {
                        if vm.host_scalars(&pending, &buf.inline[..n]) {
                            vm.host_floor = outer;
                            continue;
                        }
                        vm.stack[first..first + n].copy_from_slice(&buf.inline[..n]);
                        vm.host_results(pending, n)
                    }
                    Ok(n) => {
                        let count = n + buf.values.len();
                        // No collection during engine_value. Keep the handles
                        // until host_results has made all slots visible.
                        vm.ensure_stack(first + count + crate::vm::MIN_NATIVE_STACK)
                            .and_then(|()| {
                                for (i, v) in buf.values.iter().enumerate() {
                                    vm.stack[first + n + i] =
                                        self.engine_value(&mut vm, v).map_err(RtError::host)?;
                                }
                                vm.stack[first..first + n].copy_from_slice(&buf.inline[..n]);
                                vm.host_results(pending, count)
                            })
                    }
                    Err(e) => Err(e),
                };
                vm.host_floor = outer;
                let outcome = outcome.or_else(|e| vm.host_failed(native, e));
                buf.values.clear();
                if let Err(e) = outcome {
                    vm.end_call();
                    return Err(to_error(&mut vm, e));
                }
                continue;
            }
            match vm.run() {
                Ok(Exit::HostCall) => continue,
                Ok(Exit::Done) => break,
                Err(e) => {
                    vm.end_call();
                    return Err(to_error(&mut vm, e));
                }
            }
        }
        let top = vm.top.max(func);
        let mut values = Vec::new();
        let out = self.read_values(&mut vm, func, top, &mut values);
        vm.end_call();
        out.map(|()| MultiValue(values))
    }

    /// Keep every slot live until the last handle has been made.
    fn read_values(
        &self,
        vm: &mut Vm,
        first: usize,
        end: usize,
        values: &mut Vec<Value>,
    ) -> Result<()> {
        values.reserve_exact(end - first);
        for i in first..end {
            values.push(self.host_value(vm, vm.stack[i], V::Nil)?);
        }
        Ok(())
    }
}

impl Default for Lua {
    fn default() -> Self {
        Lua::new()
    }
}

impl fmt::Debug for Lua {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lua")
    }
}

/// The name C Lua gives a chunk in messages (`luaO_chunkid`).
pub(crate) fn chunk_id(name: &str) -> std::string::String {
    const IDSIZE: usize = 60;
    if let Some(rest) = name.strip_prefix('=') {
        return truncate_bytes(rest, IDSIZE - 1).to_string();
    }
    if let Some(rest) = name.strip_prefix('@') {
        if rest.len() < IDSIZE {
            return rest.to_string();
        }
        let keep = IDSIZE - 1 - 3;
        let start = floor_char_boundary(rest, rest.len() - keep);
        return format!("...{}", &rest[start..]);
    }
    // [string "first line..."]
    let avail = IDSIZE - "[string \"".len() - "...".len() - "\"]".len() - 1;
    let first = name.split('\n').next().unwrap_or("");
    if first.len() < avail && first.len() == name.len() {
        format!("[string \"{first}\"]")
    } else {
        let cut = truncate_bytes(first, avail);
        format!("[string \"{cut}...\"]")
    }
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Lua source to load and run.
pub struct Chunk<'a> {
    lua: &'a Lua,
    source: Vec<u8>,
    name: Option<std::string::String>,
    env: Option<Table>,
}

impl Chunk<'_> {
    /// The name errors give the chunk: `[string "name"]` as C Lua shows
    /// it, or exactly `rest` for `=rest`, or a file name for `@file`.
    ///
    /// Every script in the state can read chunk names, with the base
    /// library alone: error messages carry them, and `error` with a level
    /// gives the position of any caller up the stack (as in C Lua). A host
    /// that keeps its file paths private names chunks without them
    /// (`=billing`, not `@/srv/app/handlers/billing.lua`).
    pub fn set_name(mut self, name: impl Into<std::string::String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// The table the chunk's global names go to (its `_ENV`), instead of
    /// the state's globals: a script kept apart from the others.
    ///
    /// ```
    /// let lua = moonlet::Lua::new();
    /// let env = lua.create_table()?;
    /// env.set("x", 1)?;
    /// lua.load("y = x + 1").set_environment(env.clone()).exec()?;
    /// assert_eq!(env.get::<i64>("y")?, 2);
    /// assert!(lua.globals().get::<moonlet::Value>("y")?.is_nil());
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn set_environment(mut self, env: Table) -> Self {
        self.env = Some(env);
        self
    }

    /// Compiles the chunk into a function.
    pub fn into_function(self) -> Result<Function> {
        fn lossy(vm: &mut Vm, bytes: &[u8]) -> Result<crate::heap::Bytes> {
            vm.or_collect(None, |vm| {
                Ok(crate::heap::Bytes::utf8(
                    &vm.heap.mem,
                    format_args!("{}", crate::text::Lossy(bytes)),
                )?)
            })
            .map_err(|_| memory_error())
        }
        let mut vm = self.lua.inner.vm()?;
        vm.check_gc();
        let encoded;
        let name = match self.name.as_deref() {
            Some(name) => name,
            None => match std::str::from_utf8(&self.source) {
                Ok(name) => name,
                Err(_) => {
                    encoded = lossy(&mut vm, &self.source)?;
                    std::str::from_utf8(&encoded).map_err(|_| memory_error())?
                }
            },
        };
        let env = match &self.env {
            Some(t) => Some(self.lua.rooted(&vm, &t.root)?),
            None => None,
        };
        let f = match crate::stdlib::load_chunk_with_room(&mut vm, &self.source, name, env, None) {
            Ok(f) => f,
            Err(crate::stdlib::LoadError::Memory) => return Err(memory_error()),
            Err(crate::stdlib::LoadError::Syntax(bytes, incomplete_input)) => {
                let message = match std::string::String::from_utf8(bytes.data) {
                    Ok(text) => text,
                    Err(raw) => lossy(&mut vm, raw.as_bytes())?.into_text().0,
                };
                return Err(Error::SyntaxError {
                    message,
                    incomplete_input,
                });
            }
        };
        Ok(Function {
            root: self.lua.existing_root(&mut vm, f, V::Nil)?,
        })
    }

    /// Runs the chunk.
    pub fn exec(self) -> Result<()> {
        let lua = self.lua;
        self.into_function()?.call_with(lua, ())
    }

    /// Runs the chunk and converts what it returns.
    pub fn eval<R: FromLuaMulti>(self) -> Result<R> {
        let lua = self.lua;
        self.into_function()?.call_with(lua, ())
    }

    /// Runs the chunk with arguments (its `...`).
    pub fn call<R: FromLuaMulti>(self, args: impl IntoLuaMulti) -> Result<R> {
        let lua = self.lua;
        self.into_function()?.call_with(lua, args)
    }
}

impl Function {
    fn lua(&self) -> Result<Lua> {
        self.root
            .lua
            .upgrade()
            .map(|inner| Lua { inner })
            .ok_or(Error::StateUnavailable("the Lua state is gone"))
    }

    /// Calls the function and converts its results.
    pub fn call<R: FromLuaMulti>(&self, args: impl IntoLuaMulti) -> Result<R> {
        let lua = self.lua()?;
        self.call_with(&lua, args)
    }

    fn call_with<R: FromLuaMulti>(&self, lua: &Lua, args: impl IntoLuaMulti) -> Result<R> {
        let args = args.into_lua_multi(lua)?;
        let results = lua.call_raw(&self.root, args)?;
        R::from_lua_multi(results, lua)
    }
}

impl Function {
    /// Starts a call that can pause and resume (see `Call`); nothing runs
    /// until the first `resume`.
    pub fn start(&self, args: impl IntoLuaMulti) -> Result<Call> {
        let lua = self.lua()?;
        let args = args.into_lua_multi(&lua)?;
        let thread = lua.create_thread(self.clone())?;
        let wrapper = Function {
            root: lua.create_root(|vm| {
                vm.heap
                    .new_native(Native {
                        kind: NativeKind::Builtin(crate::coro::wrapped),
                        upvals: Box::new([thread.root.obj]),
                        shown: 0,
                        name: std::borrow::Cow::Borrowed("call"),
                    })
                    .map(V::Native)
            })?,
        };
        Ok(Call {
            lua,
            wrapper,
            thread,
            args: Some(args),
            done: false,
        })
    }
}

/// What a pausable call did in one `resume`.
#[derive(Debug)]
pub enum Poll {
    /// The function returned these values; the call is done.
    Done(MultiValue),
    /// It yielded these values (`coroutine.yield`, or the function from
    /// `Lua::yield_function`) to wait for the host: the next `resume`'s
    /// values are what the yield returns.
    Yielded(MultiValue),
    /// It used the steps it was given; `resume` goes on from there.
    Paused,
}

/// A call that can pause and resume: the function runs
/// in a coroutine of its own, as many steps at a time as the host gives
/// it, and may yield to the host to wait for something, an event say,
/// with no thread. Each `resume` is one call from the host: the state's
/// step and memory limits apply to it as to any call.
///
/// ```
/// use moonlet::{Lua, Poll};
/// let lua = Lua::new();
/// lua.globals().set("wait", lua.yield_function()?)?;
/// let f: moonlet::Function = lua
///     .load("return function(n) local got = wait('ready') return got * n end")
///     .eval()?;
/// let mut call = f.start(6)?;
/// assert!(matches!(call.resume((), None)?, Poll::Yielded(_)));
/// match call.resume(7, None)? {
///     Poll::Done(results) => assert!(matches!(results[0], moonlet::Value::Integer(42))),
///     other => panic!("{other:?}"),
/// }
/// # Ok::<(), moonlet::Error>(())
/// ```
pub struct Call {
    lua: Lua,
    wrapper: Function,
    thread: Thread,
    args: Option<MultiValue>,
    done: bool,
}

impl Call {
    /// Runs the call on: at most `steps` steps if given, then it pauses
    /// (between two instructions of its own code; a host function's
    /// callback or another coroutine it resumed runs on to its end first).
    /// `values` are what a pending yield returns; the first `resume` passes
    /// the arguments given to `start` instead. An error ends the call, its
    /// to-be-closed variables closed.
    pub fn resume(&mut self, values: impl IntoLuaMulti, steps: Option<u64>) -> Result<Poll> {
        if self.done {
            return Err(Error::RuntimeError("cannot resume a finished call".into()));
        }
        let args = match self.args.take() {
            Some(a) => a,
            None => values.into_lua_multi(&self.lua)?,
        };
        let id = {
            let mut vm = self.lua.inner.vm()?;
            let V::Thread(co) = self.lua.rooted(&vm, &self.thread.root)? else {
                return Err(Error::StateUnavailable("the call's coroutine is gone"));
            };
            let id = vm.heap.thread(co).id;
            vm.resuming_call = Some(id);
            vm.paused = false;
            // A slice only for a call from the outside: a host function
            // cannot wait for one to pause.
            let (pause_thread, slice) = match steps {
                Some(s) if vm.host_depth == 0 => (Some(id), Some(s)),
                _ => (None, None),
            };
            vm.pause_thread = pause_thread;
            vm.slice = slice;
            id
        };
        let result = self.lua.call_raw(&self.wrapper.root, args);
        let (paused, dead) = {
            let mut vm = self.lua.inner.vm()?;
            vm.resuming_call = None;
            vm.pause_thread = None;
            vm.slice = None;
            let paused = std::mem::take(&mut vm.paused);
            let dead = vm
                .info
                .get(id as usize)
                .is_none_or(|i| i.status == crate::coro::Status::Dead);
            (paused, dead)
        };
        match result {
            Ok(_) if paused => Ok(Poll::Paused),
            Ok(values) if dead => {
                self.done = true;
                Ok(Poll::Done(values))
            }
            Ok(values) => Ok(Poll::Yielded(values)),
            Err(e) => {
                self.done = true;
                Err(e)
            }
        }
    }

    /// Whether the call has returned or failed.
    pub fn is_done(&self) -> bool {
        self.done
    }
}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Call({})", if self.done { "done" } else { "running" })
    }
}

impl Table {
    fn lua(&self) -> Result<Lua> {
        self.root
            .lua
            .upgrade()
            .map(|inner| Lua { inner })
            .ok_or(Error::StateUnavailable("the Lua state is gone"))
    }

    /// `t[key]`, with metamethods.
    pub fn get<R: FromLua>(&self, key: impl IntoLua) -> Result<R> {
        let lua = self.lua()?;
        let key = key.into_lua(&lua)?;
        let v = {
            let mut vm = lua.inner.vm()?;
            let t = lua.rooted(&vm, &self.root)?;
            if matches!(key, Value::String(_)) {
                vm.check_gc();
            }
            let k = lua.engine_value(&mut vm, &key)?;
            match (t, vm.metatable(t)) {
                (V::Table(tr), None) => {
                    let v = vm.raw_get(tr, k);
                    Some(lua.host_value(&mut vm, v, V::Nil)?)
                }
                _ => None,
            }
        };
        let v = match v {
            Some(v) => v,
            // With a metatable: run the index through Lua itself.
            None => {
                let getter = lua.index_function()?;
                getter.call::<Value>((Value::Table(self.clone()), key))?
            }
        };
        R::from_lua(v, &lua)
    }

    /// `t[key] = value`, with metamethods.
    pub fn set(&self, key: impl IntoLua, value: impl IntoLua) -> Result<()> {
        let lua = self.lua()?;
        let key = key.into_lua(&lua)?;
        let value = value.into_lua(&lua)?;
        let done = {
            let mut vm = lua.inner.vm()?;
            let t = lua.rooted(&vm, &self.root)?;
            match (t, vm.metatable(t)) {
                (V::Table(tr), None) => {
                    lua.store(&mut vm, tr, &key, &value)?;
                    true
                }
                _ => false,
            }
        };
        if !done {
            let setter = lua.newindex_function()?;
            setter.call::<()>((Value::Table(self.clone()), key, value))?;
        }
        Ok(())
    }

    /// `t[key]` without metamethods.
    pub fn raw_get<R: FromLua>(&self, key: impl IntoLua) -> Result<R> {
        let lua = self.lua()?;
        let key = key.into_lua(&lua)?;
        let v = {
            let mut vm = lua.inner.vm()?;
            let t = lua.rooted(&vm, &self.root)?;
            if matches!(key, Value::String(_)) {
                vm.check_gc();
            }
            let k = lua.engine_value(&mut vm, &key)?;
            let V::Table(tr) = t else {
                return Err(Error::runtime("not a table"));
            };
            let v = vm.raw_get(tr, k);
            lua.host_value(&mut vm, v, V::Nil)?
        };
        R::from_lua(v, &lua)
    }

    /// `t[key] = value` without metamethods.
    pub fn raw_set(&self, key: impl IntoLua, value: impl IntoLua) -> Result<()> {
        let lua = self.lua()?;
        let key = key.into_lua(&lua)?;
        let value = value.into_lua(&lua)?;
        let mut vm = lua.inner.vm()?;
        let t = lua.rooted(&vm, &self.root)?;
        let V::Table(tr) = t else {
            return Err(Error::runtime("not a table"));
        };
        lua.store(&mut vm, tr, &key, &value)
    }

    /// The table's metatable, read raw as C Lua's `lua_getmetatable`
    /// reads it: a `__metatable` field does not hide it.
    pub fn metatable(&self) -> Result<Option<Table>> {
        let lua = self.lua()?;
        let mut vm = lua.inner.vm()?;
        let V::Table(t) = lua.rooted(&vm, &self.root)? else {
            return Err(Error::runtime("not a table"));
        };
        let Some(m) = vm.heap.table(t).meta else {
            return Ok(None);
        };
        Ok(Some(Table {
            root: lua.existing_root(&mut vm, V::Table(m), V::Nil)?,
        }))
    }

    /// Sets the table's metatable, or with `None` takes it away, raw as C
    /// Lua's `lua_setmetatable` does: a `__metatable` field does not stop
    /// it. A metatable with a `__gc` field marks the table for
    /// finalization, as `setmetatable` does.
    ///
    /// ```
    /// let lua = moonlet::Lua::new();
    /// let point = lua.create_table()?;
    /// let class = lua.load("return {__index = {kind = 'point'}}").eval::<moonlet::Table>()?;
    /// point.set_metatable(Some(class.clone()))?;
    /// assert_eq!(point.get::<String>("kind")?, "point");
    /// assert!(point.metatable()? == Some(class));
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn set_metatable(&self, metatable: Option<Table>) -> Result<()> {
        let lua = self.lua()?;
        let mut vm = lua.inner.vm()?;
        let V::Table(t) = lua.rooted(&vm, &self.root)? else {
            return Err(Error::runtime("not a table"));
        };
        let mt = match &metatable {
            None => None,
            Some(m) => match lua.rooted(&vm, &m.root)? {
                V::Table(m) => Some(m),
                _ => return Err(Error::runtime("not a table")),
            },
        };
        vm.set_metatable(V::Table(t), mt)
            .map_err(|e| to_error(&mut vm, e))
    }

    /// `#t`, with `__len`.
    pub fn len(&self) -> Result<i64> {
        let lua = self.lua()?;
        let plain = {
            let vm = lua.inner.vm()?;
            match lua.rooted(&vm, &self.root)? {
                V::Table(tr) if vm.metatable(V::Table(tr)).is_none() => Some(vm.raw_len(tr)),
                _ => None,
            }
        };
        match plain {
            Some(n) => Ok(n),
            None => lua.len_function()?.call::<i64>(Value::Table(self.clone())),
        }
    }

    /// Whether the table has no entries at all, without metamethods.
    pub fn is_empty(&self) -> bool {
        self.pairs::<Value, Value>().next().is_none()
    }

    /// Whether `t[key]` is not nil, with metamethods.
    pub fn contains_key(&self, key: impl IntoLua) -> Result<bool> {
        Ok(!self.get::<Value>(key)?.is_nil())
    }

    /// `t[#t + 1] = value`, with metamethods.
    pub fn push(&self, value: impl IntoLua) -> Result<()> {
        let n = self.len()?;
        self.set(n.wrapping_add(1), value)
    }

    /// The entries, as `next` gives them: without metamethods, in no set
    /// order. Changing the table while iterating does what it does to
    /// `next`: entries may be cleared, not added.
    ///
    /// ```
    /// let lua = moonlet::Lua::new();
    /// let t: moonlet::Table = lua.load("return {10, 20, x = 'y'}").eval()?;
    /// let mut n = 0;
    /// for pair in t.pairs::<moonlet::Value, moonlet::Value>() {
    ///     let (_k, _v) = pair?;
    ///     n += 1;
    /// }
    /// assert_eq!(n, 3);
    /// # Ok::<(), moonlet::Error>(())
    /// ```
    pub fn pairs<K: FromLua, W: FromLua>(&self) -> TablePairs<K, W> {
        TablePairs {
            table: self.clone(),
            key: None,
            done: false,
            types: std::marker::PhantomData,
        }
    }

    /// The values at 1, 2, 3... up to the first nil, without metamethods.
    pub fn sequence_values<W: FromLua>(&self) -> TableSequence<W> {
        TableSequence {
            table: self.clone(),
            index: 1,
            done: false,
            types: std::marker::PhantomData,
        }
    }

    /// `#t` without metamethods.
    pub fn raw_len(&self) -> usize {
        let Ok(lua) = self.lua() else { return 0 };
        let Ok(vm) = lua.inner.vm() else { return 0 };
        match lua.rooted(&vm, &self.root) {
            Ok(V::Table(tr)) => vm.raw_len(tr).max(0) as usize,
            _ => 0,
        }
    }
}

/// The entries of a table (`Table::pairs`).
pub struct TablePairs<K, W> {
    table: Table,
    key: Option<Value>,
    done: bool,
    types: std::marker::PhantomData<(K, W)>,
}

impl<K: FromLua, W: FromLua> Iterator for TablePairs<K, W> {
    type Item = Result<(K, W)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let lua = match self.table.lua() {
            Ok(lua) => lua,
            Err(e) => {
                self.done = true;
                return Some(Err(e));
            }
        };
        let step = (|| -> Result<Option<(Value, Value)>> {
            let mut vm = lua.inner.vm()?;
            let V::Table(tr) = self.table.root.obj else {
                return Err(Error::runtime("not a table"));
            };
            let k = match &self.key {
                Some(k) => lua.engine_value(&mut vm, k)?,
                None => V::Nil,
            };
            let found = {
                let heap = &vm.heap;
                heap.table(tr).next(k, &heap.strings, heap.seed)
            };
            match found {
                None => Err(Error::runtime("invalid key to 'next'")),
                Some(None) => Ok(None),
                Some(Some((k, v))) => {
                    // A weak value must survive a collection for the key.
                    let key = lua.host_value(&mut vm, k, v)?;
                    Ok(Some((key, lua.host_value(&mut vm, v, V::Nil)?)))
                }
            }
        })();
        match step {
            Ok(Some((k, v))) => {
                self.key = Some(k.clone());
                Some(K::from_lua(k, &lua).and_then(|k| Ok((k, W::from_lua(v, &lua)?))))
            }
            Ok(None) => {
                self.done = true;
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

/// The sequence part of a table (`Table::sequence_values`).
pub struct TableSequence<W> {
    table: Table,
    index: i64,
    done: bool,
    types: std::marker::PhantomData<W>,
}

impl<W: FromLua> Iterator for TableSequence<W> {
    type Item = Result<W>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.table.raw_get::<Value>(self.index) {
            Ok(Value::Nil) => {
                self.done = true;
                None
            }
            Ok(v) => {
                self.index += 1;
                let lua = match self.table.lua() {
                    Ok(lua) => lua,
                    Err(e) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                };
                Some(W::from_lua(v, &lua))
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

impl Lua {
    /// A Lua function `function(t) return #t end`, for `Table::len` with
    /// `__len`.
    fn len_function(&self) -> Result<Function> {
        self.helper("return function(t) return #t end", 3)
    }

    /// A Lua function `function(t, k) return t[k] end`, kept for the
    /// table API's metamethod path.
    fn index_function(&self) -> Result<Function> {
        self.helper("return function(t, k) return t[k] end", 0)
    }

    fn newindex_function(&self) -> Result<Function> {
        self.helper("return function(t, k, v) t[k] = v end", 1)
    }

    /// `coroutine.resume` itself, for `Thread::resume`, whether or not the
    /// coroutine library is loaded.
    fn resumer(&self) -> Result<Function> {
        const WHICH: usize = 2;
        let mut vm = self.inner.vm()?;
        let v = match vm.helpers.get(WHICH).copied().flatten() {
            Some(v) => v,
            None => {
                let n = vm
                    .heap
                    .new_native(Native {
                        kind: NativeKind::Builtin(crate::coro::resume),
                        upvals: Box::new([]),
                        shown: 0,
                        name: std::borrow::Cow::Borrowed("coroutine.resume"),
                    })
                    .map_err(|_| memory_error())?;
                let v = V::Native(n);
                vm.keep_helper(WHICH, v);
                v
            }
        };
        Ok(Function {
            root: self.existing_root(&mut vm, v, V::Nil)?,
        })
    }

    /// A coroutine that will run `f`, as `coroutine.create` makes one; the
    /// host runs it with `Thread::resume`.
    pub fn create_thread(&self, f: Function) -> Result<Thread> {
        let fv = self.rooted(&*self.inner.vm()?, &f.root)?;
        Ok(Thread {
            root: self.create_root(|vm| vm.new_coroutine(fv).map(V::Thread))?,
        })
    }

    fn helper(&self, source: &str, which: usize) -> Result<Function> {
        let cached = {
            let vm = self.inner.vm()?;
            vm.helpers.get(which).copied().flatten()
        };
        if let Some(v) = cached {
            let mut vm = self.inner.vm()?;
            return Ok(Function {
                root: self.existing_root(&mut vm, v, V::Nil)?,
            });
        }
        let f: Function = self.load(source).set_name("=helper").eval()?;
        let mut vm = self.inner.vm()?;
        let v = self.rooted(&vm, &f.root)?;
        vm.keep_helper(which, v);
        Ok(f)
    }
}

// ---- conversions ----

/// A Rust value that can become a Lua value.
pub trait IntoLua {
    /// The Lua value, made in `lua`'s state.
    fn into_lua(self, lua: &Lua) -> Result<Value>;
}

/// A Rust value that can be made from a Lua value.
pub trait FromLua: Sized {
    /// The Rust value, or a conversion error.
    fn from_lua(value: Value, lua: &Lua) -> Result<Self>;

    #[doc(hidden)]
    #[inline(always)]
    fn from_argument(value: Option<Value>, lua: &Lua, index: usize) -> Result<Self> {
        let absent = value.is_none();
        Self::from_lua(value.unwrap_or_default(), lua).map_err(|e| bad_argument(index, e, absent))
    }
}

/// Rust values that can become several Lua values.
pub trait IntoLuaMulti {
    /// The Lua values, made in `lua`'s state.
    fn into_lua_multi(self, lua: &Lua) -> Result<MultiValue>;

    #[doc(hidden)]
    fn push_results(
        self,
        lua: &Lua,
        _: impl FnMut(Value, &mut Vec<Value>),
        out: &mut Vec<Value>,
    ) -> Result<()>
    where
        Self: Sized,
    {
        *out = self.into_lua_multi(lua)?.0;
        Ok(())
    }
}

/// Rust values that can be made from several Lua values.
pub trait FromLuaMulti: Sized {
    /// The Rust values; missing ones are `nil`, extra ones are dropped.
    fn from_lua_multi(values: MultiValue, lua: &Lua) -> Result<Self>;

    #[doc(hidden)]
    #[inline(never)]
    fn take_args(values: impl ExactSizeIterator<Item = Value>, lua: &Lua) -> Result<Self> {
        Self::from_lua_args(MultiValue(values.collect()), lua)
    }

    /// The same, for a host function's arguments: a value that does not
    /// convert is an [`Error::BadArgument`] at its position, which a
    /// script sees as C Lua words it ("bad argument #1 to 'f' (string
    /// expected, got table)"). Results converted with
    /// [`from_lua_multi`](Self::from_lua_multi) are not arguments, and
    /// their errors are the conversion's own.
    fn from_lua_args(values: MultiValue, lua: &Lua) -> Result<Self> {
        Self::from_lua_multi(values, lua)
    }
}

/// C Lua's words for a number that is not an integer's value.
pub(crate) const NO_INTEGER: &str = "number has no integer representation";

fn conversion_error(from: &Value, to: &str, message: Option<&str>) -> Error {
    Error::FromLuaConversionError {
        from: from.type_name(),
        to: to.to_string(),
        message: message.map(str::to_string),
    }
}

impl IntoLua for Value {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(self)
    }
}

impl FromLua for Value {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        Ok(value)
    }
}

impl IntoLua for bool {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Boolean(self))
    }
}

impl FromLua for bool {
    #[inline]
    /// Lua's truth: everything but `nil` and `false` is true.
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        Ok(!matches!(value.scalar(), Ok(V::Nil | V::Bool(false))))
    }
}

// Shared by the integer conversions. Keep parsing out of the inlined
// path for a value that is already an integer.
#[inline(never)]
fn parse_integer(value: &Value, to: &str) -> Result<i64> {
    let f = match value {
        Value::Number(f) => Some(*f),
        Value::String(s) => match crate::number::str_to_number(s.as_bytes()) {
            Some(crate::number::Number::Int(i)) => return Ok(i),
            Some(crate::number::Number::Float(f)) => Some(f),
            None => None,
        },
        _ => None,
    };
    let f = f.ok_or_else(|| conversion_error(value, to, Some("expected an integer")))?;
    crate::number::float_to_int(f).ok_or_else(|| conversion_error(value, to, Some(NO_INTEGER)))
}

macro_rules! integer_conversions {
    ($($t:ty),*) => {$(
        impl IntoLua for $t {
            fn into_lua(self, _: &Lua) -> Result<Value> {
                match i64::try_from(self) {
                    Ok(i) => Ok(Value::Integer(i)),
                    Err(_) => Ok(Value::Number(self as f64)),
                }
            }
        }

        impl FromLua for $t {
            #[inline]
            fn from_lua(value: Value, _: &Lua) -> Result<Self> {
                if let Value::Integer(i) = value {
                    std::mem::forget(value);
                    return <$t>::try_from(i).map_err(|_| {
                        conversion_error(&Value::Integer(i), stringify!($t), Some("out of range"))
                    });
                }
                let i = parse_integer(&value, stringify!($t))?;
                <$t>::try_from(i).map_err(|_| conversion_error(&value, stringify!($t), Some("out of range")))
            }
        }
    )*};
}

integer_conversions!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);

macro_rules! float_conversions {
    ($($t:ty),*) => {$(
        impl IntoLua for $t {
            fn into_lua(self, _: &Lua) -> Result<Value> {
                Ok(Value::Number(self as f64))
            }
        }

        impl FromLua for $t {
            #[inline]
            #[doc(hidden)]
            fn from_argument(value: Option<Value>, lua: &Lua, index: usize) -> Result<Self> {
                if let Some(Value::Number(f)) = value {
                    std::mem::forget(value);
                    return Ok(f as $t);
                }
                let absent = value.is_none();
                Self::from_lua(value.unwrap_or_default(), lua)
                    .map_err(|e| bad_argument(index, e, absent))
            }

            fn from_lua(value: Value, _: &Lua) -> Result<Self> {
                match &value {
                    Value::Integer(i) => Ok(*i as $t),
                    Value::Number(f) => Ok(*f as $t),
                    Value::String(s) => match crate::number::str_to_number(s.as_bytes()) {
                        Some(crate::number::Number::Int(i)) => Ok(i as $t),
                        Some(crate::number::Number::Float(f)) => Ok(f as $t),
                        None => Err(conversion_error(&value, stringify!($t), Some("expected a number"))),
                    },
                    _ => Err(conversion_error(&value, stringify!($t), Some("expected a number"))),
                }
            }
        }
    )*};
}

float_conversions!(f32, f64);

impl IntoLua for &str {
    #[inline(always)]
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(Value::String(lua.create_string(self)?))
    }
}

impl IntoLua for std::string::String {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(Value::String(lua.create_string(self)?))
    }
}

impl IntoLua for &std::string::String {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(Value::String(lua.create_string(self)?))
    }
}

impl IntoLua for &[u8] {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(Value::String(lua.create_string(self)?))
    }
}

impl IntoLua for Vec<u8> {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(Value::String(lua.create_string(self)?))
    }
}

/// Numbers convert to their text, as Lua's `tostring` writes them.
fn string_from(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::String(s) => Some(s.as_bytes().to_vec()),
        Value::Integer(i) => Some(i.to_string().into_bytes()),
        Value::Number(f) => Some(crate::number::float_to_string(*f).into_bytes()),
        _ => None,
    }
}

impl FromLua for std::string::String {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        let bytes = string_from(&value)
            .ok_or_else(|| conversion_error(&value, "String", Some("expected a string")))?;
        std::string::String::from_utf8(bytes)
            .map_err(|e| conversion_error(&value, "String", Some(&e.to_string())))
    }
}

impl FromLua for Vec<u8> {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        string_from(&value)
            .ok_or_else(|| conversion_error(&value, "Vec<u8>", Some("expected a string")))
    }
}

impl IntoLua for String {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::String(self))
    }
}

impl IntoLua for &String {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::String(self.clone()))
    }
}

impl FromLua for String {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        match &value {
            Value::String(s) => Ok(s.clone()),
            Value::Integer(_) | Value::Number(_) => {
                Ok(String::copy(&string_from(&value).unwrap_or_default()))
            }
            _ => Err(conversion_error(
                &value,
                "String",
                Some("expected a string"),
            )),
        }
    }
}

impl IntoLua for Table {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Table(self))
    }
}

impl IntoLua for &Table {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Table(self.clone()))
    }
}

impl FromLua for Table {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        match value {
            Value::Table(t) => Ok(t),
            other => Err(conversion_error(&other, "Table", None)),
        }
    }
}

impl IntoLua for Function {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Function(self))
    }
}

impl IntoLua for Thread {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Thread(self))
    }
}

impl FromLua for Thread {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        match value {
            Value::Thread(t) => Ok(t),
            other => Err(conversion_error(&other, "Thread", None)),
        }
    }
}

impl Thread {
    fn lua(&self) -> Result<Lua> {
        self.root
            .lua
            .upgrade()
            .map(|inner| Lua { inner })
            .ok_or(Error::StateUnavailable("the Lua state is gone"))
    }

    /// Resumes the coroutine: `args` are its function's arguments the
    /// first time and what `coroutine.yield` returns after; the result is
    /// what it yields or, when it ends, returns. An error in it comes back
    /// as `Err`, and it is dead then (`ThreadStatus::Error`). Each resume is
    /// a call from the host: the state's step and memory limits apply to
    /// it as to any call.
    pub fn resume<R: FromLuaMulti>(&self, args: impl IntoLuaMulti) -> Result<R> {
        let lua = self.lua()?;
        let resumer = lua.resumer()?;
        let mut all = vec![Value::Thread(self.clone())];
        all.extend(args.into_lua_multi(&lua)?.into_vec());
        let mut out = resumer
            .call::<MultiValue>(MultiValue::from_vec(all))?
            .into_vec();
        if matches!(out.first(), Some(Value::Boolean(true))) {
            out.remove(0);
            return R::from_lua_multi(MultiValue::from_vec(out), &lua);
        }
        let error = out.get(1).cloned().unwrap_or(Value::Nil);
        let mut vm = lua.inner.vm()?;
        let v = lua.engine_value(&mut vm, &error)?;
        // Out of memory inside, as mlua reports it.
        if matches!((v, vm.memory_value()), (V::Str(a), V::Str(b)) if a == b) {
            return Err(memory_error());
        }
        Err(to_error(&mut vm, RtError::value(v)))
    }

    /// Where the coroutine stands.
    pub fn status(&self) -> ThreadStatus {
        let Ok(lua) = self.lua() else {
            return ThreadStatus::Error;
        };
        let Ok(vm) = lua.inner.vm() else {
            // The state is busy: a host function asks, so this runs.
            return ThreadStatus::Running;
        };
        let Ok(V::Thread(co)) = lua.rooted(&vm, &self.root) else {
            return ThreadStatus::Error;
        };
        match vm.status_of(co) {
            crate::coro::Status::Fresh | crate::coro::Status::Suspended => ThreadStatus::Resumable,
            crate::coro::Status::Running
            | crate::coro::Status::Normal
            | crate::coro::Status::Paused => ThreadStatus::Running,
            crate::coro::Status::Dead => {
                let id = vm.heap.thread(co).id;
                if vm.info.get(id as usize).is_some_and(|i| i.error.is_some()) {
                    ThreadStatus::Error
                } else {
                    ThreadStatus::Finished
                }
            }
        }
    }
}

impl IntoLua for &Function {
    fn into_lua(self, _: &Lua) -> Result<Value> {
        Ok(Value::Function(self.clone()))
    }
}

impl FromLua for Function {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        match value {
            Value::Function(f) => Ok(f),
            other => Err(conversion_error(&other, "Function", None)),
        }
    }
}

impl<T: IntoLua> IntoLua for Option<T> {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        match self {
            Some(v) => v.into_lua(lua),
            None => Ok(Value::Nil),
        }
    }
}

impl<T: FromLua> FromLua for Option<T> {
    #[inline(always)]
    fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
        match value {
            Value::Nil => {
                std::mem::forget(value);
                Ok(None)
            }
            v => T::from_lua(v, lua).map(Some),
        }
    }
}

impl IntoLuaMulti for MultiValue {
    fn into_lua_multi(self, _: &Lua) -> Result<MultiValue> {
        Ok(self)
    }
}

impl FromLuaMulti for MultiValue {
    fn from_lua_multi(values: MultiValue, _: &Lua) -> Result<Self> {
        Ok(values)
    }
}

impl IntoLuaMulti for () {
    #[doc(hidden)]
    fn push_results(
        self,
        _: &Lua,
        _: impl FnMut(Value, &mut Vec<Value>),
        _: &mut Vec<Value>,
    ) -> Result<()> {
        Ok(())
    }
    fn into_lua_multi(self, _: &Lua) -> Result<MultiValue> {
        Ok(MultiValue::new())
    }
}

impl FromLuaMulti for () {
    #[doc(hidden)]
    fn take_args(_: impl ExactSizeIterator<Item = Value>, _: &Lua) -> Result<Self> {
        Ok(())
    }
    fn from_lua_multi(_: MultiValue, _: &Lua) -> Result<Self> {
        Ok(())
    }
}

/// A single value is a list of one; extra values are dropped, missing
/// ones are nil.
impl<T: IntoLua> IntoLuaMulti for T {
    #[inline]
    #[doc(hidden)]
    fn push_results(
        self,
        lua: &Lua,
        mut put: impl FnMut(Value, &mut Vec<Value>),
        out: &mut Vec<Value>,
    ) -> Result<()> {
        put(self.into_lua(lua)?, out);
        Ok(())
    }
    fn into_lua_multi(self, lua: &Lua) -> Result<MultiValue> {
        Ok(MultiValue(vec![self.into_lua(lua)?]))
    }
}

impl<T: FromLua> FromLuaMulti for T {
    #[inline]
    #[doc(hidden)]
    fn take_args(values: impl ExactSizeIterator<Item = Value>, lua: &Lua) -> Result<Self> {
        T::from_argument(values.into_iter().next(), lua, 0)
    }
    fn from_lua_multi(values: MultiValue, lua: &Lua) -> Result<Self> {
        let first = values.0.into_iter().next().unwrap_or(Value::Nil);
        T::from_lua(first, lua)
    }

    fn from_lua_args(values: MultiValue, lua: &Lua) -> Result<Self> {
        let absent = values.is_empty();
        Self::from_lua_multi(values, lua).map_err(|e| bad_argument(0, e, absent))
    }
}

/// The error of the argument at index `i` (from 0). An argument the
/// caller did not give is "no value", as C Lua says, rather than nil.
fn bad_argument(i: usize, cause: Error, absent: bool) -> Error {
    let cause = match cause {
        Error::FromLuaConversionError {
            from: "nil",
            to,
            message,
        } if absent => Error::FromLuaConversionError {
            from: "no value",
            to,
            message,
        },
        other => other,
    };
    Error::BadArgument {
        pos: i + 1,
        cause: Rc::new(cause),
    }
}

/// Any number of values of one type: all of a host function's arguments,
/// or all the values it returns. (Unlike mlua's, it cannot end a tuple.)
#[derive(Clone, Debug, Default)]
pub struct Variadic<T>(pub Vec<T>);

impl<T> std::ops::Deref for Variadic<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T: FromLua> FromLuaMulti for Variadic<T> {
    fn from_lua_multi(values: MultiValue, lua: &Lua) -> Result<Self> {
        let out: Result<Vec<T>> = values.0.into_iter().map(|v| T::from_lua(v, lua)).collect();
        Ok(Variadic(out?))
    }

    fn from_lua_args(values: MultiValue, lua: &Lua) -> Result<Self> {
        Self::take_args(values.0.into_iter(), lua)
    }

    #[doc(hidden)]
    fn take_args(values: impl ExactSizeIterator<Item = Value>, lua: &Lua) -> Result<Self> {
        let mut out = Vec::with_capacity(values.len());
        for (i, v) in values.enumerate() {
            out.push(T::from_argument(Some(v), lua, i)?);
        }
        Ok(Variadic(out))
    }
}

impl<T: IntoLua> IntoLuaMulti for Variadic<T> {
    fn into_lua_multi(self, lua: &Lua) -> Result<MultiValue> {
        let mut out = Vec::new();
        self.push_results(lua, |_, _| {}, &mut out)?;
        Ok(MultiValue(out))
    }

    #[doc(hidden)]
    fn push_results(
        self,
        lua: &Lua,
        _: impl FnMut(Value, &mut Vec<Value>),
        out: &mut Vec<Value>,
    ) -> Result<()> {
        out.reserve_exact(self.0.len());
        for v in self.0 {
            out.push(v.into_lua(lua)?);
        }
        Ok(())
    }
}

macro_rules! tuple_conversions {
    ($($name:ident $idx:tt),+) => {
        impl<$($name: IntoLua),+> IntoLuaMulti for ($($name,)+) {
            fn into_lua_multi(self, lua: &Lua) -> Result<MultiValue> {
                Ok(MultiValue(vec![$(self.$idx.into_lua(lua)?),+]))
            }
            #[inline]
            #[doc(hidden)]
            fn push_results(self, lua: &Lua, mut put: impl FnMut(Value, &mut Vec<Value>), out: &mut Vec<Value>) -> Result<()> {
                $(put(self.$idx.into_lua(lua)?, out);)+
                Ok(())
            }
        }

        impl<$($name: FromLua),+> FromLuaMulti for ($($name,)+) {
            fn from_lua_multi(values: MultiValue, lua: &Lua) -> Result<Self> {
                let mut it = values.0.into_iter();
                Ok(($(<$name as FromLua>::from_lua(it.next().unwrap_or(Value::Nil), lua)?,)+))
            }

            fn from_lua_args(values: MultiValue, lua: &Lua) -> Result<Self> {
                Self::take_args(values.0.into_iter(), lua)
            }
            #[inline]
            #[doc(hidden)]
            fn take_args(values: impl ExactSizeIterator<Item = Value>, lua: &Lua) -> Result<Self> {
                let mut it = values;
                Ok(($(<$name as FromLua>::from_argument(it.next(), lua, $idx)?,)+))
            }
        }
    };
}

tuple_conversions!(A 0);
tuple_conversions!(A 0, B 1);
tuple_conversions!(A 0, B 1, C 2);
tuple_conversions!(A 0, B 1, C 2, D 3);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
tuple_conversions!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);

#[cfg(test)]
mod tests {
    use super::chunk_id;

    #[test]
    fn chunk_names_as_c_lua_shows_them() {
        assert_eq!(chunk_id("script.lua"), "[string \"script.lua\"]");
        assert_eq!(chunk_id("=stdin"), "stdin");
        assert_eq!(chunk_id("@file.lua"), "file.lua");
        assert_eq!(chunk_id("x = 1\ny = 2"), "[string \"x = 1...\"]");
        let long = "a".repeat(100);
        assert_eq!(
            chunk_id(&long),
            format!("[string \"{}...\"]", "a".repeat(45))
        );
    }
}
