//! Compiled functions: the instruction set and the prototype.
//!
//! Registers are `u8` (a function has at most 255). An operand marked RK is
//! a `u16`: below 256 a register, from 256 on the constant `k - 256`.

use crate::heap::{Mem, MemoryError, Temporary};
use crate::value::Value;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// RK operands at or above this are constants.
pub(crate) const RK_CONST: u16 = 256;
/// The most constants an RK operand can reach.
pub(crate) const MAX_RK_CONST: usize = (u16::MAX - RK_CONST) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
}

impl ArithOp {
    /// The instruction for `R[a] = R[b] op R[c]`.
    pub(crate) fn op_rr(self, a: u8, b: u8, c: u8) -> Op {
        match self {
            ArithOp::Add => Op::Add { a, b, c },
            ArithOp::Sub => Op::Sub { a, b, c },
            ArithOp::Mul => Op::Mul { a, b, c },
            ArithOp::Div => Op::Div { a, b, c },
            ArithOp::Mod => Op::Mod { a, b, c },
            ArithOp::IDiv => Op::IDiv { a, b, c },
            ArithOp::BAnd => Op::BAnd { a, b, c },
            ArithOp::BOr => Op::BOr { a, b, c },
            ArithOp::BXor => Op::BXor { a, b, c },
            ArithOp::Shl => Op::Shl { a, b, c },
            ArithOp::Shr => Op::Shr { a, b, c },
            op => Op::Arith { op, a, b, c },
        }
    }

    /// The instruction for `R[a] = R[b] op K[k]`.
    pub(crate) fn op_rk(self, a: u8, b: u8, k: u16) -> Op {
        match self {
            ArithOp::Add => Op::AddK { a, b, k },
            ArithOp::Sub => Op::SubK { a, b, k },
            ArithOp::Mul => Op::MulK { a, b, k },
            ArithOp::Div => Op::DivK { a, b, k },
            ArithOp::Mod => Op::ModK { a, b, k },
            ArithOp::IDiv => Op::IDivK { a, b, k },
            ArithOp::BAnd => Op::BAndK { a, b, k },
            ArithOp::BOr => Op::BOrK { a, b, k },
            ArithOp::BXor => Op::BXorK { a, b, k },
            ArithOp::Shl => Op::ShlK { a, b, k },
            ArithOp::Shr => Op::ShrK { a, b, k },
            op => Op::ArithK { op, a, b, k },
        }
    }

    /// The metamethod for this operator.
    pub(crate) fn event(self) -> &'static str {
        match self {
            ArithOp::Add => "__add",
            ArithOp::Sub => "__sub",
            ArithOp::Mul => "__mul",
            ArithOp::Div => "__div",
            ArithOp::IDiv => "__idiv",
            ArithOp::Mod => "__mod",
            ArithOp::Pow => "__pow",
            ArithOp::BAnd => "__band",
            ArithOp::BOr => "__bor",
            ArithOp::BXor => "__bxor",
            ArithOp::Shl => "__shl",
            ArithOp::Shr => "__shr",
        }
    }

    pub(crate) fn is_bitwise(self) -> bool {
        matches!(
            self,
            ArithOp::BAnd | ArithOp::BOr | ArithOp::BXor | ArithOp::Shl | ArithOp::Shr
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Neg,
    BNot,
    Not,
    Len,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    /// R[a] = R[b]
    Move {
        a: u8,
        b: u8,
    },
    /// R[a] = K[k]
    LoadK {
        a: u8,
        k: u32,
    },
    /// R[a] = i
    LoadInt {
        a: u8,
        i: i32,
    },
    /// R[a] = b
    LoadBool {
        a: u8,
        b: bool,
    },
    /// R[a..=a+n] = nil
    LoadNil {
        a: u8,
        n: u8,
    },
    /// R[a] = Up[up]
    GetUpval {
        a: u8,
        up: u8,
    },
    /// Up[up] = R[a]
    SetUpval {
        a: u8,
        up: u8,
    },
    /// R[a] = Up[up][K[k]], K[k] a string
    GetTabUp {
        a: u8,
        up: u8,
        k: u16,
    },
    /// Up[up][K[k]] = RK[v]
    SetTabUp {
        up: u8,
        k: u16,
        v: u16,
    },
    /// R[a] = R[t][RK[key]]
    GetTable {
        a: u8,
        t: u8,
        key: u16,
    },
    /// R[t][RK[key]] = RK[v]
    SetTable {
        t: u8,
        key: u16,
        v: u16,
    },
    /// R[a] = {} with room for `arr` items and `hash` fields
    NewTable {
        a: u8,
        arr: u16,
        hash: u16,
    },
    /// R[a+1] = R[obj]; R[a] = R[obj][RK[key]]
    Method {
        a: u8,
        obj: u8,
        key: u16,
    },
    /// R[a] = R[b] + R[c], and the other common operators: each its own
    /// instruction, so the loop dispatches once.
    Add {
        a: u8,
        b: u8,
        c: u8,
    },
    Sub {
        a: u8,
        b: u8,
        c: u8,
    },
    Mul {
        a: u8,
        b: u8,
        c: u8,
    },
    Div {
        a: u8,
        b: u8,
        c: u8,
    },
    Mod {
        a: u8,
        b: u8,
        c: u8,
    },
    IDiv {
        a: u8,
        b: u8,
        c: u8,
    },
    /// R[a] = R[b] + K[k], K[k] a number; and the others.
    AddK {
        a: u8,
        b: u8,
        k: u16,
    },
    SubK {
        a: u8,
        b: u8,
        k: u16,
    },
    MulK {
        a: u8,
        b: u8,
        k: u16,
    },
    DivK {
        a: u8,
        b: u8,
        k: u16,
    },
    ModK {
        a: u8,
        b: u8,
        k: u16,
    },
    IDivK {
        a: u8,
        b: u8,
        k: u16,
    },
    /// R[a] = R[b] + i, an integer in the instruction (C Lua's ADDI).
    AddI {
        a: u8,
        b: u8,
        i: i32,
    },
    /// R[a] = R[b] - i (C Lua makes it an ADDI of -i; a metamethod still
    /// sees `-` and `i`).
    SubI {
        a: u8,
        b: u8,
        i: i32,
    },
    /// R[a] = R[b] & R[c], and so `|`, `~`, `<<` and `>>`: C Lua's BAND,
    /// BOR, BXOR, SHL and SHR.
    BAnd {
        a: u8,
        b: u8,
        c: u8,
    },
    BOr {
        a: u8,
        b: u8,
        c: u8,
    },
    BXor {
        a: u8,
        b: u8,
        c: u8,
    },
    Shl {
        a: u8,
        b: u8,
        c: u8,
    },
    Shr {
        a: u8,
        b: u8,
        c: u8,
    },
    /// R[a] = R[b] & K[k], and so the others with a number on the right:
    /// C Lua's BANDK, BORK and BXORK (its shifts by a number, SHRI and
    /// SHLI, carry it in the instruction).
    BAndK {
        a: u8,
        b: u8,
        k: u16,
    },
    BOrK {
        a: u8,
        b: u8,
        k: u16,
    },
    BXorK {
        a: u8,
        b: u8,
        k: u16,
    },
    ShlK {
        a: u8,
        b: u8,
        k: u16,
    },
    ShrK {
        a: u8,
        b: u8,
        k: u16,
    },
    /// R[a] = R[b] op R[c] for the rarer operators (`^`).
    Arith {
        op: ArithOp,
        a: u8,
        b: u8,
        c: u8,
    },
    /// R[a] = R[b] op K[k] for the rarer operators.
    ArithK {
        op: ArithOp,
        a: u8,
        b: u8,
        k: u16,
    },
    /// R[a] = op R[b]
    Unary {
        op: UnaryOp,
        a: u8,
        b: u8,
    },
    /// R[a] = R[b] .. ... .. R[b+n-1]
    Concat {
        a: u8,
        b: u8,
        n: u8,
    },
    /// pc += off
    Jmp {
        off: i32,
    },
    /// If (R[a] == i) == k, the next instruction (a jump) runs; otherwise
    /// it is skipped. With an integer in the instruction, as C Lua's EQI,
    /// LTI, LEI, GTI and GEI: `R[a] < i`, `<=`, `>`, `>=` (a metamethod or
    /// an error sees the operands as written: `2 < x` is `GtI`, and calls
    /// `__lt(2, x)`).
    EqI {
        a: u8,
        i: i32,
        k: bool,
    },
    LtI {
        a: u8,
        i: i32,
        k: bool,
    },
    LeI {
        a: u8,
        i: i32,
        k: bool,
    },
    GtI {
        a: u8,
        i: i32,
        k: bool,
    },
    GeI {
        a: u8,
        i: i32,
        k: bool,
    },
    /// If (RK[a] == RK[b]) == k, the next instruction (a jump) runs;
    /// otherwise it is skipped.
    Eq {
        a: u16,
        b: u16,
        k: bool,
    },
    Lt {
        a: u16,
        b: u16,
        k: bool,
    },
    Le {
        a: u16,
        b: u16,
        k: bool,
    },
    /// If truthy(R[a]) == k, the next instruction runs; else it is skipped.
    Test {
        a: u8,
        k: bool,
    },
    /// If truthy(R[b]) == k, R[a] = R[b] and the next instruction (a jump)
    /// runs; else it is skipped. The value of `x or y` and `x and y` when
    /// `x` decides it.
    TestSet {
        a: u8,
        b: u8,
        k: bool,
    },
    /// R[a..a+c-2] = R[a](R[a+1..a+b-1]); b = 0: arguments up to the top;
    /// c = 0: all results, up to a new top.
    Call {
        a: u8,
        b: u8,
        c: u8,
    },
    /// return R[a](R[a+1..a+b-1])
    TailCall {
        a: u8,
        b: u8,
    },
    /// return R[a..a+b-2]; b = 0: up to the top. `close`: the function
    /// has variables to close (locals a closure captures, to-be-closed
    /// ones), as C Lua's `k` bit; without, nothing of its frame is open.
    Return {
        a: u8,
        b: u8,
        close: bool,
    },
    /// return R[a], with nothing to close (C Lua's RETURN1).
    Return1 {
        a: u8,
    },
    /// return, with nothing to close (C Lua's RETURN0).
    Return0,
    /// Numeric for: prepares R[a..a+3]; skips the loop by `off` if it runs
    /// no time.
    ForPrep {
        a: u8,
        off: i32,
    },
    /// Numeric for: next step; jumps back by `off` if the loop goes on.
    ForLoop {
        a: u8,
        off: i32,
    },
    /// Generic for: marks R[a+3] to be closed; jumps to the TForCall.
    TForPrep {
        a: u8,
        off: i32,
    },
    /// R[a+4..a+3+c] = R[a](R[a+1], R[a+2])
    TForCall {
        a: u8,
        c: u8,
    },
    /// If R[a+4] ~= nil: R[a+2] = R[a+4] and jump back by `off`.
    TForLoop {
        a: u8,
        off: i32,
    },
    /// R[a][start+i] = R[a+i] for 1 <= i <= n; n = 0: up to the top.
    SetList {
        a: u8,
        n: u8,
        start: u32,
    },
    /// R[a] = closure of the inner prototype `idx`
    Closure {
        a: u8,
        idx: u32,
    },
    /// R[a..a+n-2] = ...; n = 0: all of them, up to a new top.
    Vararg {
        a: u8,
        n: u8,
    },
    /// A vararg function's first instruction (C Lua's VARARGPREP): its
    /// `n` fixed parameters move above the arguments past them, the
    /// varargs, and the frame's base with them. A call leaves the count of
    /// its arguments where the frame keeps its count of varargs, and this
    /// makes it that; so calls need not ask whether the callee takes
    /// varargs.
    VarargPrep {
        n: u8,
    },
    /// Closes upvalues and to-be-closed variables from R[a] up.
    Close {
        a: u8,
    },
    /// Marks R[a] as a to-be-closed variable.
    Tbc {
        a: u8,
    },
}

/// Where an inner function's upvalue comes from.
#[derive(Clone, Debug)]
pub(crate) struct UpvalDesc {
    /// A register of the enclosing function, or else one of its upvalues.
    pub in_stack: bool,
    pub idx: u8,
    /// Where its name is among the chunk's.
    pub name: u32,
}

/// What kind of name a value an instruction works on has in the source,
/// for error messages such as "attempt to call a nil value (global 'f')".
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NameKind {
    Local,
    Upvalue,
    Global,
    Field,
    Method,
    Constant,
    /// The function a generic `for` calls each round, named "for iterator".
    ForIterator,
}

impl NameKind {
    /// As messages and `debug.getinfo`'s `namewhat` give it.
    pub(crate) fn text(self) -> &'static str {
        match self {
            NameKind::Local => "local",
            NameKind::Upvalue => "upvalue",
            NameKind::Global => "global",
            NameKind::Field => "field",
            NameKind::Method => "method",
            NameKind::Constant => "constant",
            NameKind::ForIterator => "for iterator",
        }
    }
}

/// Operand `slot` of the instruction at `pc` is called the chunk's name
/// at `name`, a `kind` of name.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OperandName {
    pub pc: u32,
    pub name: u32,
    pub slot: u8,
    pub kind: NameKind,
}

/// Names laid end to end, each after its length (4 bytes): a name is
/// known by where its length is.
#[derive(Default)]
pub(crate) struct Names {
    pub bytes: Vec<u8>,
}

impl Names {
    /// The name at `at`; empty if there is none.
    pub(crate) fn get(&self, at: u32) -> &[u8] {
        let at = at as usize;
        let start = at.saturating_add(4);
        let Some(&len) = self.bytes.get(at..start).and_then(|b| b.first_chunk()) else {
            return &[];
        };
        let end = start.saturating_add(u32::from_le_bytes(len) as usize);
        self.bytes.get(start..end).unwrap_or_default()
    }
}

/// What the functions compiled from one chunk share: the names the chunk
/// goes by, and the names in its source that its functions refer to by
/// where they are (`Proto::names`, `locvars` and `upvals`).
pub(crate) struct Chunk {
    /// The chunk's name as error messages show it.
    pub source: String,
    /// The chunk's name as `load` was given it (`debug.getinfo`'s
    /// `source`).
    pub chunkname: String,
    /// Set once the whole chunk is compiled, after the functions in it.
    pub names: OnceCell<Names>,
}

impl Chunk {
    /// The chunk's name at `at`.
    pub(crate) fn name(&self, at: u32) -> &[u8] {
        self.names.get().map_or(b"?", |n| n.get(at))
    }

    /// The bytes it keeps, its `Rc` with it.
    pub(crate) fn heap_size(&self) -> usize {
        RC_HEADER
            + size_of::<Chunk>()
            + self.source.capacity()
            + self.chunkname.capacity()
            + self.names.get().map_or(0, |n| n.bytes.capacity())
    }
}

/// The two counts an `Rc` keeps before its value.
const RC_HEADER: usize = 2 * size_of::<usize>();
/// In `Lines::deltas`: the line is one of `Lines::absolute`.
pub(crate) const ABSOLUTE: i8 = i8::MIN;
/// The most instructions in a row without a line in `Lines::absolute`:
/// how far a lookup walks.
const LINE_STEP: u32 = 128;

/// The source line of each instruction: in a byte, the change from the
/// line before (the first from the line the function is defined on);
/// whole where the change does not fit, and every `LINE_STEP`
/// instructions, so that a lookup adds up few bytes.
pub(crate) struct Lines {
    pub deltas: Box<[i8]>,
    /// (pc, line) for each `ABSOLUTE` in `deltas`, in order.
    pub absolute: Box<[(u32, u32)]>,
}

impl Lines {
    /// For a function defined on line `defined`, whose instructions are
    /// on `lines`.
    pub(crate) fn new(
        lines: &[u32],
        defined: u32,
        mem: &Mem,
        tree: &mut Temporary,
    ) -> Result<Lines, MemoryError> {
        let (mut before, mut since) = (defined, 0);
        let changes = lines.iter().map(move |&line| {
            let change = line.wrapping_sub(before) as i32;
            before = line;
            since += 1;
            match i8::try_from(change) {
                Ok(d) if d != ABSOLUTE && since < LINE_STEP => d,
                _ => {
                    since = 0;
                    ABSOLUTE
                }
            }
        });
        let n = changes.clone().filter(|&d| d == ABSOLUTE).count();
        let bytes = n
            .checked_mul(size_of::<(u32, u32)>())
            .filter(|&b| b <= isize::MAX as usize)
            .ok_or(MemoryError)?;
        tree.extend(mem, lines.len().checked_add(bytes).ok_or(MemoryError)?)?;
        let mut absolute = Vec::with_capacity(n);
        let deltas = changes
            .enumerate()
            .map(|(pc, d)| {
                if d == ABSOLUTE {
                    absolute.push((pc as u32, lines[pc]));
                }
                d
            })
            .collect();
        Ok(Lines {
            deltas,
            absolute: absolute.into_boxed_slice(),
        })
    }

    pub(crate) fn heap_size(&self) -> usize {
        self.deltas.len() + self.absolute.len() * size_of::<(u32, u32)>()
    }
}

pub(crate) struct Proto {
    pub code: Vec<Op>,
    pub lines: Lines,
    pub consts: Vec<Value>,
    pub protos: Box<[Rc<Proto>]>,
    /// A `Vec`, not boxed: making a closure sizes its upvalues by this
    /// length, and a `Vec`'s spares that allocation its overflow check.
    pub upvals: Vec<UpvalDesc>,
    pub nparams: u8,
    pub vararg: bool,
    pub max_stack: u8,
    pub chunk: Rc<Chunk>,
    pub line_defined: u32,
    /// The line of its `end` (`debug.getinfo`'s `lastlinedefined`).
    pub last_line: u32,
    /// Sorted by pc. Operand 0 is the called function or indexed object,
    /// 1 and 2 the operands of arithmetic, and for a concatenation its
    /// operands from 1 up.
    pub names: Box<[OperandName]>,
    /// The last collection that traced this prototype's constants.
    pub traced: Cell<u32>,
    /// Its local variables in the order they are declared, each with the
    /// instructions where it is active, as C Lua's `locvars`: the n-th
    /// active at an instruction is in register n - 1. Compile-time
    /// constants have none (no register).
    pub locvars: Box<[LocVar]>,
}

/// A local variable's name and where it is active: from `start_pc` to
/// before `end_pc`.
#[derive(Clone, Debug)]
pub(crate) struct LocVar {
    /// Where its name is among the chunk's.
    pub name: u32,
    pub start_pc: u32,
    pub end_pc: u32,
}

impl Proto {
    /// The bytes it keeps by itself, its `Rc` with it: the functions in
    /// it and its chunk are counted apart (`Heap::add_proto`).
    pub(crate) fn heap_size(&self) -> usize {
        RC_HEADER
            + size_of::<Proto>()
            + self.code.capacity() * size_of::<Op>()
            + self.lines.heap_size()
            + self.consts.capacity() * size_of::<Value>()
            + self.protos.len() * size_of::<Rc<Proto>>()
            + self.upvals.capacity() * size_of::<UpvalDesc>()
            + self.names.len() * size_of::<OperandName>()
            + self.locvars.len() * size_of::<LocVar>()
    }

    /// Adds this prototype's constants, and those of the functions inside
    /// it, to `out`, once per collection.
    pub(crate) fn constants_for_gc(&self, epoch: u32, out: &mut Vec<Value>) {
        if self.traced.get() == epoch {
            return;
        }
        self.traced.set(epoch);
        out.extend(
            self.consts
                .iter()
                .copied()
                .filter(|v| matches!(v, Value::Str(_))),
        );
        for p in &self.protos {
            p.constants_for_gc(epoch, out);
        }
    }

    /// The name the source gives operand `slot` of the instruction at
    /// `pc`, and its kind.
    pub(crate) fn name_of(&self, pc: usize, slot: u8) -> Option<(NameKind, &[u8])> {
        let pc = pc as u32;
        let start = self.names.partition_point(|n| n.pc < pc);
        let n = self.names[start..]
            .iter()
            .take_while(|n| n.pc == pc)
            .find(|n| n.slot == slot)?;
        Some((n.kind, self.chunk.name(n.name)))
    }

    /// The name of the `n`-th local active at `pc` (C Lua's
    /// `luaF_getlocalname`): in register `n - 1`.
    pub(crate) fn local_name(&self, n: usize, pc: usize) -> Option<&[u8]> {
        let pc = pc as u32;
        let mut n = n;
        for v in self.locvars.iter().take_while(|v| v.start_pc <= pc) {
            if pc < v.end_pc {
                n = n.checked_sub(1)?;
                if n == 0 {
                    return Some(self.chunk.name(v.name));
                }
            }
        }
        None
    }

    /// The line of the instruction at `pc`: the last whole line at or
    /// before it, and the changes after that.
    pub(crate) fn line_at(&self, pc: usize) -> u32 {
        let Lines { deltas, absolute } = &self.lines;
        if pc >= deltas.len() {
            return self.line_defined;
        }
        let k = absolute.partition_point(|&(at, _)| at as usize <= pc);
        let (from, mut line) = match k.checked_sub(1).and_then(|k| absolute.get(k)) {
            Some(&(at, line)) => (at as usize + 1, line),
            None => (0, self.line_defined),
        };
        for &d in deltas.get(from..=pc).unwrap_or_default() {
            line = line.wrapping_add_signed(i32::from(d));
        }
        line
    }

    /// The line of each instruction in turn.
    pub(crate) fn all_lines(&self) -> impl Iterator<Item = u32> + '_ {
        let mut whole = self.lines.absolute.iter();
        let mut line = self.line_defined;
        self.lines.deltas.iter().map(move |&d| {
            line = match d {
                ABSOLUTE => whole.next().map_or(line, |&(_, l)| l),
                d => line.wrapping_add_signed(i32::from(d)),
            };
            line
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_is_at_most_8_bytes() {
        assert!(size_of::<Op>() <= 8, "{}", size_of::<Op>());
    }

    /// Every instruction's line read back, in turn and one at a time:
    /// changes that do not fit in a byte, either way, and runs longer than
    /// `LINE_STEP` with no whole line.
    #[test]
    fn lines_read_back() {
        let heap = crate::heap::Heap::new();
        const CHANGES: [i64; 11] = [0, 1, -1, 5, 126, 127, -127, 128, -128, 300, -300];
        let mut seed = 7u32;
        for defined in [0, 1, 200, 1000] {
            let mut lines = Vec::new();
            let mut line = i64::from(defined) + 400;
            for i in 0..2000 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                // Runs of 300 on one line, now and then.
                let change = if (i / 300) % 2 == 1 {
                    0
                } else {
                    CHANGES[(seed >> 16) as usize % 11]
                };
                line = (line + change).max(1);
                lines.push(line as u32);
            }
            for n in [0, 1, 127, 128, 129, 2000] {
                let p = Proto {
                    code: Vec::new(),
                    lines: Lines::new(
                        &lines[..n],
                        defined,
                        &heap.mem,
                        &mut heap.mem.temporary(0).unwrap(),
                    )
                    .unwrap(),
                    consts: Vec::new(),
                    protos: Box::default(),
                    upvals: Vec::new(),
                    nparams: 0,
                    vararg: false,
                    max_stack: 2,
                    chunk: Rc::new(Chunk {
                        source: String::new(),
                        chunkname: String::new(),
                        names: OnceCell::new(),
                    }),
                    line_defined: defined,
                    last_line: 0,
                    names: Box::default(),
                    traced: Cell::new(0),
                    locvars: Box::default(),
                };
                assert_eq!(p.all_lines().collect::<Vec<_>>(), &lines[..n]);
                for (pc, &line) in lines[..n].iter().enumerate() {
                    assert_eq!(p.line_at(pc), line, "{defined} {n} {pc}");
                }
                assert_eq!(p.line_at(n), defined);
            }
        }
    }

    /// A chunk's functions are counted each by itself: one that outlives
    /// the chunk's main function, as a module's do, stays counted while
    /// it lives, and so does what the chunk's functions share.
    #[test]
    fn a_function_is_counted_while_it_lives() {
        let lua = crate::Lua::new();
        // What 100 closures give back, less what the same closures give
        // back while their function lives on (`main` holds it).
        let script = r#"
            local function kb() collectgarbage() collectgarbage() return collectgarbage("count") end
            local function freed(make)
              local fs = {}
              for i = 1, 100 do fs[i] = make() end
              local with = kb()
              fs = nil
              return (with - kb()) * 1024 / 100
            end
            local src = "return function() return 1 end"
            local main = load(src)
            return freed(function() return load(src)() end) - freed(main)
        "#;
        let freed = lua.load(script).eval::<f64>().unwrap();
        // At least the function and its chunk, each in its `Rc`.
        let least = (2 * RC_HEADER + size_of::<Proto>() + size_of::<Chunk>()) as f64;
        assert!(
            freed >= least,
            "{freed} bytes per function and chunk, {least} at least"
        );
    }

    /// The bytes compiled code keeps per instruction, for the
    /// repository's tests/diff scripts joined as `./run mem` joins the
    /// suite's, each in a function of its own; by part with
    /// `--nocapture`. C Lua 5.4 keeps 516.7 KB for them: 23.7 bytes for
    /// each of its 22,302 instructions.
    #[test]
    fn bytes_kept_per_instruction() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/diff");
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.retain(|p| p.extension().is_some_and(|x| x == "lua"));
        files.sort();
        let mut src = Vec::new();
        for (i, file) in files.iter().enumerate() {
            src.extend(format!("local function f{}(...)\n", i + 1).bytes());
            src.extend(std::fs::read(file).unwrap());
            src.extend(b"\nend\n");
        }
        let lua = crate::Lua::new();
        let mut vm = lua.inner.vm.borrow_mut();
        let before = vm.heap.mem.total();
        let guard = crate::stack::StackGuard::new();
        let Ok(proto) = crate::compiler::compile(&src, "t".into(), "t", &mut vm.heap, guard) else {
            panic!("tests/diff does not compile");
        };
        let kept = vm.heap.mem.total() - before;
        const PARTS: [&str; 7] = [
            "functions",
            "code",
            "lines",
            "constants",
            "names",
            "locals",
            "upvalues",
        ];
        // Each part's bytes over the whole tree, then its instructions.
        fn add(p: &Proto, sum: &mut [usize; 8]) {
            // A function: itself in its `Rc`, its pointer in the function
            // around it and its entry in the heap's list.
            let sizes = [
                RC_HEADER
                    + size_of::<Proto>()
                    + size_of::<Rc<Proto>>()
                    + size_of::<crate::heap::Compiled>(),
                p.code.capacity() * size_of::<Op>(),
                p.lines.heap_size(),
                p.consts.capacity() * size_of::<Value>(),
                p.names.len() * size_of::<OperandName>(),
                p.locvars.len() * size_of::<LocVar>(),
                p.upvals.capacity() * size_of::<UpvalDesc>(),
                p.code.len(),
            ];
            for (s, x) in sum.iter_mut().zip(sizes) {
                *s += x;
            }
            for q in &p.protos {
                add(q, sum);
            }
        }
        let mut sum = [0; 8];
        add(&proto, &mut sum);
        sum[4] += proto.chunk.heap_size() + size_of::<crate::heap::Compiled>();
        let instructions = sum[7];
        let per = |bytes: usize| bytes as f64 / instructions as f64;
        let rest = kept.saturating_sub(sum[..7].iter().sum());
        let rows = PARTS
            .iter()
            .zip(sum)
            .chain([(&"strings and the rest", rest)]);
        for (part, bytes) in rows.chain([(&"kept", kept)]) {
            let kb = bytes as f64 / 1024.0;
            eprintln!("{part:>20} {kb:8.1} KB {:6.2} per instruction", per(bytes));
        }
        eprintln!("{instructions} instructions");
        assert!(per(kept) <= 33.2, "{:.2} bytes per instruction", per(kept));
    }
}
