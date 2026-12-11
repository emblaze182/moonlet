//! Compiled functions: the instruction set and the prototype.
//!
//! Registers are `u8` (a function has at most 255). An operand marked RK is
//! a `u16`: below 256 a register, from 256 on the constant `k - 256`.

use crate::value::Value;
use std::cell::Cell;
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
    pub name: Rc<[u8]>,
}

/// What a value an instruction works on is called in the source, for
/// error messages such as "attempt to call a nil value (global 'f')".
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum VarInfo {
    Local(Rc<[u8]>),
    Upvalue(Rc<[u8]>),
    Global(Rc<[u8]>),
    Field(Rc<[u8]>),
    Method(Rc<[u8]>),
    Constant(Rc<[u8]>),
    /// The function a generic `for` calls each round.
    ForIterator,
}

impl VarInfo {
    pub(crate) fn describe(&self) -> String {
        let (kind, name) = match self {
            VarInfo::ForIterator => return " (for iterator 'for iterator')".to_string(),
            VarInfo::Local(n) => ("local", n),
            VarInfo::Upvalue(n) => ("upvalue", n),
            VarInfo::Global(n) => ("global", n),
            VarInfo::Field(n) => ("field", n),
            VarInfo::Method(n) => ("method", n),
            VarInfo::Constant(n) => ("constant", n),
        };
        format!(" ({kind} '{}')", crate::text::name(name))
    }
}

pub(crate) struct Proto {
    pub code: Vec<Op>,
    /// The source line of each instruction.
    pub lines: Vec<u32>,
    pub consts: Vec<Value>,
    pub protos: Vec<Rc<Proto>>,
    pub upvals: Vec<UpvalDesc>,
    pub nparams: u8,
    pub vararg: bool,
    pub max_stack: u8,
    /// The chunk's name as error messages show it.
    pub source: Rc<str>,
    /// The chunk's name as `load` was given it (`debug.getinfo`'s
    /// `source`).
    pub chunkname: Rc<str>,
    pub line_defined: u32,
    /// For `debug.traceback` and error messages (stage 2).
    #[allow(dead_code)]
    pub last_line: u32,
    /// (pc, operand, name): sorted by pc. Operand 0 is the called function
    /// or indexed object, 1 and 2 the operands of arithmetic, and for a
    /// concatenation its operands from 1 up.
    pub names: Vec<(u32, u8, VarInfo)>,
    /// The last collection that traced this prototype's constants.
    pub traced: Cell<u32>,
    /// Its local variables in the order they are declared, each with the
    /// instructions where it is active, as C Lua's `locvars`: the n-th
    /// active at an instruction is in register n - 1. Compile-time
    /// constants have none (no register).
    pub locvars: Vec<LocVar>,
}

/// A local variable's name and where it is active: from `start_pc` to
/// before `end_pc`.
#[derive(Clone, Debug)]
pub(crate) struct LocVar {
    pub name: Rc<[u8]>,
    pub start_pc: u32,
    pub end_pc: u32,
}

impl Proto {
    pub(crate) fn heap_size(&self) -> usize {
        size_of::<Proto>()
            + self.code.capacity() * size_of::<Op>()
            + self.lines.capacity() * 4
            + self.consts.capacity() * size_of::<Value>()
            + self.upvals.capacity() * size_of::<UpvalDesc>()
            + self.names.capacity() * size_of::<(u32, u8, VarInfo)>()
            + self.locvars.capacity() * size_of::<LocVar>()
            + self.protos.iter().map(|p| p.heap_size()).sum::<usize>()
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

    /// The name the source gives operand `slot` of the instruction at `pc`.
    pub(crate) fn name_of(&self, pc: usize, slot: u8) -> Option<&VarInfo> {
        let pc = pc as u32;
        let start = self.names.partition_point(|(p, _, _)| *p < pc);
        self.names[start..]
            .iter()
            .take_while(|(p, _, _)| *p == pc)
            .find(|(_, s, _)| *s == slot)
            .map(|(_, _, info)| info)
    }

    /// The name of the `n`-th local active at `pc` (C Lua's
    /// `luaF_getlocalname`): in register `n - 1`.
    pub(crate) fn local_name(&self, n: usize, pc: usize) -> Option<&Rc<[u8]>> {
        let pc = pc as u32;
        let mut n = n;
        for v in self.locvars.iter().take_while(|v| v.start_pc <= pc) {
            if pc < v.end_pc {
                n = n.checked_sub(1)?;
                if n == 0 {
                    return Some(&v.name);
                }
            }
        }
        None
    }

    pub(crate) fn line_at(&self, pc: usize) -> u32 {
        self.lines.get(pc).copied().unwrap_or(self.line_defined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_is_at_most_8_bytes() {
        assert!(size_of::<Op>() <= 8, "{}", size_of::<Op>());
    }
}
