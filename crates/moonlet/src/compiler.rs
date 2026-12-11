//! The code generator, which the parser (`parser.rs`) calls as it reads:
//! register bytecode for each construct. Each function's locals live in
//! registers 0..n in the order they are declared; temporaries sit above
//! them and are freed in stack order.

use crate::heap::{Heap, KeyIsHash, MemoryError, hash_bytes};
use crate::lexer::SyntaxError;
use crate::proto::*;
use crate::stack::StackGuard;
use crate::value::Value;
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::rc::Rc;

const MAX_REGS: u32 = 255;
const MAX_LOCALS: usize = 200;
const MAX_UPVALS: usize = 255;
/// Array items stored per `SetList`, so a constructor never needs more.
const ITEMS_PER_FLUSH: u32 = 50;
/// The room one constant takes in a function's map of constants: the
/// pair, and the hash table's control byte. Counted until the compile
/// ends, as C Lua keeps its table of constants.
const CONST_ENTRY: usize = size_of::<(ConstKey, u32)>() + 1;
/// The same for an entry of `Compiler::name_index`.
const NAME_ENTRY: usize = size_of::<(u64, u32)>() + 1;
/// An empty jump list.
const NO_JUMP: u32 = u32::MAX;
/// A `TestSet`'s target before it is known (no function has 255 registers).
const NO_REG: u8 = u8::MAX;

#[path = "parser.rs"]
mod parser;
pub(crate) use parser::compile;

pub(crate) type Name = Rc<[u8]>;
/// What a value is called in the source, and what kind of name that is.
type VarInfo = (NameKind, Name);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attrib {
    None,
    Const,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
    Concat,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnOp {
    Neg,
    Not,
    Len,
    BNot,
}

pub(crate) enum CompileError {
    Syntax(SyntaxError),
    Memory,
}

impl From<MemoryError> for CompileError {
    fn from(_: MemoryError) -> Self {
        CompileError::Memory
    }
}

type R<T> = Result<T, CompileError>;

#[derive(Clone, PartialEq, Eq, Hash)]
enum ConstKey {
    Int(i64),
    Float(u64),
    Str(Rc<[u8]>),
}

struct Local {
    name: Name,
    attrib: Attrib,
    /// The registers in use once it is active: its own is `level - 1`,
    /// unless it is a compile-time constant, which takes none.
    level: u32,
    /// A `<const>` local whose value is known when compiling (C Lua's
    /// `RDKCTC`): where it is used, the value is.
    ctc: Option<E>,
    /// Its entry in `Func::locvars` (none for a constant).
    locvar: Option<usize>,
}

struct BlockInfo {
    /// Active locals when the block started.
    nactive: usize,
    first_label: usize,
    first_goto: usize,
    is_loop: bool,
    /// A local of this block is captured by a closure.
    has_upval: bool,
    has_tbc: bool,
    /// Jumps out of the loop, to patch at its end, each with the locals
    /// active where it stands (fewer as it leaves inner blocks).
    breaks: Vec<(usize, usize)>,
    /// A break leaves variables to close: the loop's end closes them, as
    /// C Lua's "break" label does.
    break_close: bool,
}

struct LabelInfo {
    name: Name,
    pc: usize,
    nactive: usize,
    line: u32,
}

struct GotoInfo {
    name: Name,
    pc: usize,
    line: u32,
    nactive: usize,
    /// Leaves the scope of a local, so the label must close upvalues.
    close: bool,
}

struct Func {
    code: Vec<Op>,
    lines: Vec<u32>,
    consts: Vec<Value>,
    const_map: HashMap<ConstKey, u32>,
    protos: Vec<Rc<Proto>>,
    upvals: Vec<UpvalDesc>,
    names: Vec<OperandName>,
    nparams: u8,
    vararg: bool,
    line_defined: u32,
    actives: Vec<Local>,
    /// A local of it is captured, or to be closed: its returns close
    /// (`Op::Return`'s `close`).
    needs_close: bool,
    /// What `Proto::locvars` will hold.
    locvars: Vec<LocVar>,
    blocks: Vec<BlockInfo>,
    free_reg: u32,
    max_stack: u32,
    labels: Vec<LabelInfo>,
    /// Gotos without their label yet, in the order they appear; a `break`
    /// outside a loop is one too, which no label matches.
    gotos: Vec<GotoInfo>,
    /// Where an error about a goto left at the end is reported.
    close_line: u32,
    /// The pc a jump target was last set to, so a following jump is not
    /// merged into what comes before it.
    last_target: usize,
}

impl Func {
    fn new(line_defined: u32, vararg: bool) -> Self {
        Func {
            code: Vec::new(),
            lines: Vec::new(),
            consts: Vec::new(),
            const_map: HashMap::new(),
            protos: Vec::new(),
            upvals: Vec::new(),
            names: Vec::new(),
            nparams: 0,
            vararg,
            line_defined,
            actives: Vec::new(),
            needs_close: false,
            locvars: Vec::new(),
            blocks: Vec::new(),
            free_reg: 0,
            max_stack: 2,
            labels: Vec::new(),
            gotos: Vec::new(),
            last_target: 0,
            close_line: 0,
        }
    }
}

/// A comparison's operands, as `Compiler::compare_operands` places them.
enum Cmp {
    /// `RK[a] op RK[b]`, `op` one of `==`, `~=`, `<`, `<=`.
    Rk(u16, u16, BinOp),
    /// `R[a] op i`, any of the six.
    Imm(u8, i32, BinOp),
}

impl Cmp {
    /// Both as RK, `>` and `>=` turned around.
    fn rk(l: u16, r: u16, op: BinOp) -> Cmp {
        match op {
            BinOp::Gt => Cmp::Rk(r, l, BinOp::Lt),
            BinOp::Ge => Cmp::Rk(r, l, BinOp::Le),
            other => Cmp::Rk(l, r, other),
        }
    }
}

/// An expression compiled as far as it can be without choosing where its
/// value goes.
#[derive(Clone, Debug)]
enum E {
    Nil,
    True,
    False,
    Int(i64),
    Float(f64),
    Str(Rc<[u8]>),
    /// In the register of a local.
    Local(u8),
    /// In a temporary register.
    Reg(u8),
    Upval(u8),
    /// `Up[up][K[k]]`.
    IndexUp {
        up: u8,
        k: u16,
    },
    /// `R[t][RK[key]]`.
    Index {
        t: u8,
        key: u16,
    },
    /// The result of the call at this pc, in its base register.
    Call(usize),
    /// The `...` at this pc.
    Vararg(usize),
    /// The jump at this pc, after a comparison: taken when it is true.
    Jmp(usize),
    /// `not R[r]`, emitted only where a value is wanted, at the line of
    /// the `not`; a condition tests `R[r]` the other way round.
    Not(u8, u32),
}

#[derive(Clone, Debug)]
struct Exp {
    e: E,
    /// What the value is called in the source.
    info: Option<VarInfo>,
    /// For an indexed variable: what the table is called.
    tinfo: Option<VarInfo>,
    /// The jumps taken when the expression is true (`t`) and when it is
    /// false (`f`), not aimed yet: each list is threaded through its
    /// `Jmp`s' offsets, `NO_JUMP` when empty (see `join`).
    t: u32,
    f: u32,
}

impl Exp {
    fn new(e: E) -> Self {
        Exp {
            e,
            info: None,
            tinfo: None,
            t: NO_JUMP,
            f: NO_JUMP,
        }
    }
    fn named(e: E, info: VarInfo) -> Self {
        Exp {
            info: Some(info),
            ..Exp::new(e)
        }
    }
    /// Whether its value is still to be settled by jumps.
    fn has_jumps(&self) -> bool {
        self.t != NO_JUMP || self.f != NO_JUMP || matches!(self.e, E::Jmp(_))
    }
}

enum Var {
    Local(u8),
    Upval(u8),
    /// A compile-time constant, from this function or an enclosing one.
    Const(E),
}

struct Compiler<'h> {
    funcs: Vec<Func>,
    /// Functions done with, their buffers emptied (`finish`): the next
    /// to begin takes them with the room they grew to (`Parser::body`).
    spare: Vec<Func>,
    heap: &'h mut Heap,
    /// What the functions share, their names set at the end (`compile`).
    chunk: Rc<Chunk>,
    /// The names the functions refer to so far, and where each is, by
    /// its hash under the heap's seed (see `intern`).
    names: Names,
    name_index: HashMap<u64, u32, KeyIsHash>,
    guard: StackGuard,
    line: u32,
    /// Long strings already made constants in this chunk: one object for
    /// all its functions, as in C Lua.
    long_strings: std::collections::HashMap<Rc<[u8]>, crate::value::StrRef>,
    /// An `and` or `or` decided by a constant made the value: C Lua's
    /// would still have jumps, so it is no compile-time constant, even
    /// folded into one. Cleared at the start of each expression of a list.
    had_jumps: bool,
    /// Bytes charged for the functions being compiled, as their vectors
    /// grew: given back at the end, when the finished tree is charged.
    charged: usize,
    /// A charge failed: the parser stops at the next token.
    out_of_memory: bool,
}

/// Pushes `x` onto `v`: the bytes its room grew by.
fn push<T>(v: &mut Vec<T>, x: T) -> usize {
    let before = v.capacity();
    v.push(x);
    (v.capacity() - before) * size_of::<T>()
}

fn is_multi(e: &E) -> bool {
    matches!(e, E::Call(_) | E::Vararg(_))
}

impl Compiler<'_> {
    // ---- basics ----

    fn f(&mut self) -> &mut Func {
        let last = self.funcs.len() - 1;
        &mut self.funcs[last]
    }

    fn fr(&self) -> &Func {
        &self.funcs[self.funcs.len() - 1]
    }

    fn error(&self, message: impl Into<String>) -> CompileError {
        let message = message.into();
        crate::cov::hit_message(&message);
        CompileError::Syntax(SyntaxError {
            line: self.line,
            message,
            near: None,
        })
    }

    fn where_(&self) -> String {
        match self.fr().line_defined {
            0 => "main function".into(),
            line => format!("function at line {line}"),
        }
    }

    /// Counts `bytes` the functions being compiled grew by. Past the
    /// limit the parser fails at the next token, as `emit` cannot fail.
    fn charge(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        match self.heap.mem.charge(bytes) {
            Ok(()) => self.charged += bytes,
            Err(_) => self.out_of_memory = true,
        }
    }

    fn emit(&mut self, op: Op) -> usize {
        crate::cov::hit_op(&op);
        let line = self.line;
        let f = self.f();
        let grown = push(&mut f.code, op) + push(&mut f.lines, line);
        let pc = f.code.len() - 1;
        self.charge(grown);
        pc
    }

    fn pc(&self) -> usize {
        self.fr().code.len()
    }

    /// Marks the current pc as a jump target and returns it.
    fn label_here(&mut self) -> usize {
        let pc = self.pc();
        self.f().last_target = pc;
        pc
    }

    fn name(&mut self, pc: usize, slot: u8, info: &Option<VarInfo>) {
        if let Some((kind, name)) = info {
            let named = OperandName {
                pc: pc as u32,
                name: self.intern(name),
                slot,
                kind: *kind,
            };
            let grown = push(&mut self.f().names, named);
            self.charge(grown);
        }
    }

    /// Where `name` is among the chunk's names, put there when first met.
    /// A name whose hash another one has takes the next hash free.
    fn intern(&mut self, name: &[u8]) -> u32 {
        let mut h = hash_bytes(self.heap.seed, name);
        while let Some(&at) = self.name_index.get(&h) {
            if self.names.get(at) == name {
                return at;
            }
            h = h.wrapping_add(1);
        }
        let bytes = &mut self.names.bytes;
        let (at, before) = (bytes.len() as u32, bytes.capacity());
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend_from_slice(name);
        let grown = bytes.capacity() - before;
        self.name_index.insert(h, at);
        self.charge(grown + NAME_ENTRY);
        at
    }

    fn jump(&mut self) -> usize {
        self.emit(Op::Jmp { off: 0 })
    }

    /// Points the jump at `pc` to `target`.
    fn patch(&mut self, pc: usize, target: usize) {
        let off = target as i64 - (pc as i64 + 1);
        let f = self.f();
        if let Some(Op::Jmp { off: o }) = f.code.get_mut(pc) {
            *o = off as i32;
        }
    }

    fn patch_here(&mut self, jumps: &[usize]) {
        let here = self.label_here();
        for &j in jumps {
            self.patch(j, here);
        }
    }

    // ---- jump lists ----

    /// A jump not aimed yet: a list of one. Its offset -1, a jump to
    /// itself, which no aimed jump is, ends a list.
    fn pending_jump(&mut self) -> u32 {
        self.emit(Op::Jmp { off: -1 }) as u32
    }

    /// The jump after `jump` in its list.
    fn next_jump(&self, jump: u32) -> u32 {
        match self.fr().code.get(jump as usize) {
            Some(Op::Jmp { off }) if *off != -1 => (i64::from(jump) + 1 + i64::from(*off)) as u32,
            _ => NO_JUMP,
        }
    }

    /// Appends the list `other` to `list`.
    fn join(&mut self, list: &mut u32, other: u32) {
        if other == NO_JUMP {
            return;
        }
        if *list == NO_JUMP {
            *list = other;
            return;
        }
        let mut last = *list;
        while self.next_jump(last) != NO_JUMP {
            last = self.next_jump(last);
        }
        self.patch(last as usize, other as usize);
    }

    /// The comparison or test that decides the jump at `jump`.
    fn control(&mut self, jump: u32) -> Option<&mut Op> {
        let pc = (jump as usize).checked_sub(1)?;
        self.f().code.get_mut(pc)
    }

    /// Whether a jump of `list` carries no value: one no `TestSet` decides.
    fn needs_pad(&mut self, mut list: u32) -> bool {
        while list != NO_JUMP {
            if !matches!(self.control(list), Some(Op::TestSet { .. })) {
                return true;
            }
            list = self.next_jump(list);
        }
        false
    }

    /// Aims each jump of `list`: one a `TestSet` decides at `with_value`,
    /// its value put in `reg` (with no register, or its own operand's, the
    /// `TestSet` becomes a `Test`); any other at `target`.
    fn patch_list(&mut self, mut list: u32, target: usize, reg: Option<u8>, with_value: usize) {
        while list != NO_JUMP {
            let next = self.next_jump(list);
            let mut aim = target;
            if let Some(op) = self.control(list) {
                if let Op::TestSet { b, k, .. } = *op {
                    aim = with_value;
                    *op = match reg {
                        Some(a) if a != b => Op::TestSet { a, b, k },
                        _ => Op::Test { a: b, k },
                    };
                }
            }
            self.patch(list as usize, aim);
            list = next;
        }
    }

    /// The registers the active locals use (C Lua's `luaY_nvarstack`).
    fn nactive(&self) -> u32 {
        self.level(self.fr().actives.len())
    }

    /// The registers the first `nvar` active locals use (C Lua's
    /// `reglevel`): compile-time constants take none.
    fn level(&self, nvar: usize) -> u32 {
        nvar.checked_sub(1)
            .and_then(|i| self.fr().actives.get(i))
            .map_or(0, |l| l.level)
    }

    fn reserve(&mut self, n: u32) -> R<u8> {
        let first = self.fr().free_reg;
        let after = first + n;
        // As C Lua: a frame holds one register fewer than the limit.
        if after >= MAX_REGS {
            return Err(self.error("function or expression needs too many registers"));
        }
        let f = self.f();
        f.free_reg = after;
        f.max_stack = f.max_stack.max(after);
        Ok(first as u8)
    }

    fn free_reg(&mut self, r: u8) {
        let line = self.line;
        let nactive = self.nactive();
        let f = self.f();
        if u32::from(r) >= nactive && f.free_reg > 0 {
            f.free_reg -= 1;
            debug_assert_eq!(
                u32::from(r),
                f.free_reg,
                "registers freed out of order, at line {}",
                line
            );
        }
    }

    fn free_exp(&mut self, e: &E) {
        if let E::Reg(r) | E::Not(r, _) = e {
            self.free_reg(*r);
        }
    }

    /// Frees two operands, the higher register first.
    fn free_exps(&mut self, a: &E, b: &E) {
        let ra = if let E::Reg(r) = a { Some(*r) } else { None };
        let rb = if let E::Reg(r) = b { Some(*r) } else { None };
        match (ra, rb) {
            (Some(x), Some(y)) => {
                self.free_reg(x.max(y));
                self.free_reg(x.min(y));
            }
            (Some(x), None) | (None, Some(x)) => self.free_reg(x),
            (None, None) => {}
        }
    }

    fn free_rk(&mut self, rk: u16) {
        if rk < RK_CONST {
            self.free_reg(rk as u8);
        }
    }

    fn free_rks(&mut self, a: u16, b: u16) {
        let ra = (a < RK_CONST).then_some(a as u8);
        let rb = (b < RK_CONST).then_some(b as u8);
        self.free_exps(&ra.map_or(E::Nil, E::Reg), &rb.map_or(E::Nil, E::Reg));
    }

    // ---- constants ----

    fn constant(&mut self, key: ConstKey) -> R<u32> {
        if let Some(&k) = self.fr().const_map.get(&key) {
            return Ok(k);
        }
        let value = match &key {
            ConstKey::Int(i) => Value::Int(*i),
            ConstKey::Float(bits) => Value::Float(f64::from_bits(*bits)),
            ConstKey::Str(s) if s.len() <= crate::heap::SHORT_STRING => {
                Value::Str(self.heap.new_str(s)?)
            }
            ConstKey::Str(s) => match self.long_strings.get(s) {
                Some(&r) => Value::Str(r),
                None => {
                    let r = self.heap.new_str(s)?;
                    self.long_strings.insert(s.clone(), r);
                    Value::Str(r)
                }
            },
        };
        let f = self.f();
        let k = f.consts.len() as u32;
        let room = f.const_map.capacity();
        let grown = push(&mut f.consts, value);
        f.const_map.insert(key, k);
        let grown = grown + (f.const_map.capacity() - room) * CONST_ENTRY;
        self.charge(grown);
        Ok(k)
    }

    fn str_const(&mut self, s: &Rc<[u8]>) -> R<u32> {
        self.constant(ConstKey::Str(s.clone()))
    }

    // ---- variables ----

    fn find_var(&mut self, level: usize, name: &[u8]) -> R<Option<Var>> {
        let current = level == self.funcs.len() - 1;
        let names = &self.names;
        let f = &mut self.funcs[level];
        if let Some(i) = f.actives.iter().rposition(|l| &*l.name == name) {
            if let Some(k) = &f.actives[i].ctc {
                return Ok(Some(Var::Const(k.clone())));
            }
            if !current {
                // Captured from an inner function: its block must close it.
                if let Some(b) = f.blocks.iter_mut().rev().find(|b| b.nactive <= i) {
                    b.has_upval = true;
                }
                f.needs_close = true;
            }
            return Ok(Some(Var::Local((f.actives[i].level - 1) as u8)));
        }
        if let Some(i) = f.upvals.iter().position(|u| names.get(u.name) == name) {
            return Ok(Some(Var::Upval(i as u8)));
        }
        if level == 0 {
            return Ok(None);
        }
        let (in_stack, idx) = match self.find_var(level - 1, name)? {
            None => return Ok(None),
            // A constant needs no upvalue: the value is used.
            Some(Var::Const(k)) => return Ok(Some(Var::Const(k))),
            Some(Var::Local(r)) => (true, r),
            Some(Var::Upval(u)) => (false, u),
        };
        let name = self.intern(name);
        let f = &mut self.funcs[level];
        if f.upvals.len() >= MAX_UPVALS {
            let where_ = if f.line_defined == 0 {
                "main function".to_string()
            } else {
                format!("function at line {}", f.line_defined)
            };
            return Err(self.error(format!(
                "too many upvalues (limit is {MAX_UPVALS}) in {where_}"
            )));
        }
        let desc = UpvalDesc {
            in_stack,
            idx,
            name,
        };
        let grown = push(&mut f.upvals, desc);
        let u = (f.upvals.len() - 1) as u8;
        self.charge(grown);
        Ok(Some(Var::Upval(u)))
    }

    fn single_var(&mut self, name: &Name) -> R<Exp> {
        let level = self.funcs.len() - 1;
        match self.find_var(level, name)? {
            Some(Var::Local(r)) => Ok(Exp::named(E::Local(r), (NameKind::Local, name.clone()))),
            Some(Var::Upval(u)) => Ok(Exp::named(E::Upval(u), (NameKind::Upvalue, name.clone()))),
            Some(Var::Const(k)) => Ok(ctc_exp(k)),
            None => {
                // A global: _ENV.name.
                let env_name: Name = Rc::from(&b"_ENV"[..]);
                let env = match self.find_var(level, b"_ENV")? {
                    Some(Var::Local(r)) => Exp::named(E::Local(r), (NameKind::Local, env_name)),
                    Some(Var::Upval(u)) => Exp::named(E::Upval(u), (NameKind::Upvalue, env_name)),
                    Some(Var::Const(k)) => ctc_exp(k),
                    None => return Err(self.error("no _ENV")),
                };
                let key = Exp::new(E::Str(name.clone()));
                let mut e = self.index(env, key)?;
                e.info = Some((NameKind::Global, name.clone()));
                Ok(e)
            }
        }
    }

    /// `t[key]` as an expression not yet loaded.
    /// `exp` in a register, its names kept.
    fn put_any_named(&mut self, exp: Exp) -> R<Exp> {
        let info = exp.info.clone();
        let local = matches!(exp.e, E::Local(_)) && !exp.has_jumps();
        let r = self.put_any(exp)?;
        let e = if local { E::Local(r) } else { E::Reg(r) };
        Ok(Exp {
            info,
            ..Exp::new(e)
        })
    }

    fn index(&mut self, t: Exp, key: Exp) -> R<Exp> {
        let field = if let E::Str(s) = &key.e {
            Some(s.clone())
        } else {
            None
        };
        let tinfo = t.info.clone();
        // The name C Lua 5.4.7 gives the value in messages: the key when it
        // is a constant string; "integer index" for an integer constant it
        // puts in the instruction (0 to 255); "?" for any other key.
        // Indexing a variable named `_ENV` reads a global, by C Lua's name.
        let env = matches!(
            &t.info,
            Some((NameKind::Local | NameKind::Upvalue, n)) if &**n == b"_ENV"
        );
        let info = Some(match (&field, &key.e) {
            (Some(s), _) if env => (NameKind::Global, s.clone()),
            (Some(s), _) => (NameKind::Field, s.clone()),
            (None, E::Int(i)) if (0..=255).contains(i) => {
                (NameKind::Field, Rc::from(&b"integer index"[..]))
            }
            (None, _) if env => (NameKind::Global, Rc::from(&b"?"[..])),
            (None, _) => (NameKind::Field, Rc::from(&b"?"[..])),
        });
        if let (E::Upval(up), Some(s)) = (&t.e, &field) {
            let k = self.str_const(s)?;
            if k <= u32::from(u16::MAX) {
                return Ok(Exp {
                    info,
                    tinfo,
                    ..Exp::new(E::IndexUp {
                        up: *up,
                        k: k as u16,
                    })
                });
            }
        }
        let treg = self.put_any(t)?;
        let key_rk = self.put_rk(key)?;
        Ok(Exp {
            info,
            tinfo,
            ..Exp::new(E::Index {
                t: treg,
                key: key_rk,
            })
        })
    }

    // ---- loading expressions into registers ----

    /// Turns a variable into a value in a register (or keeps a local's).
    fn discharge(&mut self, exp: Exp) -> R<Exp> {
        let Exp {
            e,
            info,
            tinfo,
            t,
            f,
        } = exp;
        let e = match e {
            E::Upval(up) => {
                let a = self.reserve(1)?;
                self.emit(Op::GetUpval { a, up });
                E::Reg(a)
            }
            E::IndexUp { up, k } => {
                let a = self.reserve(1)?;
                let pc = self.emit(Op::GetTabUp { a, up, k });
                self.name(pc, 0, &tinfo);
                E::Reg(a)
            }
            E::Index { t, key } => {
                self.free_rks(key, u16::from(t));
                let a = self.reserve(1)?;
                let pc = self.emit(Op::GetTable { a, t, key });
                self.name(pc, 0, &tinfo);
                E::Reg(a)
            }
            E::Call(pc) => {
                let f = self.f();
                if let Some(Op::Call { a, .. }) = f.code.get(pc) {
                    E::Reg(*a)
                } else {
                    E::Nil
                }
            }
            E::Vararg(pc) => {
                let a = self.reserve(1)?;
                if let Some(Op::Vararg { a: va, n }) = self.f().code.get_mut(pc) {
                    *va = a;
                    *n = 2;
                }
                E::Reg(a)
            }
            other => other,
        };
        Ok(Exp {
            info,
            t,
            f,
            ..Exp::new(e)
        })
    }

    /// Puts the value of `exp` into register `reg`.
    fn put_in(&mut self, exp: Exp, reg: u8) -> R<()> {
        let exp = self.discharge(exp)?;
        let (mut t, f) = (exp.t, exp.f);
        let comparison = matches!(exp.e, E::Jmp(_));
        match exp.e {
            E::Nil => {
                self.load_nil(reg, 1);
            }
            E::True => {
                self.emit(Op::LoadBool { a: reg, b: true });
            }
            E::False => {
                self.emit(Op::LoadBool { a: reg, b: false });
            }
            E::Int(i) => {
                if let Ok(i) = i32::try_from(i) {
                    self.emit(Op::LoadInt { a: reg, i });
                } else {
                    let k = self.constant(ConstKey::Int(i))?;
                    self.emit(Op::LoadK { a: reg, k });
                }
            }
            E::Float(x) => {
                let k = self.constant(ConstKey::Float(x.to_bits()))?;
                self.emit(Op::LoadK { a: reg, k });
            }
            E::Str(s) => {
                let k = self.str_const(&s)?;
                self.emit(Op::LoadK { a: reg, k });
            }
            E::Local(r) | E::Reg(r) => {
                if r != reg {
                    self.emit(Op::Move { a: reg, b: r });
                }
            }
            E::Not(r, line) => {
                let saved = std::mem::replace(&mut self.line, line);
                self.emit(Op::Unary {
                    op: UnaryOp::Not,
                    a: reg,
                    b: r,
                });
                self.line = saved;
            }
            E::Upval(_) | E::IndexUp { .. } | E::Index { .. } | E::Call(_) | E::Vararg(_) => {}
            E::Jmp(pc) => self.join(&mut t, pc as u32),
        }
        if t == NO_JUMP && f == NO_JUMP {
            return Ok(());
        }
        // The jumps land with the values they carry (C Lua's `exp2reg`):
        // one after a `TestSet` at the end, its value put in `reg`; any
        // other on false or true loaded into `reg`, which the value put
        // there just now jumps over. A comparison falls through to false.
        let (mut on_false, mut on_true, mut over) = (None, None, NO_JUMP);
        let (pad_false, pad_true) = (comparison || self.needs_pad(f), self.needs_pad(t));
        if (pad_false || pad_true) && !comparison {
            over = self.pending_jump();
        }
        if pad_false {
            on_false = Some(self.label_here());
            self.emit(Op::LoadBool { a: reg, b: false });
        }
        if pad_false && pad_true {
            let skip = self.pending_jump();
            self.join(&mut over, skip);
        }
        if pad_true {
            on_true = Some(self.label_here());
            self.emit(Op::LoadBool { a: reg, b: true });
        }
        let end = self.label_here();
        self.patch_list(f, on_false.unwrap_or(end), Some(reg), end);
        self.patch_list(t, on_true.unwrap_or(end), Some(reg), end);
        self.patch_list(over, end, None, end);
        Ok(())
    }

    /// Makes the last instruction, which put a value in temporary `from`,
    /// put it in `to`, if it is one whose result C Lua can place anywhere
    /// (its `VRELOC`: a load, arithmetic, a unary operator, one vararg)
    /// and nothing jumps to after it. It reads its operands first.
    fn retarget_last(&mut self, from: u8, to: u8) -> bool {
        let pc = self.pc();
        if pc == 0 || self.fr().last_target == pc {
            return false;
        }
        let Some(op) = self.f().code.last_mut() else {
            return false;
        };
        let a = match op {
            Op::GetUpval { a, .. }
            | Op::GetTabUp { a, .. }
            | Op::GetTable { a, .. }
            | Op::Add { a, .. }
            | Op::Sub { a, .. }
            | Op::Mul { a, .. }
            | Op::Div { a, .. }
            | Op::Mod { a, .. }
            | Op::IDiv { a, .. }
            | Op::AddK { a, .. }
            | Op::SubK { a, .. }
            | Op::MulK { a, .. }
            | Op::DivK { a, .. }
            | Op::ModK { a, .. }
            | Op::IDivK { a, .. }
            | Op::AddI { a, .. }
            | Op::SubI { a, .. }
            | Op::BAnd { a, .. }
            | Op::BOr { a, .. }
            | Op::BXor { a, .. }
            | Op::Shl { a, .. }
            | Op::Shr { a, .. }
            | Op::BAndK { a, .. }
            | Op::BOrK { a, .. }
            | Op::BXorK { a, .. }
            | Op::ShlK { a, .. }
            | Op::ShrK { a, .. }
            | Op::Arith { a, .. }
            | Op::ArithK { a, .. }
            | Op::Unary { a, .. }
            | Op::Vararg { a, n: 2 } => a,
            _ => return false,
        };
        if *a != from {
            return false;
        }
        *a = to;
        true
    }

    /// `LoadNil`, merged with a `LoadNil` just before it when they touch.
    fn load_nil(&mut self, from: u8, n: u32) {
        let pc = self.pc();
        if pc > 0 && self.fr().last_target != pc {
            if let Some(Op::LoadNil { a, n: m }) = self.f().code.last_mut() {
                let (start, end) = (u32::from(*a), u32::from(*a) + u32::from(*m));
                if start <= u32::from(from) && u32::from(from) <= end + 1 {
                    let new_end = end.max(u32::from(from) + n - 1);
                    *m = (new_end - start) as u8;
                    return;
                }
            }
        }
        self.emit(Op::LoadNil {
            a: from,
            n: (n - 1) as u8,
        });
    }

    fn put_next(&mut self, exp: Exp) -> R<u8> {
        let exp = self.discharge(exp)?;
        self.free_exp(&exp.e);
        let r = self.reserve(1)?;
        self.put_in(exp, r)?;
        Ok(r)
    }

    fn put_any(&mut self, exp: Exp) -> R<u8> {
        let exp = self.discharge(exp)?;
        match exp.e {
            E::Local(r) | E::Reg(r) if !exp.has_jumps() => Ok(r),
            // A value in a temporary with jumps: they land there too.
            E::Reg(r) => {
                self.put_in(exp, r)?;
                Ok(r)
            }
            _ => self.put_next(exp),
        }
    }

    fn put_rk(&mut self, exp: Exp) -> R<u16> {
        let key = match &exp.e {
            _ if exp.has_jumps() => None,
            E::Int(i) => Some(ConstKey::Int(*i)),
            E::Float(x) => Some(ConstKey::Float(x.to_bits())),
            E::Str(s) => Some(ConstKey::Str(s.clone())),
            _ => None,
        };
        if let Some(key) = key {
            let k = self.constant(key)?;
            if (k as usize) < MAX_RK_CONST {
                return Ok(RK_CONST + k as u16);
            }
        }
        Ok(u16::from(self.put_any(exp)?))
    }

    /// Fixes how many results a call or `...` gives: `n`, or all for -1.
    fn set_returns(&mut self, exp: &Exp, n: i32) -> R<()> {
        match exp.e {
            E::Call(pc) => {
                if let Some(Op::Call { c, .. }) = self.f().code.get_mut(pc) {
                    *c = (n + 1) as u8;
                }
            }
            E::Vararg(pc) => {
                let a = self.reserve(1)?;
                if let Some(Op::Vararg { a: va, n: vn }) = self.f().code.get_mut(pc) {
                    *va = a;
                    *vn = (n + 1) as u8;
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ---- blocks and scopes ----

    fn open_block(&mut self, is_loop: bool) {
        let f = self.f();
        let info = BlockInfo {
            nactive: f.actives.len(),
            first_label: f.labels.len(),
            first_goto: f.gotos.len(),
            is_loop,
            has_upval: false,
            has_tbc: false,
            breaks: Vec::new(),
            break_close: false,
        };
        f.blocks.push(info);
    }

    /// Ends the innermost block: its locals go out of scope, its gotos
    /// move out, and a loop's breaks land here.
    fn close_block(&mut self) -> R<()> {
        let Some(block) = self.f().blocks.pop() else {
            return Ok(());
        };
        let has_enclosing = !self.fr().blocks.is_empty();
        // The block's locals end here, before its `Close` (C Lua's
        // `removevars`); a function's own end after its last `Return`
        // (see `finish`).
        if has_enclosing {
            let f = self.f();
            let pc = f.code.len() as u32;
            for i in f.actives[block.nactive.min(f.actives.len())..]
                .iter()
                .filter_map(|l| l.locvar)
            {
                if let Some(v) = f.locvars.get_mut(i) {
                    v.end_pc = pc;
                }
            }
        }
        // Breaks land here, before the block closes what it holds.
        if block.is_loop {
            let breaks: Vec<usize> = block.breaks.iter().map(|&(pc, _)| pc).collect();
            self.patch_here(&breaks);
        }
        let level = self.level(block.nactive);
        if (block.has_upval || block.has_tbc || block.break_close) && has_enclosing {
            self.emit(Op::Close { a: level as u8 });
        }
        // Pending gotos now leave this block's locals, and so do the
        // enclosing loop's breaks from inside it. As C Lua's
        // `movegotosout` (a break is a goto there): a jump that leaves a
        // register of the block closes if the block holds a captured or
        // to-be-closed variable by its end, even one declared after the
        // jump; a constant has no register.
        let holds = block.has_upval || block.has_tbc;
        for i in block.first_goto..self.fr().gotos.len() {
            let n = self.fr().gotos[i].nactive;
            if n > block.nactive {
                let leaves = self.level(n) > level;
                let g = &mut self.f().gotos[i];
                g.close |= leaves && holds;
                g.nactive = block.nactive;
            }
        }
        if let Some(li) = self.fr().blocks.iter().rposition(|b| b.is_loop) {
            for i in 0..self.fr().blocks[li].breaks.len() {
                let n = self.fr().blocks[li].breaks[i].1;
                if n > block.nactive {
                    let leaves = self.level(n) > level;
                    let l = &mut self.f().blocks[li];
                    l.break_close |= leaves && holds;
                    l.breaks[i].1 = block.nactive;
                }
            }
        }
        let f = self.f();
        f.actives.truncate(block.nactive);
        f.free_reg = level;
        f.labels.truncate(block.first_label);
        if self.fr().blocks.is_empty() {
            // The end of the function: no goto may be left. As C Lua, the
            // first one is reported, from where the function closes.
            if let Some(g) = self.fr().gotos.first() {
                let msg = if &*g.name == b"break" {
                    format!("break outside loop at line {}", g.line)
                } else {
                    format!(
                        "no visible label '{}' for <goto> at line {}",
                        String::from_utf8_lossy(&g.name),
                        g.line
                    )
                };
                self.line = self.fr().close_line;
                return Err(self.error(msg));
            }
        }
        Ok(())
    }

    fn add_local(&mut self, name: Name, attrib: Attrib) {
        let level = self.nactive() + 1;
        let var = LocVar {
            name: self.intern(&name),
            start_pc: self.pc() as u32,
            end_pc: u32::MAX,
        };
        let f = self.f();
        let locvar = f.locvars.len();
        let grown = push(&mut f.locvars, var);
        f.actives.push(Local {
            name,
            attrib,
            level,
            ctc: None,
            locvar: Some(locvar),
        });
        self.charge(grown);
    }

    /// A `<const>` local whose value `k` is known now: no register.
    fn add_ctc(&mut self, name: Name, k: E) {
        let level = self.nactive();
        self.f().actives.push(Local {
            name,
            attrib: Attrib::Const,
            level,
            ctc: Some(k),
            locvar: None,
        });
    }

    // ---- statements ----

    /// The local `name` in register `r` is closed when it goes out of
    /// scope.
    fn tbc(&mut self, r: u8, name: Name) {
        self.f().needs_close = true;
        if let Some(b) = self.f().blocks.last_mut() {
            b.has_tbc = true;
        }
        let pc = self.emit(Op::Tbc { a: r });
        // For "variable 'x' got a non-closable value".
        self.name(pc, 0, &Some((NameKind::Local, name)));
    }

    fn const_error(&self, name: &[u8]) -> CompileError {
        self.error(format!(
            "attempt to assign to const variable '{}'",
            String::from_utf8_lossy(name)
        ))
    }

    fn check_assignable(&mut self, t: &Exp) -> R<()> {
        if let E::Local(r) = t.e {
            let local = self
                .fr()
                .actives
                .iter()
                .find(|l| l.ctc.is_none() && l.level == u32::from(r) + 1);
            if let Some(local) = local.filter(|l| l.attrib != Attrib::None) {
                return Err(self.const_error(&local.name));
            }
        }
        if let E::Upval(u) = t.e {
            // An upvalue that is a const local of an enclosing function.
            let name = self.names.get(self.fr().upvals[u as usize].name);
            if self.is_const_upval(name) {
                return Err(self.const_error(name));
            }
        }
        Ok(())
    }

    fn is_const_upval(&self, name: &[u8]) -> bool {
        for f in self.funcs.iter().rev().skip(1) {
            if let Some(l) = f.actives.iter().rev().find(|l| &*l.name == name) {
                return l.attrib != Attrib::None;
            }
            if f.upvals.iter().any(|u| self.names.get(u.name) == name) {
                continue;
            }
        }
        false
    }

    fn check_conflict(&mut self, lhs: &mut [Exp], local: u8) -> R<()> {
        let mut conflict = false;
        for e in lhs.iter() {
            if let E::Index { t, key } = e.e {
                if t == local || key == u16::from(local) {
                    conflict = true;
                }
            }
        }
        if conflict {
            let copy = self.reserve(1)?;
            self.emit(Op::Move { a: copy, b: local });
            for e in lhs.iter_mut() {
                if let E::Index { t, key } = &mut e.e {
                    if *t == local {
                        *t = copy;
                    }
                    if *key == u16::from(local) {
                        *key = u16::from(copy);
                    }
                }
            }
        }
        Ok(())
    }

    /// As `check_conflict`, for an upvalue: earlier targets that index it
    /// by a constant name read it only when they are stored to, after it
    /// is assigned, so they index a copy of it taken now. (An upvalue used
    /// as a table with any other key, or as a key, is in a register
    /// already.)
    fn check_conflict_up(&mut self, lhs: &mut [Exp], up: u8) -> R<()> {
        if !lhs
            .iter()
            .any(|e| matches!(e.e, E::IndexUp { up: u, .. } if u == up))
        {
            return Ok(());
        }
        let copy = self.reserve(1)?;
        self.emit(Op::GetUpval { a: copy, up });
        for e in lhs.iter_mut() {
            if let E::IndexUp { up: u, k } = e.e {
                if u == up {
                    let key = if (k as usize) < MAX_RK_CONST {
                        RK_CONST + k
                    } else {
                        let r = self.reserve(1)?;
                        self.emit(Op::LoadK {
                            a: r,
                            k: u32::from(k),
                        });
                        u16::from(r)
                    };
                    e.e = E::Index { t: copy, key };
                }
            }
        }
        Ok(())
    }

    /// Stores `value` into the variable `target` and frees what both use.
    fn store(&mut self, target: Exp, value: Exp) -> R<()> {
        match target.e {
            E::Local(r) => {
                let mut value = self.discharge(value)?;
                self.free_exp(&value.e);
                // A value just made in a temporary is made in the local
                // instead, as C Lua does (no `Move`); jumps that carry a
                // value put theirs there too.
                if let E::Reg(t) = value.e {
                    if self.retarget_last(t, r) {
                        value.e = E::Reg(r);
                    }
                }
                self.put_in(value, r)?;
            }
            E::Upval(up) => {
                let r = self.put_any(value)?;
                self.emit(Op::SetUpval { a: r, up });
                self.free_exp(&E::Reg(r));
            }
            E::IndexUp { up, k } => {
                let v = self.put_rk(value)?;
                let pc = self.emit(Op::SetTabUp { up, k, v });
                self.name(pc, 0, &target.tinfo);
                self.free_rk(v);
            }
            E::Index { t, key } => {
                // Only the value is freed: the table's and key's registers
                // may sit below other targets' values (`a[i], a[j] = x, y`)
                // and are freed when the statement ends.
                let v = self.put_rk(value)?;
                let pc = self.emit(Op::SetTable { t, key, v });
                self.name(pc, 0, &target.tinfo);
                self.free_rk(v);
            }
            _ => return Err(self.error("syntax error")),
        }
        Ok(())
    }

    /// `jumps` leave the innermost loop, as breaks from here.
    fn add_breaks(&mut self, jumps: Vec<usize>) {
        let Some(loop_idx) = self.fr().blocks.iter().rposition(|b| b.is_loop) else {
            return;
        };
        let n = self.fr().actives.len();
        let b = &mut self.f().blocks[loop_idx];
        b.breaks.extend(jumps.into_iter().map(|j| (j, n)));
    }

    fn break_stat(&mut self) -> R<()> {
        if !self.fr().blocks.iter().any(|b| b.is_loop) {
            // An error when the function closes, unless an earlier goto
            // without a label is reported first.
            let g = GotoInfo {
                name: Rc::from(&b"break"[..]),
                pc: self.f().code.len(),
                line: self.line,
                nactive: self.fr().actives.len(),
                close: false,
            };
            self.f().gotos.push(g);
            return Ok(());
        };
        let j = self.jump();
        self.add_breaks(vec![j]);
        Ok(())
    }

    fn goto_stat(&mut self, label: &Name, line: u32) -> R<()> {
        let nactive = self.fr().actives.len();
        if let Some(l) = self.fr().labels.iter().rev().find(|l| l.name == *label) {
            // A backward jump: close what it leaves (registers, as C Lua;
            // a constant has none).
            let (pc, level) = (l.pc, self.level(l.nactive));
            if self.level(nactive) > level {
                self.emit(Op::Close { a: level as u8 });
            }
            let j = self.jump();
            self.patch(j, pc);
            return Ok(());
        }
        let pc = self.jump();
        self.f().gotos.push(GotoInfo {
            name: label.clone(),
            pc,
            line,
            nactive,
            close: false,
        });
        Ok(())
    }

    /// Makes the label `name` here, `last` in its block, and lands the
    /// pending gotos to it: the level its caller closes if one of them
    /// leaves a captured or to-be-closed variable.
    fn label_stat(&mut self, name: &Name, line: u32, last: bool) -> R<Option<u8>> {
        if let Some(l) = self.fr().labels.iter().find(|l| l.name == *name) {
            let msg = format!(
                "label '{}' already defined on line {}",
                String::from_utf8_lossy(name),
                l.line
            );
            return Err(self.error(msg));
        }
        let block_start = self.fr().blocks.last().map_or(0, |b| b.nactive);
        // A label at the end of its block is outside the scope of the
        // block's locals.
        let nactive = if last {
            block_start
        } else {
            self.fr().actives.len()
        };
        let pc = self.label_here();
        self.f().labels.push(LabelInfo {
            name: name.clone(),
            pc,
            nactive,
            line,
        });
        // Pending gotos of this block (and of inner ones, already moved
        // here) to this label.
        let first_goto = self.fr().blocks.last().map_or(0, |b| b.first_goto);
        let mut needs_close = false;
        let mut i = first_goto;
        while i < self.fr().gotos.len() {
            if self.fr().gotos[i].name == *name {
                let g = self.f().gotos.remove(i);
                if g.nactive < nactive {
                    let local = self.fr().actives[g.nactive].name.clone();
                    let msg = format!(
                        "<goto {}> at line {} jumps into the scope of local '{}'",
                        String::from_utf8_lossy(name),
                        g.line,
                        String::from_utf8_lossy(&local)
                    );
                    return Err(self.error(msg));
                }
                needs_close |= g.close;
                self.patch(g.pc, pc);
            } else {
                i += 1;
            }
        }
        Ok(needs_close.then(|| self.level(nactive) as u8))
    }

    // ---- functions ----

    /// The function begun has its parameters, the locals declared so far:
    /// their registers, and with `...` its preparation.
    fn params_done(&mut self, vararg: bool) -> R<()> {
        let n = self.fr().actives.len() as u32;
        let f = self.f();
        f.nparams = n as u8;
        f.vararg = vararg;
        self.reserve(n)?;
        if vararg {
            self.emit(Op::VarargPrep { n: n as u8 });
        }
        Ok(())
    }

    /// Ends the function begun, its `end` on `end_line` and the token after
    /// on `close_line`: its index among the enclosing function's.
    fn close_function(&mut self, end_line: u32, close_line: u32) -> R<u32> {
        self.line = end_line;
        self.f().close_line = close_line;
        self.close_block()?;
        self.emit(Op::Return {
            a: 0,
            b: 1,
            close: false,
        });
        let Some(func) = self.funcs.pop() else {
            return Err(self.error("no function to close"));
        };
        let proto = self.finish(func, end_line)?;
        let f = self.f();
        let grown = push(&mut f.protos, proto);
        let index = (f.protos.len() - 1) as u32;
        self.charge(grown);
        Ok(index)
    }

    fn finish(&mut self, mut f: Func, last_line: u32) -> R<Rc<Proto>> {
        self.charge(size_of::<Proto>());
        // The libraries' own Lua code (chunk `=[C]`) stands in for C Lua's
        // C functions, whose errors name no variables.
        if &*self.chunk.chunkname == "=[C]" {
            f.names.clear();
        }
        f.names.sort_by_key(|n| (n.pc, n.slot));
        // As C Lua's `luaK_finish`: a jump to a jump goes where that one
        // goes (`finaltarget`, at most 100 of them).
        // And returns: with variables to close, each closes them; without,
        // one result or none has its own instruction (RETURN1, RETURN0).
        let code = &mut f.code;
        for op in code.iter_mut() {
            if let Op::Return { a, b, .. } = *op {
                *op = match (f.needs_close, b) {
                    (true, _) => Op::Return { a, b, close: true },
                    (false, 2) => Op::Return1 { a },
                    (false, 1) => Op::Return0,
                    (false, _) => continue,
                };
            }
        }
        for i in 0..code.len() {
            if let Op::Jmp { off } = code[i] {
                let mut target = i as i64 + 1 + i64::from(off);
                for _ in 0..100 {
                    match usize::try_from(target).ok().and_then(|t| code.get(t)) {
                        Some(Op::Jmp { off }) => target += 1 + i64::from(*off),
                        _ => break,
                    }
                }
                if let Ok(off) = i32::try_from(target - i as i64 - 1) {
                    code[i] = Op::Jmp { off };
                }
            }
        }
        let end = code.len() as u32;
        for v in &mut f.locvars {
            v.end_pc = v.end_pc.min(end);
        }
        // A small function's buffers stay, emptied, for the next to begin
        // (`spare`): copying its items out is cheaper than growing them
        // again. The chunk's and a big function's shrink in place: nothing
        // follows the chunk, and the copy of a big one would double it for
        // a moment, for room few functions use.
        let keep = !self.funcs.is_empty() && f.code.len() <= 256;
        let lines = Lines::new(&f.lines, f.line_defined);
        self.charge(lines.heap_size());
        let p = Proto {
            locvars: self.exact(&mut f.locvars, keep).into_boxed_slice(),
            code: self.exact(&mut f.code, keep),
            lines,
            consts: self.exact(&mut f.consts, keep),
            protos: self.exact(&mut f.protos, keep).into_boxed_slice(),
            upvals: self.exact(&mut f.upvals, keep),
            nparams: f.nparams,
            vararg: f.vararg,
            max_stack: f.max_stack.min(255) as u8,
            chunk: self.chunk.clone(),
            line_defined: f.line_defined,
            last_line,
            names: self.exact(&mut f.names, keep).into_boxed_slice(),
            traced: Cell::new(u32::MAX),
        };
        if keep {
            f.lines.clear();
            f.const_map.clear();
            f.actives.clear();
            f.blocks.clear();
            f.labels.clear();
            f.gotos.clear();
            self.spare.push(f);
        }
        Ok(Rc::new(p))
    }

    /// `v`'s items with no room to spare. With `keep`, a copy, charged:
    /// `v` keeps its room, emptied, for the next function.
    fn exact<T>(&mut self, v: &mut Vec<T>, keep: bool) -> Vec<T> {
        if keep {
            let mut copy = Vec::with_capacity(v.len());
            copy.append(v);
            self.charge(copy.capacity() * size_of::<T>());
            return copy;
        }
        let mut items = std::mem::take(v);
        items.shrink_to_fit();
        items
    }

    // ---- expressions ----

    /// `obj:name`, before its arguments: the method and `obj` in two new
    /// registers, the first returned.
    fn method(&mut self, exp: Exp, name: &Name) -> R<u8> {
        let obj_info = exp.info.clone();
        let obj = self.put_any(exp)?;
        self.free_exp(&E::Reg(obj));
        let base = self.reserve(2)?;
        let key = self.put_rk(Exp::new(E::Str(name.clone())))?;
        let pc = self.emit(Op::Method { a: base, obj, key });
        self.name(pc, 0, &obj_info);
        self.free_rk(key);
        Ok(base)
    }

    /// The call of the function in `base` with `b - 1` arguments after it
    /// (0: up to the top), at `line`, the line of its `(`.
    fn call(&mut self, base: u8, b: u8, info: Option<VarInfo>, line: u32) -> Exp {
        let saved = std::mem::replace(&mut self.line, line);
        let pc = self.emit(Op::Call { a: base, b, c: 2 });
        self.line = saved;
        self.name(pc, 0, &info);
        // The call leaves one register, its base, for its result.
        self.f().free_reg = u32::from(base) + 1;
        Exp::new(E::Call(pc))
    }

    /// A unary operator applied to its operand, once it is read.
    fn unary_op(&mut self, op: UnOp, exp: Exp) -> R<Exp> {
        // Fold what is known now.
        match (op, &exp.e) {
            (UnOp::Neg, E::Int(i)) => return Ok(Exp::new(E::Int(i.wrapping_neg()))),
            // As C Lua, no constant 0.0 or NaN comes of folding: `-0.0`
            // is worked out at run time.
            (UnOp::Neg, E::Float(x)) if *x != 0.0 => return Ok(Exp::new(E::Float(-x))),
            (UnOp::Not, E::Nil | E::False) => return Ok(Exp::new(E::True)),
            (UnOp::Not, E::True | E::Int(_) | E::Float(_) | E::Str(_)) => {
                return Ok(Exp::new(E::False));
            }
            (UnOp::BNot, E::Int(i)) => return Ok(Exp::new(E::Int(!i))),
            (UnOp::BNot, E::Float(x)) if crate::number::float_to_int(*x).is_some() => {
                let i = crate::number::float_to_int(*x).unwrap_or_default();
                return Ok(Exp::new(E::Int(!i)));
            }
            _ => {}
        }
        let info = exp.info.clone();
        let b = self.put_any(exp)?;
        self.free_exp(&E::Reg(b));
        let a = self.reserve(1)?;
        let op = match op {
            UnOp::Neg => UnaryOp::Neg,
            UnOp::Not => UnaryOp::Not,
            UnOp::Len => UnaryOp::Len,
            UnOp::BNot => UnaryOp::BNot,
        };
        let pc = self.emit(Op::Unary { op, a, b });
        self.name(pc, 1, &info);
        Ok(Exp::new(E::Reg(a)))
    }

    /// An arithmetic operator's left operand, once the operator is read: a
    /// numeral waits, as it may fold; any other is evaluated now, before
    /// the right one.
    fn arith_left(&mut self, left: Exp) -> R<Exp> {
        if matches!(left.e, E::Int(_) | E::Float(_)) {
            return Ok(left);
        }
        let info = left.info.clone();
        let d = self.discharge(left)?;
        Ok(Exp {
            info,
            ..Exp::new(d.e)
        })
    }

    /// The arithmetic, once both operands are read (the left one as
    /// `arith_left` left it).
    fn arith_right(&mut self, left: Exp, op: BinOp, right: Exp) -> R<Exp> {
        let aop = match op {
            BinOp::Add => ArithOp::Add,
            BinOp::Sub => ArithOp::Sub,
            BinOp::Mul => ArithOp::Mul,
            BinOp::Div => ArithOp::Div,
            BinOp::IDiv => ArithOp::IDiv,
            BinOp::Mod => ArithOp::Mod,
            BinOp::Pow => ArithOp::Pow,
            BinOp::BAnd => ArithOp::BAnd,
            BinOp::BOr => ArithOp::BOr,
            BinOp::BXor => ArithOp::BXor,
            BinOp::Shl => ArithOp::Shl,
            _ => ArithOp::Shr,
        };
        if let Some(folded) = fold(aop, &left.e, &right.e) {
            return Ok(Exp::new(folded));
        }
        let (linfo, rinfo) = (left.info.clone(), right.info.clone());
        // An integer added or taken away goes in the instruction, as C Lua's
        // ADDI.
        if let (E::Int(i), ArithOp::Add | ArithOp::Sub) = (&right.e, aop) {
            if let Ok(i) = i32::try_from(*i) {
                let b = self.put_any(left)?;
                self.free_exp(&E::Reg(b));
                let a = self.reserve(1)?;
                let op = if aop == ArithOp::Add {
                    Op::AddI { a, b, i }
                } else {
                    Op::SubI { a, b, i }
                };
                let pc = self.emit(op);
                self.name(pc, 1, &linfo);
                return Ok(Exp::new(E::Reg(a)));
            }
        }
        // A number on the right is a constant operand.
        let key = match &right.e {
            E::Int(i) => Some(ConstKey::Int(*i)),
            E::Float(x) => Some(ConstKey::Float(x.to_bits())),
            _ => None,
        };
        if let Some(key) = key {
            let k = self.constant(key)?;
            if let Ok(k) = u16::try_from(k) {
                let b = self.put_any(left)?;
                self.free_exp(&E::Reg(b));
                let a = self.reserve(1)?;
                let pc = self.emit(aop.op_rk(a, b, k));
                self.name(pc, 1, &linfo);
                return Ok(Exp::new(E::Reg(a)));
            }
        }
        let c = self.put_any(right)?;
        let b = self.put_any(left)?;
        self.free_exps(&E::Reg(b), &E::Reg(c));
        let a = self.reserve(1)?;
        let pc = self.emit(aop.op_rr(a, b, c));
        self.name(pc, 1, &linfo);
        self.name(pc, 2, &rinfo);
        Ok(Exp::new(E::Reg(a)))
    }

    /// A comparison's left operand, once the operator is read: a small
    /// integer waits, as it may go in the instruction. Any other is placed
    /// now, as a constant or in a register, so it is evaluated first and
    /// its register is below the right's (`nil`, booleans, and constants
    /// past the constant operands' range need one too).
    fn compare_left(&mut self, left: Exp) -> R<Exp> {
        if matches!(left.e, E::Int(i) if i32::try_from(i).is_ok()) {
            return Ok(left);
        }
        let constant =
            matches!(left.e, E::Int(_) | E::Float(_) | E::Str(_)).then(|| left.e.clone());
        let l = self.put_rk(left)?;
        // `put_rk` gives the same operand again, with no code.
        Ok(match constant {
            Some(e) if l >= RK_CONST => Exp::new(e),
            _ => Exp::new(E::Reg(l as u8)),
        })
    }

    /// A comparison's operands, once both are read (the left one as
    /// `compare_left` left it).
    fn compare_right(&mut self, left: Exp, op: BinOp, right: Exp) -> R<Cmp> {
        // A small integer on the left: the comparison turns around (`2 < x`
        // is `x > 2`), unless the right is a constant too.
        if let E::Int(i) = left.e {
            if let Ok(i) = i32::try_from(i) {
                if !matches!(right.e, E::Int(_) | E::Float(_) | E::Str(_)) {
                    let r = self.put_any(right)?;
                    self.free_exp(&E::Reg(r));
                    let op = match op {
                        BinOp::Lt => BinOp::Gt,
                        BinOp::Le => BinOp::Ge,
                        BinOp::Gt => BinOp::Lt,
                        BinOp::Ge => BinOp::Le,
                        other => other,
                    };
                    return Ok(Cmp::Imm(r, i, op));
                }
                let l = self.put_rk(left)?;
                let r = self.put_rk(right)?;
                return Ok(Cmp::rk(l, r, op));
            }
        }
        let l = self.put_rk(left)?;
        if let (true, E::Int(i)) = (l < RK_CONST, &right.e) {
            if let Ok(i) = i32::try_from(*i) {
                self.free_rk(l);
                return Ok(Cmp::Imm(l as u8, i, op));
            }
        }
        let r = self.put_rk(right)?;
        self.free_rks(l, r);
        Ok(Cmp::rk(l, r, op))
    }

    fn emit_compare(&mut self, cmp: Cmp, k: bool) {
        match cmp {
            Cmp::Rk(a, b, BinOp::Eq) => self.emit(Op::Eq { a, b, k }),
            Cmp::Rk(a, b, BinOp::Ne) => self.emit(Op::Eq { a, b, k: !k }),
            Cmp::Rk(a, b, BinOp::Lt) => self.emit(Op::Lt { a, b, k }),
            Cmp::Rk(a, b, _) => self.emit(Op::Le { a, b, k }),
            Cmp::Imm(a, i, BinOp::Eq) => self.emit(Op::EqI { a, i, k }),
            Cmp::Imm(a, i, BinOp::Ne) => self.emit(Op::EqI { a, i, k: !k }),
            Cmp::Imm(a, i, BinOp::Lt) => self.emit(Op::LtI { a, i, k }),
            Cmp::Imm(a, i, BinOp::Le) => self.emit(Op::LeI { a, i, k }),
            Cmp::Imm(a, i, BinOp::Gt) => self.emit(Op::GtI { a, i, k }),
            Cmp::Imm(a, i, _) => self.emit(Op::GeI { a, i, k }),
        };
    }

    // ---- conditions: jump lists ----

    /// Turns round the comparison or test before `jump`.
    fn flip(&mut self, jump: u32) {
        if let Some(
            Op::Eq { k, .. }
            | Op::Lt { k, .. }
            | Op::Le { k, .. }
            | Op::EqI { k, .. }
            | Op::LtI { k, .. }
            | Op::LeI { k, .. }
            | Op::GtI { k, .. }
            | Op::GeI { k, .. }
            | Op::Test { k, .. },
        ) = self.control(jump)
        {
            *k = !*k;
        }
    }

    /// Aims `list` here, where no value is wanted.
    fn patch_list_here(&mut self, list: u32) {
        let here = self.label_here();
        self.patch_list(list, here, None, here);
    }

    /// Makes the jumps of `list` carry no value: each `TestSet` a `Test`.
    fn remove_values(&mut self, mut list: u32) {
        while list != NO_JUMP {
            if let Some(op) = self.control(list) {
                if let Op::TestSet { b, k, .. } = *op {
                    *op = Op::Test { a: b, k };
                }
            }
            list = self.next_jump(list);
        }
    }

    /// Code that jumps when `exp` is `when` and goes on when it is not: the
    /// jump joins its list (`t` for true, `f` for false) and the other
    /// list lands here. A constant jumps or not with no value: only a
    /// statement's condition is one here (see `and_or_left`).
    fn jump_if_exp(&mut self, exp: Exp, when: bool) -> R<Exp> {
        let mut exp = self.discharge(exp)?;
        let jump = match exp.e {
            E::Jmp(pc) => {
                if !when {
                    self.flip(pc as u32);
                }
                pc as u32
            }
            E::Nil | E::False if when => NO_JUMP,
            E::True | E::Int(_) | E::Float(_) | E::Str(_) if !when => NO_JUMP,
            E::Nil | E::False | E::True | E::Int(_) | E::Float(_) | E::Str(_) => {
                self.pending_jump()
            }
            E::Not(r, _) => {
                self.free_reg(r);
                self.emit(Op::Test { a: r, k: !when });
                self.pending_jump()
            }
            E::Local(r) | E::Reg(r) => {
                self.free_reg(r);
                self.emit(Op::TestSet {
                    a: NO_REG,
                    b: r,
                    k: when,
                });
                self.pending_jump()
            }
            // Loaded by `discharge`.
            E::Upval(_) | E::IndexUp { .. } | E::Index { .. } | E::Call(_) | E::Vararg(_) => {
                NO_JUMP
            }
        };
        let (mut keep, other) = if when { (exp.t, exp.f) } else { (exp.f, exp.t) };
        self.join(&mut keep, jump);
        if other != NO_JUMP {
            self.patch_list_here(other);
        }
        (exp.t, exp.f) = if when {
            (keep, NO_JUMP)
        } else {
            (NO_JUMP, keep)
        };
        Ok(exp)
    }

    /// The left operand of `and` (`is_and`) or `or`, once the operator is
    /// read. A constant that decides the value (`nil and x`, `1 or x`) is
    /// the value: a jump goes over the right operand, which never runs (it
    /// is kept in `t`; see `and_or_right`). One that does not decide gives
    /// no code. Any other jumps to the end when it decides, its value with
    /// it (`TestSet`).
    fn and_or_left(&mut self, mut left: Exp, is_and: bool) -> R<Exp> {
        let truthy = match left.e {
            E::Nil | E::False => false,
            E::True | E::Int(_) | E::Float(_) | E::Str(_) => true,
            _ => return self.jump_if_exp(left, !is_and),
        };
        if left.has_jumps() {
            let r = self.put_any(left)?;
            return self.jump_if_exp(Exp::new(E::Reg(r)), !is_and);
        }
        if truthy != is_and {
            left.t = self.pending_jump();
        }
        Ok(left)
    }

    /// `left and right` (`or`), `left` as `and_or_left` left it.
    fn and_or_right(&mut self, left: Exp, right: Exp, is_and: bool) -> R<Exp> {
        if matches!(
            left.e,
            E::Nil | E::False | E::True | E::Int(_) | E::Float(_) | E::Str(_)
        ) {
            if left.t == NO_JUMP {
                // `1 and x` is x, one value as any operand.
                return if is_multi(&right.e) {
                    self.discharge(right)
                } else {
                    Ok(right)
                };
            }
            self.drop_value(right)?;
            self.had_jumps = true;
            let over = left.t as usize;
            // It made no code, so nothing to jump over; and no jump lands
            // after the jump, so taking it back leaves every target in the
            // code.
            if self.pc() == over + 1 && self.fr().last_target <= over {
                let f = self.f();
                f.code.pop();
                f.lines.pop();
            } else {
                self.patch_list_here(left.t);
            }
            return Ok(Exp { t: NO_JUMP, ..left });
        }
        // A `not` stays one: a condition tests its operand. The value,
        // `left`'s or `right`'s, has no name.
        let mut right = match right.e {
            E::Not(..) => right,
            _ => self.discharge(right)?,
        };
        right.info = None;
        if is_and {
            self.join(&mut right.f, left.f);
        } else {
            self.join(&mut right.t, left.t);
        }
        Ok(right)
    }

    /// `not exp`, the operand read (at `line`, the `not`'s): a constant
    /// folds, a comparison turns round, a value waits as `E::Not`. The
    /// lists swap, and their jumps no longer carry the value they tested.
    /// No name: `not` raises no error to name its operand in.
    fn negate(&mut self, exp: Exp, line: u32) -> R<Exp> {
        let Exp { e, t, f, .. } = self.discharge(exp)?;
        let e = match e {
            E::Nil | E::False => E::True,
            E::True | E::Int(_) | E::Float(_) | E::Str(_) => E::False,
            E::Jmp(pc) => {
                self.flip(pc as u32);
                E::Jmp(pc)
            }
            E::Local(r) | E::Reg(r) => E::Not(r, line),
            // `not not x`: the inner one is a value.
            other => E::Not(self.put_any(Exp::new(other))?, line),
        };
        self.remove_values(t);
        self.remove_values(f);
        Ok(Exp {
            t: f,
            f: t,
            ..Exp::new(e)
        })
    }

    /// `left .. right`, `left` in its register (see `put_next`), at `line`,
    /// the `..`'s. A run of them is one `Concat`: when `right` is the one
    /// just made above `left`, it takes `left` in, and keeps its line.
    fn concat_right(&mut self, left: Exp, right: Exp, line: u32) -> R<Exp> {
        let linfo = left.info.clone();
        let base = match left.e {
            E::Reg(r) => r,
            _ => self.put_next(left)?,
        };
        let rinfo = right.info.clone();
        let run = !right.has_jumps() && matches!(right.e, E::Reg(r) if r == base + 1);
        self.put_next(right)?;
        let f = self.f();
        let pc = f.code.len().saturating_sub(1);
        match f.code.get_mut(pc) {
            Some(Op::Concat { a, b, n }) if run && *b == base + 1 => {
                (*a, *b, *n) = (base, base, *n + 1);
                // Its operands' names, the last pushed, move up a place.
                for n in f.names.iter_mut().rev().take_while(|n| n.pc == pc as u32) {
                    n.slot += 1;
                }
                self.name(pc, 1, &linfo);
            }
            _ => {
                let saved = std::mem::replace(&mut self.line, line);
                let pc = self.emit(Op::Concat {
                    a: base,
                    b: base,
                    n: 2,
                });
                self.line = saved;
                self.name(pc, 1, &linfo);
                self.name(pc, 2, &rinfo);
            }
        }
        self.f().free_reg = u32::from(base) + 1;
        Ok(Exp::new(E::Reg(base)))
    }

    /// `exp` as a value in a register if jumps or a `not` are still to
    /// make it: an operand of anything but `and`, `or` and `not`.
    fn settle(&mut self, exp: Exp) -> R<Exp> {
        if !exp.has_jumps() && !matches!(exp.e, E::Not(..)) {
            return Ok(exp);
        }
        Ok(Exp::new(E::Reg(self.put_any(exp)?)))
    }

    /// Evaluates `exp` for its effects only: its jumps land where it
    /// ends, with no value to carry.
    fn drop_value(&mut self, exp: Exp) -> R<()> {
        let exp = self.discharge(exp)?;
        self.free_exp(&exp.e);
        let mut jumps = exp.t;
        if let E::Jmp(pc) = exp.e {
            self.join(&mut jumps, pc as u32);
        }
        self.join(&mut jumps, exp.f);
        if jumps != NO_JUMP {
            self.patch_list_here(jumps);
        }
        Ok(())
    }
}

/// Folds arithmetic on two numerals when the result is certain now.
fn fold(op: ArithOp, a: &E, b: &E) -> Option<E> {
    use crate::number::*;
    let num = |e: &E| match e {
        E::Int(i) => Some(Value::Int(*i)),
        E::Float(x) => Some(Value::Float(*x)),
        _ => None,
    };
    let (x, y) = (num(a)?, num(b)?);
    let as_f = |v: Value| match v {
        Value::Int(i) => i as f64,
        Value::Float(f) => f,
        _ => 0.0,
    };
    match (op, x, y) {
        (ArithOp::Add, Value::Int(p), Value::Int(q)) => Some(E::Int(p.wrapping_add(q))),
        (ArithOp::Sub, Value::Int(p), Value::Int(q)) => Some(E::Int(p.wrapping_sub(q))),
        (ArithOp::Mul, Value::Int(p), Value::Int(q)) => Some(E::Int(p.wrapping_mul(q))),
        (ArithOp::IDiv, Value::Int(p), Value::Int(q)) if q != 0 => {
            Some(E::Int(int_floor_div(p, q)))
        }
        (ArithOp::Mod, Value::Int(p), Value::Int(q)) if q != 0 => Some(E::Int(int_mod(p, q))),
        // As C Lua's `validop`: bitwise operands must be integers exactly,
        // and a division by zero is left to run time.
        (ArithOp::BAnd | ArithOp::BOr | ArithOp::BXor | ArithOp::Shl | ArithOp::Shr, _, _) => {
            let int = |v: Value| match v {
                Value::Int(i) => Some(i),
                Value::Float(f) => float_to_int(f),
                _ => None,
            };
            let (p, q) = (int(x)?, int(y)?);
            Some(E::Int(match op {
                ArithOp::BAnd => p & q,
                ArithOp::BOr => p | q,
                ArithOp::BXor => p ^ q,
                ArithOp::Shl => shift_left(p, q),
                _ => shift_left(p, q.wrapping_neg()),
            }))
        }
        (ArithOp::Div | ArithOp::IDiv | ArithOp::Mod, _, _) if as_f(y) == 0.0 => None,
        (
            ArithOp::Add
            | ArithOp::Sub
            | ArithOp::Mul
            | ArithOp::Div
            | ArithOp::Pow
            | ArithOp::IDiv
            | ArithOp::Mod,
            _,
            _,
        ) => {
            let (p, q) = (as_f(x), as_f(y));
            let r = match op {
                ArithOp::Add => p + q,
                ArithOp::Sub => p - q,
                ArithOp::Mul => p * q,
                ArithOp::Div => p / q,
                ArithOp::IDiv => (p / q).floor(),
                ArithOp::Mod => float_mod(p, q),
                _ => p.powf(q),
            };
            // Results that are NaN or zero are left to run time, as C Lua
            // leaves them (so -0.0 stays right).
            if r.is_nan() || r == 0.0 {
                None
            } else {
                Some(E::Float(r))
            }
        }
    }
}

/// A value known when compiling, which a `<const>` local may hold in
/// place of a register.
fn is_constant(e: &E) -> bool {
    matches!(
        e,
        E::Nil | E::True | E::False | E::Int(_) | E::Float(_) | E::Str(_)
    )
}

/// A compile-time constant where it is used: named as C Lua names a
/// loaded constant in messages, a string by its value, others not at all.
fn ctc_exp(k: E) -> Exp {
    match &k {
        E::Str(s) => {
            let s = s.clone();
            Exp::named(k, (NameKind::Constant, s))
        }
        _ => Exp::new(k),
    }
}

#[cfg(test)]
mod tests {
    /// A comparison whose left operand is a constant that needs a register
    /// (here `false`) once freed its registers out of order, which broke
    /// the order of evaluation around it.
    #[test]
    fn constant_left_operands_keep_registers_in_order() {
        for src in [
            "local x = ((false < (math.mininteger)) >= ~(\"1.5\"))",
            "local x = (nil == t.x) ~= (true <= f())",
            "if false < a.b then end",
        ] {
            let mut heap = crate::heap::Heap::new();
            let guard = crate::stack::StackGuard::new();
            assert!(
                super::compile(src.as_bytes(), "t".into(), "t".into(), &mut heap, guard).is_ok()
            );
        }
    }
}
