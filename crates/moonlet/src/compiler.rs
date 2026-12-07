//! The compiler: syntax tree into register bytecode.
//!
//! It recurses only along the tree's nesting, which the parser limits;
//! chains are walked in loops. Each function's locals live in registers
//! 0..n in the order they are declared; temporaries sit above them and are
//! freed in stack order.

use crate::ast::*;
use crate::heap::{Heap, MemoryError};
use crate::lexer::SyntaxError;
use crate::proto::*;
use crate::stack::StackGuard;
use crate::value::Value;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

const MAX_REGS: u32 = 255;
const MAX_LOCALS: usize = 200;
const MAX_UPVALS: usize = 255;
/// Array items stored per `SetList`, so a constructor never needs more.
const ITEMS_PER_FLUSH: u32 = 50;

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

/// Compiles a parsed chunk into its main function, which has one upvalue,
/// `_ENV`.
/// `ends`: the line of the chunk's end, and of its last token.
pub(crate) fn compile(
    block: &Block,
    ends: (u32, u32),
    source: Rc<str>,
    chunkname: Rc<str>,
    heap: &mut Heap,
    guard: StackGuard,
) -> R<Rc<Proto>> {
    let mut c = Compiler {
        funcs: Vec::new(),
        heap,
        source,
        chunkname,
        long_strings: std::collections::HashMap::new(),
        guard,
        line: 1,
    };
    let mut main = Func::new(0, true);
    main.upvals.push(UpvalDesc {
        in_stack: true,
        idx: 0,
        name: Rc::from(&b"_ENV"[..]),
    });
    main.close_line = ends.0;
    c.funcs.push(main);
    c.open_block(false);
    // A chunk takes varargs (line 1, as C Lua's).
    c.emit(Op::VarargPrep { n: 0 });
    c.block_body(block, false)?;
    // As C Lua: the last token read.
    c.line = ends.1;
    c.close_block()?;
    c.emit(Op::Return {
        a: 0,
        b: 1,
        close: false,
    });
    let func = c.funcs.pop().unwrap_or_else(|| Func::new(0, true));
    let proto = c.finish(func, 0)?;
    c.heap.add_proto(&proto)?;
    Ok(proto)
}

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
    names: Vec<(u32, u8, VarInfo)>,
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
}

#[derive(Clone, Debug)]
struct Exp {
    e: E,
    /// What the value is called in the source.
    info: Option<VarInfo>,
    /// For an indexed variable: what the table is called.
    tinfo: Option<VarInfo>,
    /// For a link of a chain still to load: the line it ended on, where
    /// C Lua loads it (the last token read), not the statement's.
    line: Option<u32>,
}

impl Exp {
    fn new(e: E) -> Self {
        Exp {
            e,
            info: None,
            tinfo: None,
            line: None,
        }
    }
    fn named(e: E, info: VarInfo) -> Self {
        Exp {
            e,
            info: Some(info),
            tinfo: None,
            line: None,
        }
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
    heap: &'h mut Heap,
    source: Rc<str>,
    chunkname: Rc<str>,
    guard: StackGuard,
    line: u32,
    /// Long strings already made constants in this chunk: one object for
    /// all its functions, as in C Lua.
    long_strings: std::collections::HashMap<Rc<[u8]>, crate::value::StrRef>,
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

    fn emit(&mut self, op: Op) -> usize {
        crate::cov::hit_op(&op);
        let line = self.line;
        let f = self.f();
        f.code.push(op);
        f.lines.push(line);
        f.code.len() - 1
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
        if let Some(info) = info {
            self.f().names.push((pc as u32, slot, info.clone()));
        }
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
        if after > MAX_REGS {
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
        if let E::Reg(r) = e {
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
        f.consts.push(value);
        f.const_map.insert(key, k);
        Ok(k)
    }

    fn str_const(&mut self, s: &Rc<[u8]>) -> R<u32> {
        self.constant(ConstKey::Str(s.clone()))
    }

    // ---- variables ----

    fn find_var(&mut self, level: usize, name: &[u8]) -> R<Option<Var>> {
        let current = level == self.funcs.len() - 1;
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
        if let Some(i) = f.upvals.iter().position(|u| &*u.name == name) {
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
        f.upvals.push(UpvalDesc {
            in_stack,
            idx,
            name: Rc::from(name),
        });
        Ok(Some(Var::Upval((f.upvals.len() - 1) as u8)))
    }

    fn single_var(&mut self, name: &Name) -> R<Exp> {
        let level = self.funcs.len() - 1;
        match self.find_var(level, name)? {
            Some(Var::Local(r)) => Ok(Exp::named(E::Local(r), VarInfo::Local(name.clone()))),
            Some(Var::Upval(u)) => Ok(Exp::named(E::Upval(u), VarInfo::Upvalue(name.clone()))),
            Some(Var::Const(k)) => Ok(ctc_exp(k)),
            None => {
                // A global: _ENV.name.
                let env_name: Name = Rc::from(&b"_ENV"[..]);
                let env = match self.find_var(level, b"_ENV")? {
                    Some(Var::Local(r)) => Exp::named(E::Local(r), VarInfo::Local(env_name)),
                    Some(Var::Upval(u)) => Exp::named(E::Upval(u), VarInfo::Upvalue(env_name)),
                    Some(Var::Const(k)) => ctc_exp(k),
                    None => return Err(self.error("no _ENV")),
                };
                let key = Exp::new(E::Str(name.clone()));
                let mut e = self.index(env, key)?;
                e.info = Some(VarInfo::Global(name.clone()));
                Ok(e)
            }
        }
    }

    /// `t[key]` as an expression not yet loaded.
    /// `exp` in a register, its names kept.
    fn put_any_named(&mut self, exp: Exp) -> R<Exp> {
        let info = exp.info.clone();
        let local = matches!(exp.e, E::Local(_));
        let r = self.put_any(exp)?;
        Ok(Exp {
            e: if local { E::Local(r) } else { E::Reg(r) },
            info,
            tinfo: None,
            line: None,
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
            Some(VarInfo::Local(n) | VarInfo::Upvalue(n)) if &**n == b"_ENV"
        );
        let info = Some(match (&field, &key.e) {
            (Some(s), _) if env => VarInfo::Global(s.clone()),
            (Some(s), _) => VarInfo::Field(s.clone()),
            (None, E::Int(i)) if (0..=255).contains(i) => {
                VarInfo::Field(Rc::from(&b"integer index"[..]))
            }
            (None, _) if env => VarInfo::Global(Rc::from(&b"?"[..])),
            (None, _) => VarInfo::Field(Rc::from(&b"?"[..])),
        });
        if let (E::Upval(up), Some(s)) = (&t.e, &field) {
            let k = self.str_const(s)?;
            if k <= u32::from(u16::MAX) {
                return Ok(Exp {
                    e: E::IndexUp {
                        up: *up,
                        k: k as u16,
                    },
                    info,
                    tinfo,
                    line: None,
                });
            }
        }
        let treg = self.put_any(t)?;
        let key_rk = self.put_rk(key)?;
        Ok(Exp {
            e: E::Index {
                t: treg,
                key: key_rk,
            },
            info,
            tinfo,
            line: None,
        })
    }

    // ---- loading expressions into registers ----

    /// Turns a variable into a value in a register (or keeps a local's).
    fn discharge(&mut self, exp: Exp) -> R<Exp> {
        let Exp {
            e,
            info,
            tinfo,
            line,
        } = exp;
        let saved = self.line;
        if let Some(line) = line {
            self.line = line;
        }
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
        self.line = saved;
        Ok(Exp {
            e,
            info,
            tinfo: None,
            line: None,
        })
    }

    /// Puts the value of `exp` into register `reg`.
    fn put_in(&mut self, exp: Exp, reg: u8) -> R<()> {
        let exp = self.discharge(exp)?;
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
            E::Upval(_) | E::IndexUp { .. } | E::Index { .. } | E::Call(_) | E::Vararg(_) => {}
        }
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
            E::Local(r) | E::Reg(r) => Ok(r),
            _ => self.put_next(exp),
        }
    }

    fn put_rk(&mut self, exp: Exp) -> R<u16> {
        let key = match &exp.e {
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

    fn add_local(&mut self, name: Name, attrib: Attrib) -> R<()> {
        if self.fr().actives.len() >= MAX_LOCALS {
            let where_ = self.where_();
            return Err(self.error(format!(
                "too many local variables (limit is {MAX_LOCALS}) in {where_}"
            )));
        }
        let level = self.nactive() + 1;
        let f = self.f();
        let locvar = f.locvars.len();
        f.locvars.push(LocVar {
            name: name.clone(),
            start_pc: f.code.len() as u32,
            end_pc: u32::MAX,
        });
        f.actives.push(Local {
            name,
            attrib,
            level,
            ctc: None,
            locvar: Some(locvar),
        });
        Ok(())
    }

    /// A `<const>` local whose value `k` is known now: no register.
    fn add_ctc(&mut self, name: Name, k: E) -> R<()> {
        if self.fr().actives.len() >= MAX_LOCALS {
            let where_ = self.where_();
            return Err(self.error(format!(
                "too many local variables (limit is {MAX_LOCALS}) in {where_}"
            )));
        }
        let level = self.nactive();
        self.f().actives.push(Local {
            name,
            attrib: Attrib::Const,
            level,
            ctc: Some(k),
            locvar: None,
        });
        Ok(())
    }

    fn block_body(&mut self, block: &Block, is_repeat: bool) -> R<()> {
        for (i, stat) in block.stats.iter().enumerate() {
            let last_label = block.ret.is_none()
                && !is_repeat
                && block.stats[i + 1..]
                    .iter()
                    .all(|s| matches!(s, Stat::Label { .. }));
            self.statement(stat, last_label)?;
            let nactive = self.nactive();
            self.f().free_reg = nactive;
        }
        if let Some(ret) = &block.ret {
            self.return_stat(ret)?;
        }
        Ok(())
    }

    fn enter(&mut self) -> R<()> {
        if self.guard.exhausted() {
            return Err(CompileError::Syntax(SyntaxError::stack_overflow()));
        }
        Ok(())
    }

    // ---- statements ----

    fn statement(&mut self, stat: &Stat, last_label: bool) -> R<()> {
        self.enter()?;
        match stat {
            Stat::Call(e) => {
                self.line = e.line;
                let exp = self.expr(e)?;
                self.set_returns(&exp, 0)?;
            }
            Stat::Local {
                names,
                exprs,
                put_lines,
                end_line,
            } => {
                self.line = *end_line;
                self.local_stat(names, exprs, put_lines)?;
            }
            Stat::Assign {
                targets,
                target_lines,
                exprs,
                put_lines,
                end_line,
            } => {
                self.line = *end_line;
                self.assign_stat(targets, target_lines, exprs, put_lines)?;
            }
            Stat::Do(block) => {
                self.open_block(false);
                self.block_body(block, false)?;
                self.line = block.end_line;
                self.close_block()?;
            }
            Stat::While {
                cond,
                body,
                line,
                end_line,
            } => {
                self.line = *line;
                let start = self.label_here();
                let exits = self.cond_false(cond, cond.end_line)?;
                self.open_block(true);
                self.open_block(false);
                self.block_body(body, false)?;
                self.line = body.end_line;
                self.close_block()?;
                let back = self.jump();
                self.patch(back, start);
                // As C Lua: what a break leaves is closed at the loop's
                // end, which a false condition jumps past.
                self.line = *end_line;
                self.close_block()?;
                self.patch_here(&exits);
            }
            Stat::Repeat { body, cond, line } => {
                self.line = *line;
                let start = self.label_here();
                self.open_block(true);
                self.open_block(false);
                self.block_body(body, true)?;
                self.line = cond.line;
                let captured = self
                    .fr()
                    .blocks
                    .last()
                    .is_some_and(|b| b.has_upval || b.has_tbc);
                if captured {
                    // Close the body's upvalues before going round again.
                    let exits = self.cond_true(cond, cond.end_line)?;
                    self.line = cond.end_line;
                    let level = self.level(self.fr().blocks.last().map_or(0, |b| b.nactive));
                    self.emit(Op::Close { a: level as u8 });
                    let back = self.jump();
                    self.patch(back, start);
                    self.patch_here(&exits);
                } else {
                    let back = self.cond_false(cond, cond.end_line)?;
                    for j in back {
                        self.patch(j, start);
                    }
                }
                self.line = cond.end_line;
                self.close_block()?;
                self.close_block()?;
            }
            Stat::If { arms, orelse } => self.if_stat(arms, orelse)?,
            Stat::NumFor(nf) => self.num_for(nf)?,
            Stat::GenFor {
                names,
                exprs,
                put_lines,
                body,
                in_line,
                do_line,
                end_line,
            } => self.gen_for(
                names,
                exprs,
                put_lines,
                body,
                (*in_line, *do_line, *end_line),
            )?,
            Stat::Function { target, body, line } => {
                self.line = *line;
                let t = self.expr(target)?;
                let r = self.reserve(1)?;
                self.function(body, r)?;
                // As C Lua: checked once the body is read, from the token
                // after its `end`.
                self.line = body.close_line;
                self.check_not_ctc(target)?;
                self.check_assignable(&t)?;
                self.line = *line;
                self.store(t, Exp::new(E::Reg(r)))?;
            }
            Stat::LocalFunction { name, body } => {
                self.line = body.line;
                let r = self.reserve(1)?;
                // In scope in its own body, for recursion; a debugger sees
                // it once it has its value (C Lua's `localfunc`).
                self.add_local(name.clone(), Attrib::None)?;
                self.function(body, r)?;
                let f = self.f();
                let pc = f.code.len() as u32;
                if let Some(v) = f
                    .actives
                    .last()
                    .and_then(|l| l.locvar)
                    .and_then(|i| f.locvars.get_mut(i))
                {
                    v.start_pc = pc;
                }
            }
            Stat::Break { line } => {
                self.line = *line;
                self.break_stat()?;
            }
            Stat::Goto { label, line } => {
                self.line = *line;
                self.goto_stat(label, *line)?;
            }
            Stat::Label { name, line } => {
                self.line = *line;
                self.label_stat(name, *line, last_label)?;
            }
        }
        Ok(())
    }

    fn local_stat(&mut self, names: &[LocalName], exprs: &[Expr], put_lines: &[u32]) -> R<()> {
        let end = self.line;
        let base = self.nactive();
        // As C Lua: with as many values as names, a last `<const>` whose
        // value is a compile-time constant takes no register.
        let mut ctc = None;
        match (names.last(), exprs.split_last()) {
            (Some(last), Some((last_expr, firsts)))
                if names.len() == exprs.len() && last.attrib == Attrib::Const =>
            {
                self.explist_to_regs(firsts, put_lines, firsts.len())?;
                let mut e = self.expr(last_expr)?;
                e.line = None;
                self.line = end;
                match e.e {
                    E::Nil | E::True | E::False | E::Int(_) | E::Float(_) | E::Str(_) => {
                        ctc = Some(e.e);
                    }
                    _ if is_multi(&e.e) => {
                        self.set_returns(&e, 1)?;
                    }
                    _ => {
                        self.put_next(e)?;
                    }
                }
            }
            _ => self.explist_to_regs(exprs, put_lines, names.len())?,
        }
        self.line = end;
        let mut tbc = None;
        for (i, n) in names.iter().enumerate() {
            match (&ctc, i + 1 == names.len()) {
                (Some(k), true) => self.add_ctc(n.name.clone(), k.clone())?,
                _ => self.add_local(n.name.clone(), n.attrib)?,
            }
            if n.attrib == Attrib::Close {
                tbc = Some((base + i as u32, n.name.clone()));
            }
        }
        if let Some((r, name)) = tbc {
            self.f().needs_close = true;
            if let Some(b) = self.f().blocks.last_mut() {
                b.has_tbc = true;
            }
            let pc = self.emit(Op::Tbc { a: r as u8 });
            // For "variable 'x' got a non-closable value".
            self.name(pc, 0, &Some(VarInfo::Local(name)));
        }
        Ok(())
    }

    /// Evaluates `exprs` into `want` consecutive new registers, dropping or
    /// filling with nil as Lua's multiple assignment does.
    /// Each is put in its register at its line in `put_lines`, as C Lua
    /// puts it there when it has read the comma after it.
    fn explist_to_regs(&mut self, exprs: &[Expr], put_lines: &[u32], want: usize) -> R<()> {
        let n = exprs.len();
        let saved = self.line;
        for (i, e) in exprs.iter().enumerate() {
            let mut exp = self.expr(e)?;
            exp.line = None;
            self.line = put_lines.get(i).copied().unwrap_or(saved);
            if i + 1 == n && is_multi(&exp.e) {
                let extra = want as i32 - (n as i32 - 1);
                if extra > 0 {
                    // A call's base register, or the one set_returns
                    // reserves for `...`, holds the first value.
                    self.set_returns(&exp, extra)?;
                    self.reserve(extra as u32 - 1)?;
                } else if let E::Call(pc) = exp.e {
                    // No result wanted: the base register is free again.
                    if let Some(Op::Call { c, .. }) = self.f().code.get_mut(pc) {
                        *c = 1;
                    }
                    self.f().free_reg -= 1;
                } else if let E::Vararg(pc) = exp.e {
                    let a = self.fr().free_reg as u8;
                    if let Some(Op::Vararg { a: va, n }) = self.f().code.get_mut(pc) {
                        *va = a;
                        *n = 1;
                    }
                }
                self.line = saved;
                return Ok(());
            }
            if i < want {
                self.put_next(exp)?;
            } else {
                // Evaluated for its effects, then dropped.
                let exp = self.discharge(exp)?;
                self.free_exp(&exp.e);
            }
        }
        self.line = saved;
        if n < want {
            let from = self.reserve((want - n) as u32)?;
            self.load_nil(from, (want - n) as u32);
        }
        Ok(())
    }

    /// A target that names a compile-time constant cannot be assigned.
    fn check_not_ctc(&mut self, target: &Expr) -> R<()> {
        let ExprKind::Name(name) = &target.kind else {
            return Ok(());
        };
        let level = self.funcs.len() - 1;
        if let Some(Var::Const(_)) = self.find_var(level, name)? {
            let msg = format!(
                "attempt to assign to const variable '{}'",
                String::from_utf8_lossy(name)
            );
            return Err(self.error(msg));
        }
        Ok(())
    }

    fn check_assignable(&mut self, t: &Exp) -> R<()> {
        if let E::Local(r) = t.e {
            let local = self
                .fr()
                .actives
                .iter()
                .find(|l| l.ctc.is_none() && l.level == u32::from(r) + 1);
            if let Some(local) = local.filter(|l| l.attrib != Attrib::None) {
                let msg = format!(
                    "attempt to assign to const variable '{}'",
                    String::from_utf8_lossy(&local.name)
                );
                return Err(self.error(msg));
            }
        }
        if let E::Upval(u) = t.e {
            // An upvalue that is a const local of an enclosing function.
            let name = self.fr().upvals[u as usize].name.clone();
            if self.is_const_upval(&name) {
                let msg = format!(
                    "attempt to assign to const variable '{}'",
                    String::from_utf8_lossy(&name)
                );
                return Err(self.error(msg));
            }
        }
        Ok(())
    }

    fn is_const_upval(&self, name: &[u8]) -> bool {
        for f in self.funcs.iter().rev().skip(1) {
            if let Some(l) = f.actives.iter().rev().find(|l| &*l.name == name) {
                return l.attrib != Attrib::None;
            }
            if f.upvals.iter().any(|u| &*u.name == name) {
                continue;
            }
        }
        false
    }

    fn assign_stat(
        &mut self,
        targets: &[Expr],
        target_lines: &[u32],
        exprs: &[Expr],
        put_lines: &[u32],
    ) -> R<()> {
        let mut lhs: Vec<Exp> = Vec::with_capacity(targets.len());
        for (i, t) in targets.iter().enumerate() {
            let saved = self.line;
            self.line = target_lines.get(i).copied().unwrap_or(saved);
            self.check_not_ctc(t)?;
            self.line = saved;
            let exp = self.expr(t)?;
            self.line = target_lines.get(i).copied().unwrap_or(saved);
            self.check_assignable(&exp)?;
            self.line = saved;
            // A local assigned here and used as a table by an earlier
            // target must be read before the assignment changes it; so
            // must an upvalue an earlier target indexes by a constant name
            // (`b, a.x, a = ...`, or a global and `_ENV`). The copy is on
            // the variable's line, as C Lua's.
            self.line = t.end_line;
            match exp.e {
                E::Local(r) => self.check_conflict(&mut lhs, r)?,
                E::Upval(up) => self.check_conflict_up(&mut lhs, up)?,
                _ => {}
            }
            self.line = saved;
            lhs.push(exp);
        }
        if lhs.len() == 1 && exprs.len() == 1 {
            let mut value = self.expr(&exprs[0])?;
            // Stored, and loaded if it is still to be, at the statement's
            // end, as C Lua does.
            value.line = None;
            if is_multi(&value.e) {
                self.set_returns(&value, 1)?;
            }
            let target = lhs.pop().unwrap_or(Exp::new(E::Nil));
            return self.store(target, value);
        }
        let base = self.fr().free_reg;
        self.explist_to_regs(exprs, put_lines, lhs.len())?;
        for (i, target) in lhs.into_iter().enumerate().rev() {
            let r = (base + i as u32) as u8;
            self.store(target, Exp::new(E::Reg(r)))?;
        }
        Ok(())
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
                let value = self.discharge(value)?;
                self.free_exp(&value.e);
                // A value just made in a temporary is made in the local
                // instead, as C Lua does (no `Move`).
                if let E::Reg(t) = value.e {
                    if self.retarget_last(t, r) {
                        return Ok(());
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

    fn if_stat(&mut self, arms: &[(Expr, Block, u32)], orelse: &Option<Block>) -> R<()> {
        let mut to_end = Vec::new();
        for (i, (cond, block, then_line)) in arms.iter().enumerate() {
            self.line = cond.line;
            // `if x then break end`: as C Lua, the jump when `x` is true
            // is the break (at the `then`), and nothing else is needed.
            let only_break = block.stats.len() == 1
                && block.ret.is_none()
                && matches!(block.stats[0], Stat::Break { .. })
                && self.fr().blocks.iter().any(|b| b.is_loop);
            if only_break {
                let jumps = self.jump_if(cond, true, *then_line)?;
                self.add_breaks(jumps);
                continue;
            }
            let next = self.cond_false(cond, *then_line)?;
            self.open_block(false);
            self.block_body(block, false)?;
            self.line = block.end_line;
            self.close_block()?;
            let last = i + 1 == arms.len() && orelse.is_none();
            if !last {
                to_end.push(self.jump());
            }
            self.patch_here(&next);
        }
        if let Some(block) = orelse {
            self.open_block(false);
            self.block_body(block, false)?;
            self.line = block.end_line;
            self.close_block()?;
        }
        self.patch_here(&to_end);
        Ok(())
    }

    fn num_for(&mut self, nf: &NumFor) -> R<()> {
        self.line = nf.line;
        self.open_block(true);
        let base = self.fr().free_reg as u8;
        // Three hidden registers: start, limit (then the count), step,
        // each loaded where it ends, as C Lua does (no step: 1, where the
        // limit ends).
        for e in [Some(&nf.start), Some(&nf.limit), nf.step.as_ref()] {
            match e {
                Some(e) => {
                    let mut exp = self.expr(e)?;
                    exp.line = None;
                    self.line = e.end_line;
                    self.put_next(exp)?;
                }
                None => {
                    self.line = nf.limit.end_line;
                    let r = self.reserve(1)?;
                    self.emit(Op::LoadInt { a: r, i: 1 });
                }
            }
        }
        for _ in 0..3 {
            self.add_local(Rc::from(&b"(for state)"[..]), Attrib::None)?;
        }
        self.line = nf.do_line;
        let prep = self.emit(Op::ForPrep { a: base, off: 0 });
        let body_start = self.label_here();
        // As C Lua's `forbody`: a block for the loop's variable, and in
        // it one for the statements (a break leaves the latter's
        // variables only if it comes after them).
        self.open_block(false);
        self.reserve(1)?;
        self.add_local(nf.var.clone(), Attrib::None)?;
        self.open_block(false);
        self.block_body(&nf.body, false)?;
        self.line = nf.body.end_line;
        self.close_block()?;
        self.close_block()?;
        self.line = nf.line;
        let lp = self.emit(Op::ForLoop { a: base, off: 0 });
        let after = self.pc();
        if let Some(Op::ForPrep { off, .. }) = self.f().code.get_mut(prep) {
            *off = (after - prep - 1) as i32;
        }
        if let Some(Op::ForLoop { off, .. }) = self.f().code.get_mut(lp) {
            *off = (lp + 1 - body_start) as i32;
        }
        self.line = nf.end_line;
        self.close_block()
    }

    /// `lines`: of the token after `in`, of `do`, of `end`.
    fn gen_for(
        &mut self,
        names: &[Name],
        exprs: &[Expr],
        put_lines: &[u32],
        body: &Block,
        lines: (u32, u32, u32),
    ) -> R<()> {
        let (line, do_line, end_line) = lines;
        self.line = line;
        self.open_block(true);
        let base = self.fr().free_reg as u8;
        // Four hidden registers: iterator, state, control, closing value.
        self.explist_to_regs(exprs, put_lines, 4)?;
        for _ in 0..4 {
            self.add_local(Rc::from(&b"(for state)"[..]), Attrib::None)?;
        }
        self.f().needs_close = true;
        if let Some(b) = self.f().blocks.last_mut() {
            b.has_tbc = true;
        }
        self.line = do_line;
        let prep = self.emit(Op::TForPrep { a: base, off: 0 });
        self.name(
            prep,
            0,
            &Some(VarInfo::Local(Rc::from(&b"(for state)"[..]))),
        );
        let body_start = self.label_here();
        // A block for the loop's variables, one in it for the statements
        // (see `num_for`).
        self.open_block(false);
        self.reserve(names.len() as u32)?;
        for n in names {
            self.add_local(n.clone(), Attrib::None)?;
        }
        self.open_block(false);
        self.block_body(body, false)?;
        self.line = body.end_line;
        self.close_block()?;
        self.close_block()?;
        self.line = line;
        let call = self.label_here();
        let pc = self.emit(Op::TForCall {
            a: base,
            c: names.len() as u8,
        });
        self.name(pc, 0, &Some(VarInfo::ForIterator));
        let lp = self.emit(Op::TForLoop { a: base, off: 0 });
        if let Some(Op::TForPrep { off, .. }) = self.f().code.get_mut(prep) {
            *off = (call - prep - 1) as i32;
        }
        if let Some(Op::TForLoop { off, .. }) = self.f().code.get_mut(lp) {
            *off = (lp + 1 - body_start) as i32;
        }
        self.line = end_line;
        self.close_block()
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

    fn label_stat(&mut self, name: &Name, line: u32, last: bool) -> R<()> {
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
        if needs_close {
            let a = self.level(nactive) as u8;
            self.emit(Op::Close { a });
        }
        Ok(())
    }

    fn return_stat(&mut self, ret: &Return) -> R<()> {
        self.line = ret.line;
        let n = ret.exprs.len();
        let in_tbc = self.fr().blocks.iter().any(|b| b.has_tbc);
        if n == 1 {
            let mut exp = self.expr(&ret.exprs[0])?;
            if let E::Call(pc) = exp.e {
                if !in_tbc {
                    if let Some(Op::Call { a, b, .. }) = self.fr().code.get(pc).copied() {
                        self.f().code[pc] = Op::TailCall { a, b };
                        // Run only after a library function, which C Lua's
                        // tail call returns from at once: its line, so a
                        // line hook sees nothing more.
                        self.line = self.fr().lines.get(pc).copied().unwrap_or(ret.line);
                        self.emit(Op::Return {
                            a,
                            b: 0,
                            close: false,
                        });
                        return Ok(());
                    }
                }
            }
            // As C Lua: its value, and the return, once it is read.
            exp.line = None;
            self.line = ret.end_line;
            if is_multi(&exp.e) {
                self.set_returns(&exp, -1)?;
                let first = match exp.e {
                    E::Call(pc) => match self.fr().code.get(pc) {
                        Some(Op::Call { a, .. }) => *a,
                        _ => 0,
                    },
                    _ => (self.fr().free_reg - 1) as u8,
                };
                self.emit(Op::Return {
                    a: first,
                    b: 0,
                    close: false,
                });
                return Ok(());
            }
            let r = self.put_any(exp)?;
            self.emit(Op::Return {
                a: r,
                b: 2,
                close: false,
            });
            return Ok(());
        }
        let first = self.fr().free_reg as u8;
        for (i, e) in ret.exprs.iter().enumerate() {
            let mut exp = self.expr(e)?;
            if i + 1 == n && is_multi(&exp.e) {
                self.set_returns(&exp, -1)?;
                if let E::Call(_) = exp.e {
                    // Its base register is the next one already.
                } else {
                    // `...`: set_returns reserved it.
                }
                self.line = ret.end_line;
                self.emit(Op::Return {
                    a: first,
                    b: 0,
                    close: false,
                });
                return Ok(());
            }
            exp.line = None;
            self.line = ret.put_lines.get(i).copied().unwrap_or(ret.end_line);
            self.put_next(exp)?;
        }
        self.line = ret.end_line;
        self.emit(Op::Return {
            a: first,
            b: n as u8 + 1,
            close: false,
        });
        Ok(())
    }

    // ---- functions ----

    fn function(&mut self, body: &FuncBody, reg: u8) -> R<()> {
        self.enter()?;
        let saved_line = self.line;
        let mut f = Func::new(body.line, body.vararg);
        f.nparams = body.params.len() as u8;
        self.funcs.push(f);
        self.open_block(false);
        for p in &body.params {
            self.add_local(p.clone(), Attrib::None)?;
        }
        let n = body.params.len() as u32;
        self.reserve(n)?;
        if body.vararg {
            // At the function's own line, as C Lua's at its `...`.
            self.line = body.line;
            self.emit(Op::VarargPrep { n: n as u8 });
        }
        self.block_body(&body.body, false)?;
        self.line = body.end_line;
        self.f().close_line = body.close_line;
        self.close_block()?;
        self.emit(Op::Return {
            a: 0,
            b: 1,
            close: false,
        });
        let Some(func) = self.funcs.pop() else {
            return Ok(());
        };
        let proto = self.finish(func, body.end_line)?;
        let f = self.f();
        f.protos.push(proto);
        let idx = (f.protos.len() - 1) as u32;
        // As C Lua: made once its `end` is read.
        self.emit(Op::Closure { a: reg, idx });
        self.line = saved_line;
        Ok(())
    }

    fn finish(&mut self, f: Func, last_line: u32) -> R<Rc<Proto>> {
        let mut names = f.names;
        // The libraries' own Lua code (chunk `=[C]`) stands in for C Lua's
        // C functions, whose errors name no variables.
        if &*self.chunkname == "=[C]" {
            names.clear();
        }
        names.sort_by_key(|(pc, slot, _)| (*pc, *slot));
        // As C Lua's `luaK_finish`: a jump to a jump goes where that one
        // goes (`finaltarget`, at most 100 of them).
        // And returns: with variables to close, each closes them; without,
        // one result or none has its own instruction (RETURN1, RETURN0).
        let mut code = f.code;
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
        let mut locvars = f.locvars;
        let end = code.len() as u32;
        for v in &mut locvars {
            v.end_pc = v.end_pc.min(end);
        }
        Ok(Rc::new(Proto {
            locvars,
            code,
            lines: f.lines,
            consts: f.consts,
            protos: f.protos,
            upvals: f.upvals,
            nparams: f.nparams,
            vararg: f.vararg,
            max_stack: f.max_stack.min(255) as u8,
            source: self.source.clone(),
            chunkname: self.chunkname.clone(),
            line_defined: f.line_defined,
            last_line,
            names,
            traced: Cell::new(u32::MAX),
        }))
    }

    // ---- expressions ----

    fn expr(&mut self, e: &Expr) -> R<Exp> {
        self.enter()?;
        let saved = self.line;
        self.line = e.line;
        let exp = match &e.kind {
            ExprKind::Nil => Exp::new(E::Nil),
            ExprKind::True => Exp::new(E::True),
            ExprKind::False => Exp::new(E::False),
            ExprKind::Int(i) => Exp::new(E::Int(*i)),
            ExprKind::Float(x) => Exp::new(E::Float(*x)),
            ExprKind::Str(s) => Exp::named(E::Str(s.clone()), VarInfo::Constant(s.clone())),
            ExprKind::Vararg => {
                let pc = self.emit(Op::Vararg { a: 0, n: 2 });
                Exp::new(E::Vararg(pc))
            }
            ExprKind::Function(body) => {
                let r = self.reserve(1)?;
                self.function(body, r)?;
                Exp::new(E::Reg(r))
            }
            ExprKind::Table(fields) => self.table(fields, e.end_line)?,
            ExprKind::Name(name) => self.single_var(name)?,
            ExprKind::Paren(inner) => {
                let exp = self.expr(inner)?;
                // Parentheses keep one value only.
                if is_multi(&exp.e) {
                    let d = self.discharge(exp)?;
                    Exp::new(d.e)
                } else {
                    exp
                }
            }
            ExprKind::Suffixed(base, suffixes) => self.suffixed(base, suffixes)?,
            ExprKind::Chain(first, chain) => self.chain(first, chain)?,
            ExprKind::Unary(op, operand) => self.unary(*op, operand)?,
        };
        self.line = saved;
        Ok(exp)
    }

    fn suffixed(&mut self, base: &Expr, suffixes: &[Suffix]) -> R<Exp> {
        let mut exp = self.expr(base)?;
        // As in C Lua, what a link of the chain leaves to load is loaded
        // at the line where that link ended: in a chain over several lines,
        // an error names the line of the link that failed.
        let mut last = base.line;
        for s in suffixes {
            match s {
                Suffix::Index(key, end) => {
                    // As C Lua: the table goes to a register before the key
                    // is read (an upvalue stays one), where the link before
                    // ended; a key that is a variable is loaded where it
                    // ends; what else the index needs, once it is read.
                    self.line = last;
                    if !matches!(exp.e, E::Upval(_) | E::Local(_) | E::Reg(_)) {
                        exp = self.put_any_named(exp)?;
                    }
                    let mut k = self.expr(key)?;
                    k.line = None;
                    self.line = key.end_line;
                    let k = self.discharge(k)?;
                    self.line = *end;
                    exp = self.index(exp, k)?;
                    exp.line = Some(*end);
                    last = *end;
                }
                Suffix::Call(args, line, put_lines) => {
                    self.line = last;
                    let info = exp.info.clone();
                    let base = self.put_next(exp)?;
                    self.line = *line;
                    exp = self.call_args(base, 0, args, put_lines, info, *line)?;
                    last = *line;
                }
                Suffix::Method(name, args, name_line, line, put_lines) => {
                    self.line = *name_line;
                    last = *line;
                    let obj_info = exp.info.clone();
                    let obj = self.put_any(exp)?;
                    self.free_exp(&E::Reg(obj));
                    let base = self.reserve(2)?;
                    let key = self.put_rk(Exp::new(E::Str(name.clone())))?;
                    let pc = self.emit(Op::Method { a: base, obj, key });
                    self.name(pc, 0, &obj_info);
                    self.free_rk(key);
                    let info = Some(VarInfo::Method(name.clone()));
                    exp = self.call_args(base, 1, args, put_lines, info, *line)?;
                }
            }
        }
        Ok(exp)
    }

    /// Compiles the arguments after the function in `base` (and `extra`
    /// arguments already there, such as `self`) and the call.
    /// The arguments go to their registers at their `put_lines`.
    fn call_args(
        &mut self,
        base: u8,
        extra: u32,
        args: &[Expr],
        put_lines: &[u32],
        info: Option<VarInfo>,
        line: u32,
    ) -> R<Exp> {
        let mut nargs = extra;
        let mut open = false;
        for (i, a) in args.iter().enumerate() {
            let mut exp = self.expr(a)?;
            if i + 1 == args.len() && is_multi(&exp.e) {
                self.set_returns(&exp, -1)?;
                open = true;
            } else {
                exp.line = None;
                self.line = put_lines.get(i).copied().unwrap_or(line);
                self.put_next(exp)?;
                nargs += 1;
            }
        }
        self.line = line;
        let b = if open { 0 } else { (nargs + 1) as u8 };
        let pc = self.emit(Op::Call { a: base, b, c: 2 });
        self.name(pc, 0, &info);
        // The call leaves one register, its base, for its result.
        self.f().free_reg = u32::from(base) + 1;
        Ok(Exp::new(E::Call(pc)))
    }

    /// `end_line`: the `}`'s, where C Lua puts the last values in.
    fn table(&mut self, fields: &[Field], end_line: u32) -> R<Exp> {
        let items = fields
            .iter()
            .filter(|f| matches!(f, Field::Item(..)))
            .count();
        let pairs = fields.len() - items;
        // The array part is sized for the items, as C Lua sizes it: a
        // last item that gives any number of values is not counted.
        let items = match fields.last() {
            Some(Field::Item(e, _)) if e.is_multi() => items - 1,
            _ => items,
        };
        let t = self.reserve(1)?;
        let pc = self.emit(Op::NewTable {
            a: t,
            arr: items.min(u16::MAX as usize) as u16,
            hash: pairs.min(u16::MAX as usize) as u16,
        });
        let _ = pc;
        let mut pending = 0u32;
        let mut stored = 0u32;
        for (i, field) in fields.iter().enumerate() {
            match field {
                Field::Item(e, put_line) => {
                    let mut exp = self.expr(e)?;
                    if i + 1 == fields.len() && is_multi(&exp.e) {
                        self.set_returns(&exp, -1)?;
                        self.line = end_line;
                        self.emit(Op::SetList {
                            a: t,
                            n: 0,
                            start: stored,
                        });
                        self.f().free_reg = u32::from(t) + 1;
                        return Ok(Exp::new(E::Reg(t)));
                    }
                    exp.line = None;
                    self.line = *put_line;
                    self.put_next(exp)?;
                    pending += 1;
                    if pending == ITEMS_PER_FLUSH {
                        self.emit(Op::SetList {
                            a: t,
                            n: pending as u8,
                            start: stored,
                        });
                        stored += pending;
                        pending = 0;
                        self.f().free_reg = u32::from(t) + 1;
                    }
                }
                Field::Pair(k, v, eq_line) => {
                    // As C Lua: a variable key loaded where it ends, the
                    // key in a register at the `=`, the value stored once
                    // it is read.
                    let mut key = self.expr(k)?;
                    key.line = None;
                    self.line = k.end_line;
                    let key = self.discharge(key)?;
                    self.line = *eq_line;
                    let key = self.put_rk(key)?;
                    let mut val = self.expr(v)?;
                    val.line = None;
                    self.line = v.end_line;
                    let val = self.put_rk(val)?;
                    self.emit(Op::SetTable { t, key, v: val });
                    self.free_rks(key, val);
                }
            }
        }
        self.line = end_line;
        if pending > 0 {
            self.emit(Op::SetList {
                a: t,
                n: pending as u8,
                start: stored,
            });
            self.f().free_reg = u32::from(t) + 1;
        }
        Ok(Exp::new(E::Reg(t)))
    }

    fn unary(&mut self, op: UnOp, operand: &Expr) -> R<Exp> {
        let exp = self.expr(operand)?;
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

    fn chain(&mut self, first: &Expr, chain: &[(BinOp, Expr, u32)]) -> R<Exp> {
        let mut acc = self.expr(first)?;
        let mut i = 0;
        while i < chain.len() {
            let (op, rhs, line) = &chain[i];
            self.line = *line;
            // A left operand is loaded once the operator is read, at its
            // line (C Lua's `luaK_infix`), not where its last link ended.
            acc.line = None;
            acc = match op {
                BinOp::And | BinOp::Or => self.and_or(acc, *op, rhs)?,
                BinOp::Concat => {
                    // A run of `..` in one chain goes into one Concat.
                    let mut j = i;
                    while j < chain.len() && chain[j].0 == BinOp::Concat {
                        j += 1;
                    }
                    let operands: Vec<(&Expr, u32)> =
                        chain[i..j].iter().map(|(_, e, l)| (e, *l)).collect();
                    let r = self.concat(acc, &operands)?;
                    i = j;
                    acc = r;
                    continue;
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    self.compare_value(acc, *op, rhs)?
                }
                _ => self.arith(acc, *op, rhs)?,
            };
            i += 1;
        }
        Ok(acc)
    }

    fn arith(&mut self, left: Exp, op: BinOp, rhs: &Expr) -> R<Exp> {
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
        let left_const = matches!(left.e, E::Int(_) | E::Float(_));
        // The left operand is evaluated before the right one.
        let left = if left_const {
            left
        } else {
            let info = left.info.clone();
            let d = self.discharge(left)?;
            Exp {
                e: d.e,
                info,
                tinfo: None,
                line: None,
            }
        };
        let right = self.expr(rhs)?;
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

    /// `first .. rest[0] .. rest[1] ..`, each of `rest` with the line of
    /// the `..` before it. As C Lua: each operand goes to its register when
    /// the `..` after it is read (the last at its end), and the one
    /// `Concat` is at the line of the last `..`, which C Lua makes first.
    fn concat(&mut self, first: Exp, rest: &[(&Expr, u32)]) -> R<Exp> {
        let first_info = first.info.clone();
        let base = self.put_next(first)?;
        let mut infos = vec![first_info];
        for (k, (e, _)) in rest.iter().enumerate() {
            let mut exp = self.expr(e)?;
            infos.push(exp.info.clone());
            exp.line = None;
            self.line = rest.get(k + 1).map_or(e.end_line, |(_, l)| *l);
            self.put_next(exp)?;
        }
        if let Some((_, l)) = rest.last() {
            self.line = *l;
        }
        let n = (rest.len() + 1) as u8;
        let pc = self.emit(Op::Concat {
            a: base,
            b: base,
            n,
        });
        for (i, info) in infos.iter().enumerate() {
            self.name(pc, (i + 1).min(255) as u8, info);
        }
        self.f().free_reg = u32::from(base) + 1;
        Ok(Exp::new(E::Reg(base)))
    }

    fn and_or(&mut self, left: Exp, op: BinOp, rhs: &Expr) -> R<Exp> {
        // A constant that lets the right side decide, as in `k and x` with
        // a true `k`: the value is the right side itself, as C Lua's code
        // has it (so its name stays for messages).
        let truthy = match left.e {
            E::Int(_) | E::Float(_) | E::Str(_) | E::True => Some(true),
            E::Nil | E::False => Some(false),
            _ => None,
        };
        if truthy == Some(op == BinOp::And) {
            // Still one value, as any operand: `3 and f()` is `f`'s first
            // result only.
            let exp = self.expr(rhs)?;
            return if is_multi(&exp.e) {
                self.discharge(exp)
            } else {
                Ok(exp)
            };
        }
        let r = match left.e {
            E::Reg(r) => r,
            _ => self.put_next(left)?,
        };
        // `and` keeps a false left value; `or` keeps a true one.
        self.emit(Op::Test {
            a: r,
            k: op == BinOp::Or,
        });
        let skip = self.jump();
        let right = self.expr(rhs)?;
        let right = self.discharge(right)?;
        self.free_exp(&right.e);
        self.put_in(right, r)?;
        self.patch_here(&[skip]);
        Ok(Exp::new(E::Reg(r)))
    }

    /// The operands of a comparison: a register and an integer that goes
    /// in the instruction, when one side is such an integer and the other
    /// is not a constant (as C Lua); else both as RK, in the order the
    /// instruction takes them.
    fn compare_operands(&mut self, left: Exp, op: BinOp, rhs: &Expr) -> R<Cmp> {
        // A small integer on the left: the comparison turns around (`2 < x`
        // is `x > 2`), unless the right is a constant too.
        if let E::Int(i) = left.e {
            if let Ok(i) = i32::try_from(i) {
                let right = self.expr(rhs)?;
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
        // The left operand is placed first, as a constant or in a register,
        // so it is evaluated first and its register is below the right's
        // (`nil`, booleans, and constants past the constant operands' range
        // need one too).
        let l = self.put_rk(left)?;
        let right = self.expr(rhs)?;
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

    fn compare_value(&mut self, left: Exp, op: BinOp, rhs: &Expr) -> R<Exp> {
        let cmp = self.compare_operands(left, op, rhs)?;
        // As C Lua, the comparison once its right operand is read.
        self.line = rhs.end_line;
        let r = self.reserve(1)?;
        // Jumps when the comparison is true; else loads false.
        self.emit_compare(cmp, true);
        let j = self.jump();
        self.emit(Op::LoadBool { a: r, b: false });
        let skip = self.jump();
        self.patch_here(&[j]);
        self.emit(Op::LoadBool { a: r, b: true });
        self.patch_here(&[skip]);
        Ok(Exp::new(E::Reg(r)))
    }

    // ---- conditions ----

    /// Code that jumps when `cond` is false and falls through when true;
    /// returns the jumps.
    fn cond_false(&mut self, cond: &Expr, test_line: u32) -> R<Vec<usize>> {
        self.jump_if(cond, false, test_line)
    }

    fn cond_true(&mut self, cond: &Expr, test_line: u32) -> R<Vec<usize>> {
        self.jump_if(cond, true, test_line)
    }

    /// Code that jumps when `cond` is `when` and falls through otherwise.
    /// A value is tested at `test_line`, as C Lua tests it when the
    /// statement asks (the `then` of an `if`, the end of a `while`'s
    /// condition); a comparison where it is read.
    fn jump_if(&mut self, cond: &Expr, when: bool, test_line: u32) -> R<Vec<usize>> {
        self.enter()?;
        self.line = cond.line;
        match &cond.kind {
            ExprKind::Nil | ExprKind::False => {
                self.line = test_line;
                return Ok(if when { Vec::new() } else { vec![self.jump()] });
            }
            ExprKind::True | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) => {
                self.line = test_line;
                return Ok(if when { vec![self.jump()] } else { Vec::new() });
            }
            ExprKind::Unary(UnOp::Not, inner) => return self.jump_if(inner, !when, test_line),
            ExprKind::Paren(inner) if !inner.is_multi() => {
                return self.jump_if(inner, when, test_line);
            }
            ExprKind::Chain(first, chain) => {
                let ops: Vec<BinOp> = chain.iter().map(|(op, _, _)| *op).collect();
                if ops.len() == 1
                    && matches!(
                        ops[0],
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    )
                {
                    let mut left = self.expr(first)?;
                    self.line = chain[0].2;
                    left.line = None;
                    let cmp = self.compare_operands(left, ops[0], &chain[0].1)?;
                    // As C Lua, the comparison once its right operand is read.
                    self.line = chain[0].1.end_line;
                    self.emit_compare(cmp, when);
                    return Ok(vec![self.jump()]);
                }
                let all = |o: BinOp| ops.iter().all(|x| *x == o);
                if all(BinOp::And) || all(BinOp::Or) {
                    // `a and b and c`: jumps when false are each part's;
                    // when true, each part but the last skips to the end
                    // if false. `or` is the mirror image.
                    let is_and = all(BinOp::And);
                    let parts: Vec<&Expr> = std::iter::once(&**first)
                        .chain(chain.iter().map(|(_, e, _)| e))
                        .collect();
                    let mut result = Vec::new();
                    let mut skip = Vec::new();
                    let last = parts.len() - 1;
                    for (i, part) in parts.iter().enumerate() {
                        // Each part but the last is tested at the operator
                        // after it, read then.
                        let line = chain.get(i).map_or(test_line, |c| c.2);
                        // `and` with when=false, or `or` with when=true:
                        // every part may decide it.
                        if is_and != when || i == last {
                            result.extend(self.jump_if(part, when, line)?);
                        } else {
                            skip.extend(self.jump_if(part, !when, line)?);
                        }
                    }
                    self.patch_here(&skip);
                    return Ok(result);
                }
            }
            _ => {}
        }
        let mut exp = self.expr(cond)?;
        // Loaded, if it is still to be, where it is tested.
        exp.line = None;
        self.line = test_line;
        let r = self.put_any(exp)?;
        self.free_exp(&E::Reg(r));
        self.emit(Op::Test { a: r, k: when });
        Ok(vec![self.jump()])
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

/// A compile-time constant where it is used: named as C Lua names a
/// loaded constant in messages, a string by its value, others not at all.
fn ctc_exp(k: E) -> Exp {
    match &k {
        E::Str(s) => {
            let s = s.clone();
            Exp::named(k, VarInfo::Constant(s))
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
            let (block, eof) =
                crate::parser::parse_chunk(src.as_bytes(), guard, usize::MAX).unwrap();
            assert!(super::compile(&block, eof, "t".into(), "t".into(), &mut heap, guard).is_ok());
        }
    }
}
