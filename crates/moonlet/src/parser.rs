//! The parser, which compiles as it reads (C Lua's design), after the
//! grammar of §9 of the manual: each construct is turned into code once it
//! is read, through the code generator in `compiler.rs`, with no syntax
//! tree. Nesting is limited so hostile source cannot overflow the stack.

use super::*;
use crate::lexer::{Lexer, Tok, Token};

/// The most nested syntax levels a chunk may have, as C Lua's limit.
const MAX_LEVELS: u32 = 200;

impl BinOp {
    /// Left and right priority, as in the manual's precedence table
    /// (§3.4.8): higher binds tighter; right-associative operators have a
    /// lower right priority.
    fn priority(self) -> (u8, u8) {
        match self {
            BinOp::Or => (1, 1),
            BinOp::And => (2, 2),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => (3, 3),
            BinOp::BOr => (4, 4),
            BinOp::BXor => (5, 5),
            BinOp::BAnd => (6, 6),
            BinOp::Shl | BinOp::Shr => (7, 7),
            BinOp::Concat => (9, 8),
            BinOp::Add | BinOp::Sub => (10, 10),
            BinOp::Mul | BinOp::Div | BinOp::IDiv | BinOp::Mod => (11, 11),
            BinOp::Pow => (14, 13),
        }
    }
}

/// Unary operators bind tighter than every binary one but `^`.
const UNARY_PRIORITY: u8 = 12;

impl From<SyntaxError> for CompileError {
    fn from(e: SyntaxError) -> Self {
        CompileError::Syntax(e)
    }
}

/// Compiles a chunk into its main function, which has one upvalue, `_ENV`.
/// What it builds is charged to `heap` as it grows: past the limit, it
/// fails with the memory error.
pub(crate) fn compile(
    src: &[u8],
    source: String,
    chunkname: String,
    heap: &mut Heap,
    guard: StackGuard,
) -> R<Rc<Proto>> {
    let mut lexer = Lexer::new(src);
    let tok = lexer.next_token()?;
    let mut p = Parser {
        c: Compiler {
            funcs: Vec::new(),
            spare: Vec::new(),
            heap,
            chunk: Rc::new(Chunk {
                source,
                chunkname,
                names: OnceCell::new(),
            }),
            names: Names::default(),
            name_index: HashMap::default(),
            long_strings: HashMap::new(),
            guard,
            line: 1,
            had_jumps: false,
            charged: 0,
            out_of_memory: false,
        },
        last_line: 1,
        lexer,
        tok,
        ahead: None,
        level: 0,
    };
    let result = p.chunk();
    let mut names = std::mem::take(&mut p.c.names);
    names.bytes.shrink_to_fit();
    p.c.chunk.names.get_or_init(|| names);
    // What the functions being compiled were charged, given back: the
    // finished tree is charged whole.
    p.c.heap.mem.release(p.c.charged);
    let proto = result?;
    p.c.heap.add_proto(&proto)?;
    Ok(proto)
}

struct Parser<'a, 'h> {
    /// The code generator, which compiles what is read.
    c: Compiler<'h>,
    /// The line of the last token taken (C Lua's `lastline`): what is
    /// emitted goes there, unless C Lua puts it elsewhere.
    last_line: u32,
    lexer: Lexer<'a>,
    tok: Token,
    ahead: Option<Token>,
    level: u32,
}

fn binop(tok: &Tok) -> Option<BinOp> {
    Some(match tok {
        Tok::Char(b'+') => BinOp::Add,
        Tok::Char(b'-') => BinOp::Sub,
        Tok::Char(b'*') => BinOp::Mul,
        Tok::Char(b'/') => BinOp::Div,
        Tok::Char(b'%') => BinOp::Mod,
        Tok::Char(b'^') => BinOp::Pow,
        Tok::IDiv => BinOp::IDiv,
        Tok::Concat => BinOp::Concat,
        Tok::Char(b'&') => BinOp::BAnd,
        Tok::Char(b'|') => BinOp::BOr,
        Tok::Char(b'~') => BinOp::BXor,
        Tok::Shl => BinOp::Shl,
        Tok::Shr => BinOp::Shr,
        Tok::Eq => BinOp::Eq,
        Tok::Ne => BinOp::Ne,
        Tok::Char(b'<') => BinOp::Lt,
        Tok::Le => BinOp::Le,
        Tok::Char(b'>') => BinOp::Gt,
        Tok::Ge => BinOp::Ge,
        Tok::And => BinOp::And,
        Tok::Or => BinOp::Or,
        _ => return None,
    })
}

fn unop(tok: &Tok) -> Option<UnOp> {
    Some(match tok {
        Tok::Not => UnOp::Not,
        Tok::Char(b'-') => UnOp::Neg,
        Tok::Char(b'#') => UnOp::Len,
        Tok::Char(b'~') => UnOp::BNot,
        _ => return None,
    })
}

impl Parser<'_, '_> {
    /// The chunk: its main function, which has one upvalue, `_ENV`.
    fn chunk(&mut self) -> R<Rc<Proto>> {
        let env = UpvalDesc {
            in_stack: true,
            idx: 0,
            name: self.c.intern(b"_ENV"),
        };
        let main = Func {
            upvals: vec![env],
            ..Func::new(0, true)
        };
        self.c.charge(size_of::<UpvalDesc>());
        self.c.funcs.push(main);
        self.c.open_block(false);
        // A chunk takes varargs (line 1, as C Lua's).
        self.c.emit(Op::VarargPrep { n: 0 });
        if let Err(e) = self.block() {
            // C Lua gives a limit's error at the token where it is passed;
            // the compiler, which reads none, gives it without one.
            return Err(match e {
                CompileError::Syntax(e) if e.near.is_none() && e.message.contains("too many") => {
                    self.error(e.message)
                }
                e => e,
            });
        }
        if self.tok.tok != Tok::Eof {
            return Err(self.expected(&Tok::Eof));
        }
        self.c.f().close_line = self.tok.line;
        self.c.close_block()?;
        self.c.emit(Op::Return {
            a: 0,
            b: 1,
            close: false,
        });
        let func = self.c.funcs.pop().unwrap_or_else(|| Func::new(0, true));
        let proto = self.c.finish(func, 0)?;
        if self.c.out_of_memory {
            return Err(CompileError::Memory);
        }
        Ok(proto)
    }

    // ---- tokens and errors ----

    fn next(&mut self) -> R<()> {
        if self.c.out_of_memory {
            return Err(CompileError::Memory);
        }
        self.last_line = self.tok.line;
        self.c.line = self.last_line;
        self.tok = match self.ahead.take() {
            Some(t) => t,
            None => self.lexer.next_token()?,
        };
        crate::cov::hit_kind(&self.tok.tok);
        Ok(())
    }

    /// Whether the token after the current one is `tok`.
    fn ahead_is(&mut self, tok: &Tok) -> R<bool> {
        if self.ahead.is_none() {
            self.ahead = Some(self.lexer.next_token()?);
        }
        Ok(self.ahead.as_ref().is_some_and(|t| t.tok == *tok))
    }

    /// Runs `f` with what it emits at `line`, as C Lua puts an operator's
    /// instruction at the operator, not at the last token read.
    fn at_line<T>(&mut self, line: u32, f: impl FnOnce(&mut Compiler) -> R<T>) -> R<T> {
        let saved = std::mem::replace(&mut self.c.line, line);
        let result = f(&mut self.c);
        self.c.line = saved;
        result
    }

    /// How an error names the current token.
    fn near(&self) -> String {
        match self.tok.tok {
            // As C Lua's lexer saved it: the delimiters around the contents
            // with their escapes already done (and a long string's first
            // newline gone), not the source text.
            Tok::Str(ref contents) => {
                let src = self.lexer.source();
                let mut text = Vec::with_capacity(contents.len() + 8);
                match src.get(self.tok.start).copied() {
                    Some(b'[') => {
                        let level = src
                            .get(self.tok.start + 1..)
                            .unwrap_or(&[])
                            .iter()
                            .take_while(|&&c| c == b'=')
                            .count();
                        text.push(b'[');
                        text.extend(std::iter::repeat_n(b'=', level));
                        text.push(b'[');
                        text.extend_from_slice(contents);
                        text.push(b']');
                        text.extend(std::iter::repeat_n(b'=', level));
                        text.push(b']');
                    }
                    Some(q) => {
                        text.push(q);
                        text.extend_from_slice(contents);
                        text.push(q);
                    }
                    None => text.extend_from_slice(contents),
                }
                format!("'{}'", crate::text::lossless(&text))
            }
            Tok::Name(_) | Tok::Int(_) | Tok::Float(_) => {
                let src = self.lexer.source();
                let end = self.tok.end.min(src.len());
                format!(
                    "'{}'",
                    crate::text::lossless(&src[self.tok.start.min(end)..end])
                )
            }
            ref other => other.describe(),
        }
    }

    fn error(&self, message: impl Into<String>) -> CompileError {
        let message = message.into();
        crate::cov::hit_message(&message);
        CompileError::Syntax(SyntaxError {
            line: self.tok.line,
            message,
            // A zero byte is token 0 in C Lua, whose message then names
            // no token (`if (token)` in `lexerror`).
            near: (self.tok.tok != Tok::Char(0)).then(|| self.near()),
        })
    }

    /// An error C Lua gives with no token, at the current token's line.
    fn semantic_error(&self, message: impl Into<String>) -> CompileError {
        let message = message.into();
        crate::cov::hit_message(&message);
        CompileError::Syntax(SyntaxError {
            line: self.tok.line,
            message,
            near: None,
        })
    }

    fn expected(&self, tok: &Tok) -> CompileError {
        self.error(format!("{} expected", tok.describe()))
    }

    fn check(&mut self, tok: &Tok) -> R<()> {
        if self.tok.tok == *tok {
            self.next()
        } else {
            Err(self.expected(tok))
        }
    }

    fn test(&mut self, tok: &Tok) -> R<bool> {
        if self.tok.tok != *tok {
            return Ok(false);
        }
        self.next()?;
        Ok(true)
    }

    /// Expects `what`, which closes `who` opened at `line`.
    fn check_match(&mut self, what: &Tok, who: &Tok, line: u32) -> R<()> {
        if self.tok.tok == *what {
            return self.next();
        }
        if line == self.tok.line {
            Err(self.expected(what))
        } else {
            Err(self.error(format!(
                "{} expected (to close {} at line {line})",
                what.describe(),
                who.describe()
            )))
        }
    }

    fn name(&mut self) -> R<Name> {
        let Tok::Name(name) = &self.tok.tok else {
            return Err(self.expected(&Tok::Name(Vec::new())));
        };
        let name: Name = Rc::from(name.as_slice());
        self.next()?;
        Ok(name)
    }

    fn enter(&mut self) -> R<()> {
        self.level += 1;
        STACK_USED.with(|used| used.set(used.get().max(self.c.guard.used())));
        if self.level > MAX_LEVELS || self.c.guard.exhausted() {
            return Err(SyntaxError::stack_overflow().into());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.level -= 1;
    }

    // ---- blocks and statements ----

    fn block_follows(&self) -> bool {
        matches!(
            self.tok.tok,
            Tok::Else | Tok::Elseif | Tok::End | Tok::Eof | Tok::Until
        )
    }

    /// Statements up to the end of a block, and a `return` that ends it.
    fn block(&mut self) -> R<()> {
        while !self.block_follows() {
            self.enter()?;
            if self.tok.tok == Tok::Return {
                self.return_stat()?;
                self.leave();
                return Ok(());
            }
            self.statement()?;
            self.leave();
            // A statement's temporaries end with it.
            let nactive = self.c.nactive();
            self.c.f().free_reg = nactive;
        }
        Ok(())
    }

    // Each statement has its own small function, so one nesting level
    // costs little stack (see `stack_per_level`).
    fn statement(&mut self) -> R<()> {
        let line = self.tok.line;
        match self.tok.tok {
            Tok::Char(b';') => self.next(),
            Tok::If => self.if_stat(line),
            Tok::Do => self.do_stat(line),
            Tok::Local => self.local_stat(),
            Tok::While => self.while_stat(line),
            Tok::For => self.for_stat(line),
            Tok::Repeat => self.repeat_stat(line),
            Tok::Function => self.function_stat(line),
            Tok::Break => {
                self.next()?;
                self.c.break_stat()
            }
            Tok::DbColon => self.label_stat(line),
            Tok::Goto => {
                self.next()?;
                let name = self.name()?;
                // At the name's line, as C Lua's.
                self.c.goto_stat(&name, self.last_line)
            }
            // Only reached when `return` is not where a block may end.
            Tok::Return => Err(self.error("unexpected symbol")),
            _ => self.expr_stat(),
        }
    }

    #[inline(never)]
    fn do_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        self.c.open_block(false);
        self.block()?;
        self.c.close_block()?;
        self.check_match(&Tok::End, &Tok::Do, line)
    }

    #[inline(never)]
    fn if_stat(&mut self, line: u32) -> R<()> {
        let mut to_end = NO_JUMP;
        // `if` or `elseif` is the current token.
        loop {
            self.next()?;
            let cond = self.expr()?;
            self.check(&Tok::Then)?;
            let next = if self.tok.tok == Tok::Break && self.c.fr().blocks.iter().any(|b| b.is_loop)
            {
                self.break_if(cond)?
            } else {
                Some(self.c.jump_if_exp(cond, false)?.f)
            };
            // None: `then break` alone, an arm with no code, which a false
            // condition goes on from.
            if let Some(next) = next {
                self.c.open_block(false);
                self.block()?;
                self.c.close_block()?;
                if matches!(self.tok.tok, Tok::Elseif | Tok::Else) {
                    let jump = self.c.pending_jump();
                    self.c.join(&mut to_end, jump);
                }
                self.c.patch_list_here(next);
            }
            match self.tok.tok {
                Tok::Elseif => continue,
                Tok::Else => {
                    self.next()?;
                    self.c.open_block(false);
                    self.block()?;
                    self.c.close_block()?;
                    break;
                }
                _ => break,
            }
        }
        self.check_match(&Tok::End, &Tok::If, line)?;
        self.c.patch_list_here(to_end);
        Ok(())
    }

    /// `if cond then break`, `break` the current token: the jumps taken
    /// when `cond` is true leave the loop (C Lua's design). If the block
    /// goes on after it, the jump that skips the rest when `cond` is false.
    fn break_if(&mut self, cond: Exp) -> R<Option<u32>> {
        let mut jump = self.c.jump_if_exp(cond, true)?.t;
        self.c.remove_values(jump);
        let mut breaks = Vec::new();
        while jump != NO_JUMP {
            breaks.push(jump as usize);
            jump = self.c.next_jump(jump);
        }
        self.c.add_breaks(breaks);
        self.next()?;
        while self.test(&Tok::Char(b';'))? {}
        if self.block_follows() {
            return Ok(None);
        }
        Ok(Some(self.c.pending_jump()))
    }

    /// `::name::` at `line`, made once the empty statements and labels
    /// after it are read, as C Lua makes it: the last of a run first, at
    /// the end of its block if the block ends there.
    #[inline(never)]
    fn label_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        let name = self.name()?;
        self.check(&Tok::DbColon)?;
        while matches!(self.tok.tok, Tok::Char(b';') | Tok::DbColon) {
            self.enter()?;
            self.statement()?;
            self.leave();
        }
        // Not `until`: the condition is in the scope of the body's locals.
        let last = matches!(self.tok.tok, Tok::Else | Tok::Elseif | Tok::End | Tok::Eof);
        // Its errors at the token after, its code at the last token read.
        let close = self.at_line(self.tok.line, |c| c.label_stat(&name, line, last))?;
        if let Some(a) = close {
            self.c.emit(Op::Close { a });
        }
        Ok(())
    }

    #[inline(never)]
    fn while_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        let start = self.c.label_here();
        let cond = self.expr()?;
        let exits = self.c.jump_if_exp(cond, false)?.f;
        self.check(&Tok::Do)?;
        self.c.open_block(true);
        self.c.open_block(false);
        self.block()?;
        self.c.close_block()?;
        let back = self.c.jump();
        self.c.patch(back, start);
        self.check_match(&Tok::End, &Tok::While, line)?;
        // As C Lua: what a break leaves is closed at the loop's end, which
        // a false condition jumps past.
        self.c.close_block()?;
        self.c.patch_list_here(exits);
        Ok(())
    }

    #[inline(never)]
    fn repeat_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        let start = self.c.label_here();
        self.c.open_block(true);
        self.c.open_block(false);
        self.block()?;
        self.check_match(&Tok::Until, &Tok::Repeat, line)?;
        // In the body's scope.
        let cond = self.expr()?;
        let body = self.c.fr().blocks.last();
        if body.is_some_and(|b| b.has_upval || b.has_tbc) {
            // What the body captured or is to close is closed before it
            // goes round again.
            let level = self.c.level(body.map_or(0, |b| b.nactive));
            let exits = self.c.jump_if_exp(cond, true)?.t;
            self.c.emit(Op::Close { a: level as u8 });
            let back = self.c.jump();
            self.c.patch(back, start);
            self.c.patch_list_here(exits);
        } else {
            let back = self.c.jump_if_exp(cond, false)?.f;
            self.c.patch_list(back, start, None, start);
        }
        self.c.close_block()?;
        self.c.close_block()
    }

    #[inline(never)]
    fn for_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        let first = self.name()?;
        match self.tok.tok {
            Tok::Char(b'=') => self.num_for(first, line),
            Tok::Char(b',') | Tok::In => self.gen_for(first, line),
            _ => Err(self.error("'=' or 'in' expected")),
        }
    }

    /// `for var = start, limit, step do`, `=` the current token.
    fn num_for(&mut self, var: Name, line: u32) -> R<()> {
        // Its state and its variable.
        self.declare(4)?;
        self.next()?;
        self.c.open_block(true);
        let base = self.c.fr().free_reg as u8;
        // Three hidden registers: start, limit (then the count), step,
        // each loaded where it ends (no step: 1, where the limit ends).
        let start = self.expr()?;
        self.c.put_next(start)?;
        self.check(&Tok::Char(b','))?;
        let limit = self.expr()?;
        self.c.put_next(limit)?;
        if self.test(&Tok::Char(b','))? {
            let step = self.expr()?;
            self.c.put_next(step)?;
        } else {
            let r = self.c.reserve(1)?;
            self.c.emit(Op::LoadInt { a: r, i: 1 });
        }
        for _ in 0..3 {
            self.c
                .add_local(Rc::from(&b"(for state)"[..]), Attrib::None);
        }
        self.check(&Tok::Do)?;
        let prep = self.c.emit(Op::ForPrep { a: base, off: 0 });
        let body_start = self.c.label_here();
        // A block for the loop's variable, and in it one for the
        // statements (a break leaves the latter's variables only if it
        // comes after them).
        self.c.open_block(false);
        self.c.reserve(1)?;
        self.c.add_local(var, Attrib::None);
        self.c.open_block(false);
        self.block()?;
        self.c.close_block()?;
        self.c.close_block()?;
        let lp = self.at_line(line, |c| Ok(c.emit(Op::ForLoop { a: base, off: 0 })))?;
        let f = self.c.f();
        if let Some(Op::ForPrep { off, .. }) = f.code.get_mut(prep) {
            *off = (lp - prep) as i32;
        }
        if let Some(Op::ForLoop { off, .. }) = f.code.get_mut(lp) {
            *off = (lp + 1 - body_start) as i32;
        }
        self.check_match(&Tok::End, &Tok::For, line)?;
        self.c.close_block()
    }

    /// `for names in values do`, the first name read.
    fn gen_for(&mut self, first: Name, line: u32) -> R<()> {
        let mut names = vec![first];
        // Its state and its variables.
        self.declare(5)?;
        while self.test(&Tok::Char(b','))? {
            names.push(self.name()?);
            self.declare(4 + names.len())?;
        }
        self.check(&Tok::In)?;
        let in_line = self.tok.line;
        self.c.open_block(true);
        let base = self.c.fr().free_reg as u8;
        // Four hidden registers: iterator, state, control, closing value.
        let (n, last) = self.exp_list(4)?;
        self.adjust(n, Some(last), 4)?;
        for _ in 0..4 {
            self.c
                .add_local(Rc::from(&b"(for state)"[..]), Attrib::None);
        }
        self.c.f().needs_close = true;
        if let Some(b) = self.c.f().blocks.last_mut() {
            b.has_tbc = true;
        }
        self.check(&Tok::Do)?;
        let prep = self.c.emit(Op::TForPrep { a: base, off: 0 });
        let state = Some((NameKind::Local, Rc::from(&b"(for state)"[..])));
        self.c.name(prep, 0, &state);
        let body_start = self.c.label_here();
        // As in `num_for`.
        self.c.open_block(false);
        self.c.reserve(names.len() as u32)?;
        let nvars = names.len() as u8;
        for name in names {
            self.c.add_local(name, Attrib::None);
        }
        self.c.open_block(false);
        self.block()?;
        self.c.close_block()?;
        self.c.close_block()?;
        let (call, lp) = self.at_line(in_line, |c| {
            let call = c.label_here();
            let pc = c.emit(Op::TForCall { a: base, c: nvars });
            c.name(
                pc,
                0,
                &Some((NameKind::ForIterator, Rc::from(&b"for iterator"[..]))),
            );
            Ok((call, c.emit(Op::TForLoop { a: base, off: 0 })))
        })?;
        let f = self.c.f();
        if let Some(Op::TForPrep { off, .. }) = f.code.get_mut(prep) {
            *off = (call - prep - 1) as i32;
        }
        if let Some(Op::TForLoop { off, .. }) = f.code.get_mut(lp) {
            *off = (lp + 1 - body_start) as i32;
        }
        self.check_match(&Tok::End, &Tok::For, line)?;
        self.c.close_block()
    }

    /// `function name.field:method body`, at `line`.
    #[inline(never)]
    fn function_stat(&mut self, line: u32) -> R<()> {
        self.next()?;
        let name = self.name()?;
        let mut target = self.c.single_var(&name)?;
        // A `<const>` local, which is its value: it cannot be assigned.
        let mut constant = is_constant(&target.e);
        let mut method = false;
        while matches!(self.tok.tok, Tok::Char(b'.' | b':')) && !method {
            constant = false;
            method = self.tok.tok == Tok::Char(b':');
            target = self.field(target)?;
        }
        let idx = self.body(method, line)?;
        let r = self.c.reserve(1)?;
        self.c.emit(Op::Closure { a: r, idx });
        // As C Lua: checked from the token after the body's `end`, stored
        // at the function's line.
        self.c.line = self.tok.line;
        if constant {
            return Err(self.c.const_error(&name));
        }
        self.c.check_assignable(&target)?;
        self.at_line(line, |c| c.store(target, Exp::new(E::Reg(r))))
    }

    /// `local function name body`, `function` read.
    fn local_function(&mut self) -> R<()> {
        let name = self.name()?;
        self.declare(1)?;
        // As C Lua: defined at the token after the name; in scope in its
        // own body, for recursion.
        let line = self.tok.line;
        let r = self.c.reserve(1)?;
        self.c.add_local(name, Attrib::None);
        let idx = self.body(false, line)?;
        self.c.emit(Op::Closure { a: r, idx });
        // A debugger sees it once it has its value (C Lua's `localfunc`).
        let f = self.c.f();
        let pc = f.code.len() as u32;
        let var = f.actives.last().and_then(|l| l.locvar);
        if let Some(v) = var.and_then(|i| f.locvars.get_mut(i)) {
            v.start_pc = pc;
        }
        Ok(())
    }

    /// A function's parameters and body, defined at `line`, `(` the
    /// current token; with `method`, `self` first. Its index among the
    /// enclosing function's, its closure still to make.
    #[inline(never)]
    fn body(&mut self, method: bool, line: u32) -> R<u32> {
        let func = match self.c.spare.pop() {
            Some(f) => Func {
                code: f.code,
                lines: f.lines,
                consts: f.consts,
                const_map: f.const_map,
                protos: f.protos,
                upvals: f.upvals,
                names: f.names,
                actives: f.actives,
                locvars: f.locvars,
                blocks: f.blocks,
                labels: f.labels,
                gotos: f.gotos,
                ..Func::new(line, false)
            },
            None => Func::new(line, false),
        };
        self.c.funcs.push(func);
        self.c.open_block(false);
        if method {
            self.c.add_local(Rc::from(&b"self"[..]), Attrib::None);
        }
        self.check(&Tok::Char(b'('))?;
        let mut vararg = false;
        while self.tok.tok != Tok::Char(b')') {
            if self.test(&Tok::Dots)? {
                vararg = true;
                break;
            }
            let Tok::Name(_) = self.tok.tok else {
                return Err(self.error("<name> or '...' expected"));
            };
            let name = self.name()?;
            self.declare(1)?;
            self.c.add_local(name, Attrib::None);
            if !self.test(&Tok::Char(b','))? {
                break;
            }
            // A name or `...` must follow.
            if self.tok.tok == Tok::Char(b')') {
                return Err(self.error("<name> or '...' expected"));
            }
        }
        // The function's first instruction, at its line.
        self.at_line(line, |c| c.params_done(vararg))?;
        self.check(&Tok::Char(b')'))?;
        self.block()?;
        let end_line = self.tok.line;
        self.check_match(&Tok::End, &Tok::Function, line)?;
        self.c.close_function(end_line, self.tok.line)
    }

    #[inline(never)]
    fn local_stat(&mut self) -> R<()> {
        self.next()?;
        if self.test(&Tok::Function)? {
            return self.local_function();
        }
        let mut names = Vec::new();
        let mut close = None;
        loop {
            let name = self.name()?;
            self.declare(names.len() + 1)?;
            let attrib = if self.test(&Tok::Char(b'<'))? {
                let attrib = self.name()?;
                self.check(&Tok::Char(b'>'))?;
                match &*attrib {
                    b"const" => Attrib::Const,
                    b"close" if close.is_none() => {
                        close = Some((names.len(), name.clone()));
                        Attrib::Close
                    }
                    b"close" => {
                        let message = "multiple to-be-closed variables in local list";
                        return Err(self.semantic_error(message));
                    }
                    other => {
                        let other = crate::text::lossless(other);
                        return Err(self.semantic_error(format!("unknown attribute '{other}'")));
                    }
                }
            } else {
                Attrib::None
            };
            names.push((name, attrib));
            if !self.test(&Tok::Char(b','))? {
                break;
            }
        }
        let want = names.len();
        // As C Lua: with as many values as names, a last `<const>` whose
        // value is known now takes no register.
        let mut constant = None;
        if self.test(&Tok::Char(b'='))? {
            let (n, last) = self.exp_list(want)?;
            match names.last() {
                Some((_, Attrib::Const))
                    if n == want
                        && !last.has_jumps()
                        && !self.c.had_jumps
                        && is_constant(&last.e) =>
                {
                    constant = Some(last.e);
                }
                _ => self.adjust(n, Some(last), want)?,
            }
        } else {
            self.adjust(0, None, want)?;
        }
        let base = self.c.nactive();
        let constant = match constant {
            Some(k) => names.pop().map(|(name, _)| (name, k)),
            None => None,
        };
        for (name, attrib) in names {
            self.c.add_local(name, attrib);
        }
        if let Some((name, k)) = constant {
            self.c.add_ctc(name, k);
        }
        if let Some((i, name)) = close {
            self.c.tbc((base + i as u32) as u8, name);
        }
        Ok(())
    }

    /// Checks that `n` locals more fit the function being read, counted as
    /// C Lua counts them: when declared, before they are in scope.
    fn declare(&self, n: usize) -> R<()> {
        if self.c.fr().actives.len() + n <= MAX_LOCALS {
            return Ok(());
        }
        let where_ = self.c.where_();
        Err(self.error(format!(
            "too many local variables (limit is {MAX_LOCALS}) in {where_}"
        )))
    }

    /// An assignment, or a call as a statement.
    #[inline(never)]
    fn expr_stat(&mut self) -> R<()> {
        let (mut target, mut kind) = self.suffixed_expr()?;
        if !matches!(self.tok.tok, Tok::Char(b'=' | b',')) {
            return match target.e {
                E::Call(_) => self.c.set_returns(&target, 0),
                _ => Err(self.error("syntax error")),
            };
        }
        // The targets before the last.
        let mut lhs = Vec::new();
        loop {
            // Checked at the token after it, as C Lua checks it.
            self.c.line = self.tok.line;
            match kind {
                Target::No => return Err(self.error("syntax error")),
                Target::Const(name) => return Err(self.c.const_error(&name)),
                Target::Var => self.c.check_assignable(&target)?,
            }
            self.c.line = self.last_line;
            // A local or upvalue an earlier target uses as a table or key
            // is copied before the assignment changes it.
            match target.e {
                E::Local(r) => self.c.check_conflict(&mut lhs, r)?,
                E::Upval(up) => self.c.check_conflict_up(&mut lhs, up)?,
                _ => {}
            }
            if !self.test(&Tok::Char(b','))? {
                break;
            }
            // Each target is a nested level in C Lua.
            if lhs.len() as u32 + 1 + self.level >= MAX_LEVELS {
                return Err(SyntaxError::stack_overflow().into());
            }
            lhs.push(target);
            (target, kind) = self.suffixed_expr()?;
        }
        self.check(&Tok::Char(b'='))?;
        let base = self.c.fr().free_reg;
        let want = lhs.len() + 1;
        let (n, last) = self.exp_list(want)?;
        if want == 1 && n == 1 {
            // Stored straight from where it is, as C Lua does.
            if is_multi(&last.e) {
                self.c.set_returns(&last, 1)?;
            }
            return self.c.store(target, last);
        }
        self.adjust(n, Some(last), want)?;
        lhs.push(target);
        for (i, target) in lhs.into_iter().enumerate().rev() {
            let r = (base + i as u32) as u8;
            self.c.store(target, Exp::new(E::Reg(r)))?;
        }
        Ok(())
    }

    #[inline(never)]
    fn return_stat(&mut self) -> R<()> {
        self.next()?;
        let first = self.c.fr().free_reg as u8;
        if self.block_follows() || self.tok.tok == Tok::Char(b';') {
            self.c.emit(Op::Return {
                a: first,
                b: 1,
                close: false,
            });
        } else {
            let (n, last) = self.exp_list(usize::MAX)?;
            self.return_values(first, n, last)?;
        }
        self.test(&Tok::Char(b';'))?;
        Ok(())
    }

    /// The return of `n` values, the first in `first`, all but `last` in
    /// their registers; at the last token read, as C Lua returns.
    fn return_values(&mut self, first: u8, n: usize, last: Exp) -> R<()> {
        let open = is_multi(&last.e);
        let in_tbc = self.c.fr().blocks.iter().any(|b| b.has_tbc);
        if let (1, E::Call(pc), false) = (n, &last.e, in_tbc) {
            let pc = *pc;
            if let Some(op) = self.c.f().code.get_mut(pc) {
                if let Op::Call { a, b, .. } = *op {
                    *op = Op::TailCall { a, b };
                    // Run only after a library function, which C Lua's tail
                    // call returns from at once: its line, so a line hook
                    // sees nothing more.
                    let line = self.c.fr().lines.get(pc).copied().unwrap_or(self.last_line);
                    return self.at_line(line, |c| {
                        c.emit(Op::Return {
                            a,
                            b: 0,
                            close: false,
                        });
                        Ok(())
                    });
                }
            }
        }
        let (a, b) = match (n, open) {
            (1, false) => (self.c.put_any(last)?, 2),
            (_, false) => {
                self.c.put_next(last)?;
                (first, n as u8 + 1)
            }
            (_, true) => {
                self.c.set_returns(&last, -1)?;
                let a = match (n, &last.e) {
                    (1, E::Call(pc)) => match self.c.fr().code.get(*pc) {
                        Some(Op::Call { a, .. }) => *a,
                        _ => 0,
                    },
                    (1, _) => (self.c.fr().free_reg - 1) as u8,
                    _ => first,
                };
                (a, 0)
            }
        };
        self.c.emit(Op::Return { a, b, close: false });
        Ok(())
    }

    /// Expressions separated by commas: each but the last into the next
    /// register once the comma after it is read (those past `want` are
    /// evaluated and dropped). Their count, and the last, still to place.
    fn exp_list(&mut self, want: usize) -> R<(usize, Exp)> {
        let mut n = 0;
        loop {
            // Whether this one still had jumps, for `local_stat`; not in
            // `expr`, where a part in parentheses would forget an earlier
            // part's.
            self.c.had_jumps = false;
            let exp = self.expr()?;
            n += 1;
            if !self.test(&Tok::Char(b','))? {
                return Ok((n, exp));
            }
            if n <= want {
                self.c.put_next(exp)?;
            } else {
                self.c.drop_value(exp)?;
            }
        }
    }

    /// The last of `n` values (none: no expressions) into the registers of
    /// `want`: a call or `...` gives what is missing, nil does for anything
    /// else; past `want`, it is evaluated and dropped.
    fn adjust(&mut self, n: usize, last: Option<Exp>, want: usize) -> R<()> {
        if let Some(exp) = last {
            if is_multi(&exp.e) {
                let extra = want as i32 - (n as i32 - 1);
                if extra > 0 {
                    // A call's base register, or the one set_returns
                    // reserves for `...`, holds the first value.
                    self.c.set_returns(&exp, extra)?;
                    self.c.reserve(extra as u32 - 1)?;
                } else if let E::Call(pc) = exp.e {
                    // No result wanted: the base register is free again.
                    if let Some(Op::Call { c, .. }) = self.c.f().code.get_mut(pc) {
                        *c = 1;
                    }
                    self.c.f().free_reg -= 1;
                } else if let E::Vararg(pc) = exp.e {
                    let a = self.c.fr().free_reg as u8;
                    if let Some(Op::Vararg { a: va, n }) = self.c.f().code.get_mut(pc) {
                        *va = a;
                        *n = 1;
                    }
                }
                return Ok(());
            }
            if n <= want {
                self.c.put_next(exp)?;
            } else {
                self.c.drop_value(exp)?;
            }
        }
        if n < want {
            let missing = (want - n) as u32;
            let from = self.c.reserve(missing)?;
            self.c.load_nil(from, missing);
        }
        Ok(())
    }

    // ---- expressions ----

    fn expr(&mut self) -> R<Exp> {
        self.subexpr(0)
    }

    /// An expression whose operators bind tighter than `limit`: a chain of
    /// them is read in a loop, so only right operands nest.
    fn subexpr(&mut self, limit: u8) -> R<Exp> {
        self.enter()?;
        let mut left = match unop(&self.tok.tok) {
            Some(op) => {
                let line = self.tok.line;
                self.next()?;
                let operand = self.subexpr(UNARY_PRIORITY)?;
                self.prefix(op, operand, line)?
            }
            None => self.simple_expr()?,
        };
        while let Some(op) = binop(&self.tok.tok) {
            let (left_priority, right_priority) = op.priority();
            if left_priority <= limit {
                break;
            }
            let line = self.tok.line;
            self.next()?;
            left = self.infix(op, left)?;
            let right = self.subexpr(right_priority)?;
            left = self.posfix(op, left, right, line)?;
        }
        self.leave();
        Ok(left)
    }

    /// A unary operator, its operand read; `line` is the operator's.
    fn prefix(&mut self, op: UnOp, operand: Exp, line: u32) -> R<Exp> {
        if op == UnOp::Not {
            return self.c.negate(operand, line);
        }
        let operand = self.c.settle(operand)?;
        let operand = self.c.discharge(operand)?;
        self.at_line(line, |c| c.unary_op(op, operand))
    }

    /// A binary operator's left operand, once the operator is read.
    fn infix(&mut self, op: BinOp, left: Exp) -> R<Exp> {
        match op {
            BinOp::And | BinOp::Or => self.c.and_or_left(left, op == BinOp::And),
            BinOp::Concat => {
                let info = left.info.clone();
                let r = self.c.put_next(left)?;
                Ok(Exp {
                    info,
                    ..Exp::new(E::Reg(r))
                })
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let left = self.c.settle(left)?;
                self.c.compare_left(left)
            }
            _ => {
                let left = self.c.settle(left)?;
                self.c.arith_left(left)
            }
        }
    }

    /// A binary operator, both operands read; `line` is the operator's.
    fn posfix(&mut self, op: BinOp, left: Exp, right: Exp, line: u32) -> R<Exp> {
        match op {
            BinOp::And | BinOp::Or => self.c.and_or_right(left, right, op == BinOp::And),
            BinOp::Concat => self.c.concat_right(left, right, line),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let right = self.c.settle(right)?;
                let right = self.c.discharge(right)?;
                let cmp = self.at_line(line, |c| c.compare_right(left, op, right))?;
                // Jumps when it is true; see `jump_if_exp` and `put_in`.
                self.c.emit_compare(cmp, true);
                Ok(Exp::new(E::Jmp(self.c.pending_jump() as usize)))
            }
            _ => {
                let right = self.c.settle(right)?;
                let right = self.c.discharge(right)?;
                self.at_line(line, |c| c.arith_right(left, op, right))
            }
        }
    }

    fn simple_expr(&mut self) -> R<Exp> {
        let exp = match &self.tok.tok {
            Tok::Int(i) => Exp::new(E::Int(*i)),
            Tok::Float(x) => Exp::new(E::Float(*x)),
            Tok::Str(s) => {
                let s: Rc<[u8]> = Rc::from(s.as_slice());
                Exp::named(E::Str(s.clone()), (NameKind::Constant, s))
            }
            Tok::Nil => Exp::new(E::Nil),
            Tok::True => Exp::new(E::True),
            Tok::False => Exp::new(E::False),
            Tok::Dots => {
                if !self.c.fr().vararg {
                    return Err(self.error("cannot use '...' outside a vararg function"));
                }
                self.next()?;
                let pc = self.c.emit(Op::Vararg { a: 0, n: 2 });
                return Ok(Exp::new(E::Vararg(pc)));
            }
            Tok::Char(b'{') => return self.table(),
            Tok::Function => {
                self.next()?;
                // As C Lua: defined at the token after `function`.
                let idx = self.body(false, self.tok.line)?;
                let r = self.c.reserve(1)?;
                self.c.emit(Op::Closure { a: r, idx });
                return Ok(Exp::new(E::Reg(r)));
            }
            _ => return Ok(self.suffixed_expr()?.0),
        };
        self.next()?;
        Ok(exp)
    }

    /// A name or an expression in parentheses, and whether it may be
    /// assigned.
    fn primary_expr(&mut self) -> R<(Exp, Target)> {
        match self.tok.tok {
            Tok::Name(_) => {
                let name = self.name()?;
                let exp = self.c.single_var(&name)?;
                if is_constant(&exp.e) {
                    return Ok((exp, Target::Const(name)));
                }
                Ok((exp, Target::Var))
            }
            Tok::Char(b'(') => {
                let line = self.tok.line;
                self.next()?;
                let exp = self.expr()?;
                self.check_match(&Tok::Char(b')'), &Tok::Char(b'('), line)?;
                // Parentheses keep one value only.
                if !is_multi(&exp.e) {
                    return Ok((exp, Target::No));
                }
                Ok((Exp::new(self.c.discharge(exp)?.e), Target::No))
            }
            _ => Err(self.error("unexpected symbol")),
        }
    }

    /// A primary expression and its chain of fields, indexes and calls,
    /// and what it is as a target.
    fn suffixed_expr(&mut self) -> R<(Exp, Target)> {
        let (mut exp, mut kind) = self.primary_expr()?;
        loop {
            match self.tok.tok {
                Tok::Char(b'.' | b'[') => {
                    exp = self.field(exp)?;
                    kind = Target::Var;
                }
                Tok::Char(b':') => {
                    self.next()?;
                    let name = self.name()?;
                    let base = self.c.method(exp, &name)?;
                    exp = self.call_args(base, 1, Some((NameKind::Method, name)))?;
                    kind = Target::No;
                }
                Tok::Char(b'(' | b'{') | Tok::Str(_) => {
                    let info = exp.info.clone();
                    let base = self.c.put_next(exp)?;
                    exp = self.call_args(base, 0, info)?;
                    kind = Target::No;
                }
                _ => return Ok((exp, kind)),
            }
        }
    }

    /// The arguments after the function in `base` (`extra` of them there
    /// already, as `self`), and the call, at its first token's line. Each
    /// argument goes to its register once the comma after it is read, the
    /// last once the `)` is.
    #[inline(never)]
    fn call_args(&mut self, base: u8, extra: u32, info: Option<VarInfo>) -> R<Exp> {
        let line = self.tok.line;
        let mut nargs = extra;
        let mut open = false;
        match &self.tok.tok {
            Tok::Str(s) => {
                let s: Rc<[u8]> = Rc::from(s.as_slice());
                self.next()?;
                self.c
                    .put_next(Exp::named(E::Str(s.clone()), (NameKind::Constant, s)))?;
                nargs += 1;
            }
            Tok::Char(b'(') => {
                self.next()?;
                let args = if self.tok.tok == Tok::Char(b')') {
                    None
                } else {
                    Some(self.exp_list(usize::MAX)?)
                };
                self.check_match(&Tok::Char(b')'), &Tok::Char(b'('), line)?;
                if let Some((n, last)) = args {
                    nargs += n as u32 - 1;
                    if is_multi(&last.e) {
                        self.c.set_returns(&last, -1)?;
                        open = true;
                    } else {
                        self.c.put_next(last)?;
                        nargs += 1;
                    }
                }
            }
            Tok::Char(b'{') => {
                let t = self.table()?;
                self.c.put_next(t)?;
                nargs += 1;
            }
            _ => return Err(self.error("function arguments expected")),
        }
        let b = if open { 0 } else { (nargs + 1) as u8 };
        Ok(self.c.call(base, b, info, line))
    }

    /// `exp.name`, `exp:name` (in a function's name) or `exp[key]`, the
    /// `.`, `:` or `[` the current token. As C Lua: the table goes to a
    /// register before the key is read (an upvalue stays one).
    fn field(&mut self, exp: Exp) -> R<Exp> {
        let exp = if exp.has_jumps() || !matches!(exp.e, E::Upval(_) | E::Local(_) | E::Reg(_)) {
            self.c.put_any_named(exp)?
        } else {
            exp
        };
        let bracket = self.tok.tok == Tok::Char(b'[');
        self.next()?;
        if !bracket {
            let key = Exp::new(E::Str(self.name()?));
            return self.c.index(exp, key);
        }
        let key = self.expr()?;
        let key = self.c.settle(key)?;
        let key = self.c.discharge(key)?;
        self.check(&Tok::Char(b']'))?;
        self.c.index(exp, key)
    }

    /// A table constructor, `{` the current token: the table, in a new
    /// register. As C Lua: it is made before the `{` is read and sized at
    /// the `}`; an item goes to its register when the next field starts
    /// (or at the `}`), and to the table by fifties.
    #[inline(never)]
    fn table(&mut self) -> R<Exp> {
        let line = self.tok.line;
        let t = self.c.reserve(1)?;
        let pc = self.c.emit(Op::NewTable {
            a: t,
            arr: 0,
            hash: 0,
        });
        self.next()?;
        let (mut items, mut pairs, mut stored) = (0u32, 0u32, 0u32);
        let mut last: Option<Exp> = None;
        while self.tok.tok != Tok::Char(b'}') {
            if let Some(item) = last.take() {
                self.c.put_next(item)?;
                if items - stored == ITEMS_PER_FLUSH {
                    self.set_list(t, stored, items - stored);
                    stored = items;
                }
            }
            let named = matches!(self.tok.tok, Tok::Name(_)) && self.ahead_is(&Tok::Char(b'='))?;
            if named || self.tok.tok == Tok::Char(b'[') {
                self.pair(t)?;
                pairs += 1;
            } else {
                last = Some(self.expr()?);
                items += 1;
            }
            if !(self.test(&Tok::Char(b','))? || self.test(&Tok::Char(b';'))?) {
                break;
            }
        }
        self.check_match(&Tok::Char(b'}'), &Tok::Char(b'{'), line)?;
        match last {
            // Its values go to the table up to the top, from where the
            // items before it end.
            Some(item) if is_multi(&item.e) => {
                self.c.set_returns(&item, -1)?;
                items -= 1;
                self.set_list(t, stored, 0);
            }
            Some(item) => {
                self.c.put_next(item)?;
                self.set_list(t, stored, items - stored);
            }
            None if items > stored => self.set_list(t, stored, items - stored),
            None => {}
        }
        if let Some(Op::NewTable { arr, hash, .. }) = self.c.f().code.get_mut(pc) {
            *arr = items.min(u32::from(u16::MAX)) as u16;
            *hash = pairs.min(u32::from(u16::MAX)) as u16;
        }
        Ok(Exp::new(E::Reg(t)))
    }

    /// Stores `n` items (0: up to the top) of the table in `t` after its
    /// first `stored`; its register is the last one used again.
    fn set_list(&mut self, t: u8, stored: u32, n: u32) {
        self.c.emit(Op::SetList {
            a: t,
            n: n as u8,
            start: stored,
        });
        self.c.f().free_reg = u32::from(t) + 1;
    }

    /// `name = value` or `[key] = value` in the constructor of the table
    /// in `t`. As C Lua: a variable key loaded where it ends, the key in a
    /// register at the `=`, the value stored once it is read.
    fn pair(&mut self, t: u8) -> R<()> {
        let key = if self.test(&Tok::Char(b'['))? {
            let key = self.expr()?;
            let key = self.c.settle(key)?;
            let key = self.c.discharge(key)?;
            self.check(&Tok::Char(b']'))?;
            key
        } else {
            Exp::new(E::Str(self.name()?))
        };
        self.check(&Tok::Char(b'='))?;
        let key = self.c.put_rk(key)?;
        let value = self.expr()?;
        let value = self.c.put_rk(value)?;
        self.c.emit(Op::SetTable { t, key, v: value });
        self.c.free_rks(key, value);
        Ok(())
    }
}

/// What an expression is as the target of an assignment.
enum Target {
    No,
    Var,
    /// A `<const>` local, named: the expression is its value.
    Const(Name),
}

thread_local! {
    /// The most stack a parse used, for `stack_per_level`.
    static STACK_USED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `src` compiled in `lua`'s heap, from the chunk `t`.
    fn compile_in(lua: &crate::Lua, src: &str) -> R<Rc<Proto>> {
        let mut vm = lua.inner.vm.borrow_mut();
        compile(
            src.as_bytes(),
            "t".into(),
            "t".into(),
            &mut vm.heap,
            StackGuard::new(),
        )
    }

    fn compiled(lua: &crate::Lua, src: &str) -> Rc<Proto> {
        compile_in(lua, src).unwrap_or_else(|e| panic!("{src:?}: {}", message(&Err(e))))
    }

    /// Syntax errors and those found compiling, as C Lua gives them
    /// (checked with lua5.4).
    #[test]
    fn errors_are_c_luas() {
        let lua = crate::Lua::new();
        for (src, error) in [
            ("x = = 1", "1: unexpected symbol near '='"),
            ("x", "1: syntax error near <eof>"),
            ("f() = 1", "1: syntax error near '='"),
            ("if x then", "1: 'end' expected near <eof>"),
            (
                "if x then\n\n",
                "3: 'end' expected (to close 'if' at line 1) near <eof>",
            ),
            ("x = (1", "1: ')' expected near <eof>"),
            ("local function 1", "1: <name> expected near '1'"),
            ("for i do", "1: '=' or 'in' expected near 'do'"),
            ("local x <foo> = 1", "1: unknown attribute 'foo'"),
            (
                "function f() return ... end",
                "1: cannot use '...' outside a vararg function near '...'",
            ),
            ("return 1 x = 2", "1: <eof> expected near 'x'"),
            ("f 1", "1: syntax error near '1'"),
            ("x = 'abc", "1: unfinished string near <eof>"),
            ("x = 'abc\ny'", "1: unfinished string near ''abc'"),
            ("x = 3x", "1: malformed number near '3x'"),
            ("a.b:c = 1", "1: function arguments expected near '='"),
            (
                "local a <close>, b <close>",
                "1: multiple to-be-closed variables in local list",
            ),
            ("x = 1 \"abc", "1: unfinished string near <eof>"),
            (
                "x = [[abc",
                "1: unfinished long string (starting at line 1) near <eof>",
            ),
            (
                "x = 1 --[[ abc",
                "1: unfinished long comment (starting at line 1) near <eof>",
            ),
            ("return 3x", "1: malformed number near '3x'"),
            ("return \"\\q\"", "1: invalid escape sequence near '\"\\q'"),
            (
                "return f \"\\xZZ\"",
                "1: hexadecimal digit expected near '\"\\xZ'",
            ),
            (
                "local t = {\"\\u{110000000}\"}",
                "1: UTF-8 value too large near '\"\\u{110000000'",
            ),
            ("return \"\\u12\"", "1: missing '{' near '\"\\u1'"),
            ("return \"\\u{12\"", "1: missing '}' near '\"\\u{12\"'"),
            (
                "goto \"\\256\"",
                "1: decimal escape too large near '\"\\256\"'",
            ),
            ("x = [==x", "1: invalid long string delimiter near '[=='"),
            (
                "local function f() return 1 end \"\\q\"",
                "1: invalid escape sequence near '\"\\q'",
            ),
            (
                "if x then \"\\q\" end",
                "1: invalid escape sequence near '\"\\q'",
            ),
            ("x = 1 = \"\\q\"", "1: unexpected symbol near '='"),
            ("(a) = 1", "1: syntax error near '='"),
            ("(a.b) = 1", "1: syntax error near '='"),
            ("a, f() = 1, 2", "1: syntax error near '='"),
            ("a, (b) = 1, 2", "1: syntax error near '='"),
            (
                "if x then else elseif y then end",
                "1: 'end' expected near 'elseif'",
            ),
            (
                "x = (1\n\n",
                "3: ')' expected (to close '(' at line 1) near <eof>",
            ),
            ("return return", "1: unexpected symbol near 'return'"),
            ("local 1", "1: <name> expected near '1'"),
            ("local a, = 1", "1: <name> expected near '='"),
            ("do end end", "1: <eof> expected near 'end'"),
            ("a.b.c", "1: syntax error near <eof>"),
            ("x.y =", "1: unexpected symbol near <eof>"),
            ("x = 1 +", "1: unexpected symbol near <eof>"),
            ("x = not", "1: unexpected symbol near <eof>"),
            ("x = a[1", "1: ']' expected near <eof>"),
            ("x = a.1", "1: unexpected symbol near '.1'"),
            ("f(1,)", "1: unexpected symbol near ')'"),
            ("f(1 2)", "1: ')' expected near '2'"),
            ("x = ...[1]", "1: unexpected symbol near '['"),
            ("local a = 1 = 2", "1: unexpected symbol near '='"),
            ("if x == then end", "1: unexpected symbol near 'then'"),
            ("elseif", "1: <eof> expected near 'elseif'"),
            ("x = )", "1: unexpected symbol near ')'"),
            ("x = 1 .. ", "1: unexpected symbol near <eof>"),
            ("a:b", "1: function arguments expected near <eof>"),
            ("a:b.c()", "1: function arguments expected near '.'"),
            ("function f( end", "1: <name> or '...' expected near 'end'"),
            ("function f(a,) end", "1: <name> or '...' expected near ')'"),
            ("function f(a b) end", "1: ')' expected near 'b'"),
            ("function f(...,a) end", "1: ')' expected near ','"),
            (
                "local function f() return ... end",
                "1: cannot use '...' outside a vararg function near '...'",
            ),
            ("x = function() end end", "1: <eof> expected near 'end'"),
            ("function f()", "1: 'end' expected near <eof>"),
            (
                "function f()\n\n",
                "3: 'end' expected (to close 'function' at line 1) near <eof>",
            ),
            ("function a.b:c.d() end", "1: '(' expected near '.'"),
            ("function a:b:c() end", "1: '(' expected near ':'"),
            ("function () end", "1: <name> expected near '('"),
            ("local function a.b() end", "1: '(' expected near '.'"),
            ("x = {1, 2", "1: '}' expected near <eof>"),
            ("x = {1 2}", "1: '}' expected near '2'"),
            ("x = {[1] 2}", "1: '=' expected near '2'"),
            ("x = {[1 = 2}", "1: ']' expected near '='"),
            ("x = {a = }", "1: unexpected symbol near '}'"),
            ("x = {,}", "1: unexpected symbol near ','"),
            ("x = {;}", "1: unexpected symbol near ';'"),
            ("x = {a.b = 1}", "1: '}' expected near '='"),
            ("while x end", "1: 'do' expected near 'end'"),
            ("while x do", "1: 'end' expected near <eof>"),
            ("repeat x = 1", "1: 'until' expected near <eof>"),
            ("repeat until", "1: unexpected symbol near <eof>"),
            ("for i = 1 do end", "1: ',' expected near 'do'"),
            ("for i do end", "1: '=' or 'in' expected near 'do'"),
            ("for 1 = 1, 2 do end", "1: <name> expected near '1'"),
            ("for i, j = 1, 2 do end", "1: 'in' expected near '='"),
            ("for a, b in do end", "1: unexpected symbol near 'do'"),
            ("for a in x end", "1: 'do' expected near 'end'"),
            ("break", "1: break outside loop at line 1"),
            ("do break end", "1: break outside loop at line 1"),
            ("function f() break end", "1: break outside loop at line 1"),
            ("while x do end break", "1: break outside loop at line 1"),
            ("if x then break end", "1: break outside loop at line 1"),
            ("goto", "1: <name> expected near <eof>"),
            ("goto 1", "1: <name> expected near '1'"),
            ("goto a", "1: no visible label 'a' for <goto> at line 1"),
            (
                "goto a ::b::",
                "1: no visible label 'a' for <goto> at line 1",
            ),
            (
                "do goto a end do ::a:: end",
                "1: no visible label 'a' for <goto> at line 1",
            ),
            ("::a", "1: '::' expected near <eof>"),
            ("::a: :", "1: '::' expected near ':'"),
            (":: a ::", "compiled"),
            ("::1::", "1: <name> expected near '1'"),
            ("::a:: ::a::", "1: label 'a' already defined on line 1"),
            (
                "::a:: do ::a:: end",
                "1: label 'a' already defined on line 1",
            ),
            (
                "::a::\n;\n::b::\n::a::\nx = 1",
                "5: label 'a' already defined on line 4",
            ),
            (
                "repeat goto a local x ::a:: until x",
                "1: <goto a> at line 1 jumps into the scope of local 'x'",
            ),
            (
                "goto a local x ::a:: x = 1",
                "1: <goto a> at line 1 jumps into the scope of local 'x'",
            ),
            (
                "local function f() goto a end ::a::",
                "1: no visible label 'a' for <goto> at line 1",
            ),
            ("break\ngoto a", "2: break outside loop at line 1"),
            (
                "goto a\nbreak",
                "2: no visible label 'a' for <goto> at line 1",
            ),
            ("local x <", "1: <name> expected near <eof>"),
            ("local x <const", "1: '>' expected near <eof>"),
            ("local x <const> =", "1: unexpected symbol near <eof>"),
            ("local x <1> = 1", "1: <name> expected near '1'"),
            (
                "local x <close>, y <close> = 1, 2",
                "1: multiple to-be-closed variables in local list",
            ),
            (
                "local x <const> = 1 x = 2",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1 x, y = 2, 3",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1 y, x = 2, 3",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 'a' x = 2",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = f() x = 2",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <close> = f() x = 2",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1 function x() end",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1\nfunction x()\nend\n\ny = 1",
                "5: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1 local function f() x = 2 end",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = f() local function f() x = 2 end",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const> = 1 local function f() return function() x = 2 end end",
                "1: attempt to assign to const variable 'x'",
            ),
            (
                "local x <const>\n= 1\nx\n=\n2",
                "4: attempt to assign to const variable 'x'",
            ),
            (
                "local function f() local x <close> = 1 end x = 1 = 2",
                "1: unexpected symbol near '='",
            ),
        ] {
            assert_eq!(message(&compile_in(&lua, src)), error, "{src:?}");
        }
    }

    fn message(result: &R<Rc<Proto>>) -> String {
        match result {
            Ok(_) => "compiled".into(),
            Err(CompileError::Memory) => "not enough memory".into(),
            Err(CompileError::Syntax(e)) => match &e.near {
                Some(near) => format!("{}: {} near {}", e.line, e.message, near),
                None => format!("{}: {}", e.line, e.message),
            },
        }
    }

    /// `proto` and the functions in it as text: each instruction with its
    /// line, then the constants, locals, upvalues and names for messages.
    fn listing(p: &Proto, heap: &Heap, out: &mut String) {
        let vararg = if p.vararg { ", vararg" } else { "" };
        let (params, stack) = (p.nparams, p.max_stack);
        *out += &format!(
            "function {}-{}, {params} params{vararg}, {stack} registers\n",
            p.line_defined, p.last_line
        );
        for (pc, (op, line)) in p.code.iter().zip(p.all_lines()).enumerate() {
            *out += &format!("  {pc:>3} [{line}] {op:?}\n");
        }
        let text = crate::text::name;
        let parts: [(&str, Vec<String>); 4] = [
            (
                "constants",
                p.consts
                    .iter()
                    .map(|v| match v {
                        Value::Str(r) => format!("{:?}", text(heap.bytes(*r))),
                        other => format!("{other:?}"),
                    })
                    .collect(),
            ),
            (
                "locals",
                p.locvars
                    .iter()
                    .map(|v| format!("{} {}-{}", text(p.chunk.name(v.name)), v.start_pc, v.end_pc))
                    .collect(),
            ),
            (
                "upvalues",
                p.upvals
                    .iter()
                    .map(|u| {
                        let place = if u.in_stack { "register" } else { "upvalue" };
                        format!("{} {place} {}", text(p.chunk.name(u.name)), u.idx)
                    })
                    .collect(),
            ),
            (
                "names",
                p.names
                    .iter()
                    .map(|n| {
                        let name = text(p.chunk.name(n.name));
                        format!("{}/{} ({} '{name}')", n.pc, n.slot, n.kind.text())
                    })
                    .collect(),
            ),
        ];
        for (part, items) in parts {
            let items: Vec<String> = items.iter().map(|item| format!(" {item}")).collect();
            *out += &format!("  {part}:{}\n", items.join(","));
        }
        for child in &p.protos {
            listing(child, heap, out);
        }
    }

    /// Every construct, its code pinned as it was when the parser built a
    /// tree, or in C Lua's shape where an `and`, `or`, `not` or comparison
    /// is used as a value (each checked by running it both ways then).
    const LISTED: &[&str] = &[
        "local a, b, c = 1, f()",
        "local a, b = ...",
        "local i, t = 1, g; t[i], i = i + 1, 20",
        "x, _ENV.x = 1, 2",
        "a.b[c.d] = e.f",
        "a.b:c(1, 2)",
        "f(x, y.z, 1 + 2)",
        "f(nil, true, false, 1.5, -2, 'x')",
        "return 1, f()",
        "local a = 1 do local b = 2 return a + b end",
        "if x then f() elseif y then g() else h() end",
        "if x <= 2.5 then end",
        "if not (x and y) then end",
        "if (a or b) and (c or d) then end",
        "if x or true then end",
        "local a, b if a and b then return a end",
        "local a = x + y * z - w / v",
        "local a = x & 1 | y ~ 2 << 3 >> 4",
        "local a = 1 local b = a.x + a[1] - #a",
        "local a = x .. 1 + 2 .. y",
        "local a, b = ... return a .. b .. 'k' .. 1.5 .. (a .. b), (a .. b) .. a",
        "local a, b = ... return a .. (b and a .. b) .. (b or a) .. a, a .. (b .. a):upper()",
        "local a = 0.1 + 0.2 local b = 1 // 0 local c = - -x",
        "local a = x.y:z(1).w",
        "f(\n1,\n2\n)",
        "x, y =\n1,\n2",
        "if x and\ny then end",
        "local a = x\n+\n1",
        "local f = function(a, ...) local b, c = ... return a, b, c end",
        "local function f(n) if n > 0 then return f(n - 1) end return 0 end",
        "function a.b:m() return self.c end",
        "local x, y = 1, 2 local f = function() return function() return x + y end end",
        "local _ENV = {} function f() return x end",
        "local t = {1, x = 2, 3, [4] = 5; 6}",
        "local t = {1, ...}",
        "local t = {\n1,\n2,\nx = 3\n}",
        "while x and y do f() end",
        "repeat local a = 1 g = function() return a end until a",
        "for i = 10, 1, -1 do f(i) end",
        "for _, v in ipairs(t) do g = function() return v end end",
        "while x do local a = 1 g = function() return a end if y then break end end",
        "for k, v in\npairs(t)\ndo\nend",
        "for i = 1, 3 do if i == 2 then goto continue end f(i) ::continue:: end",
        "::a:: do local x = 1 g = function() return x end goto a end",
        "do goto a local x ::a:: ; ; end",
        "local a <const>, b <close>, c = 1, f(), 3",
        "local x <const> = 'k' local t = {[x] = x} return t",
        "while x do local y <close> = f() if y then break end end",
        "local l = ... local a = l or g return a",
        "local l = ... return l == g, l ~= g, l == 1, 1 == l",
        "local l = ... x = l and g or f() return x",
        "local l = ... return nil and f(), 1 or f(), false or f(), f() or 1",
        "local l = ... return not (l and g), not (l or g)",
        "local l = ... if l ~= 2 or g <= 1 or f() then return 1 end return 2",
    ];

    /// The code of `LISTED`, as `tests/listings.txt` gives it. When it
    /// differs, the listing made is written to the temporary directory.
    #[test]
    fn listings() {
        let lua = crate::Lua::new();
        let mut out = String::new();
        for src in LISTED {
            let proto =
                compile_in(&lua, src).unwrap_or_else(|e| panic!("{src:?}: {}", message(&Err(e))));
            out += &format!("== {src:?}\n");
            listing(&proto, &lua.inner.vm.borrow().heap, &mut out);
        }
        let expected =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/listings.txt"));
        if expected.as_deref().ok() != Some(out.as_str()) {
            let made = std::env::temp_dir().join("listings.txt");
            let _ = std::fs::write(&made, &out);
            let expected = expected.unwrap_or_default();
            let first = out
                .split("== ")
                .zip(expected.split("== "))
                .find(|(a, b)| a != b);
            panic!(
                "the listings differ (made: {}), first:\n{first:#?}",
                made.display()
            );
        }
    }

    /// A `<const>` local whose value an `and` or `or` decided by a
    /// constant (`nil and 1`, `1 or g`) is a local, as in C Lua, where
    /// that value still has jumps: a debugger sees it, a closure captures
    /// it. Other constant values take no register. Checked with lua5.4:
    /// the upvalues of a closure that uses `x`, then the first local.
    /// (Arithmetic still folds such a value, `(1 or g) + 1` to 2, where
    /// C Lua does not: the code differs, not what can be seen.)
    #[test]
    fn a_const_an_and_or_decided_is_a_local() {
        let libs = crate::StdLib::ALL_SAFE | crate::StdLib::DEBUG;
        let lua = crate::Lua::new_with(libs, crate::LuaOptions::new()).unwrap();
        for (decl, seen) in [
            ("local x <const> = nil and 1", "1 x nil"),
            ("local x <const> = 1 or g", "1 x 1"),
            ("local x <const> = (1 or g) + 1", "1 x 2"),
            ("local x <const> = (1 or g) + (2)", "1 x 3"),
            ("local x <const> = not (nil and 1)", "1 x true"),
            ("local x <const> = 1", "0 f"),
            ("local x <const> = 1 and 2", "0 f"),
            ("local x <const> = nil or 2", "0 f"),
            ("local a, x <const> = nil and 1, 2", "0 a nil"),
        ] {
            let src = format!(
                "{decl} local function f() return x end
                local name, value = debug.getlocal(1, 1)
                return debug.getinfo(f, 'u').nups .. ' ' .. name
                  .. (type(value) == 'function' and '' or ' ' .. tostring(value))"
            );
            assert_eq!(lua.load(&src).eval::<String>().unwrap(), seen, "{decl}");
        }
    }

    /// Compiling is charged as the functions' vectors grow, not once it is
    /// done: in too little room it fails with the memory error before it
    /// reaches the syntax error at the end, at the same point however
    /// often it is tried, and gives back what it was charged.
    #[test]
    fn compiling_is_charged_as_it_grows() {
        // Short strings only: those a failed compile made stay interned,
        // so the next one makes none.
        let body: String = (0..200)
            .map(|i| format!("local function f{i}(a) return a + {i}.5, 'k{i}' end\n"))
            .collect();
        let src = format!("{body}x = = 1");
        let syntax = "201: unexpected symbol near '='";
        // Compiled three times in a new state with `room` bytes free: the
        // same each time, and nothing more held after the first.
        let attempt = |room: usize| {
            let lua = crate::Lua::new();
            let mut vm = lua.inner.vm.borrow_mut();
            vm.heap.mem.limit = vm.heap.mem.total().saturating_add(room);
            let tries: Vec<(String, usize)> = (0..3)
                .map(|_| {
                    let guard = StackGuard::new();
                    let result =
                        compile(src.as_bytes(), "t".into(), "t".into(), &mut vm.heap, guard);
                    (message(&result), vm.heap.mem.total())
                })
                .collect();
            assert!(tries.iter().all(|t| *t == tries[0]), "{room}: {tries:?}");
            tries[0].0.clone()
        };
        assert_eq!(attempt(usize::MAX), syntax);
        let (mut low, mut high) = (0, 1 << 24);
        while high - low > 1 {
            let room = low + (high - low) / 2;
            if attempt(room) == syntax {
                high = room;
            } else {
                low = room;
            }
        }
        assert_eq!(attempt(low), "not enough memory");
        assert_eq!(attempt(high), syntax);
        eprintln!("compiling {} bytes of source takes {high} bytes", src.len());
    }

    /// What `repeat`'s condition captures of the body is closed before
    /// the loop goes round, as in C Lua: each closure keeps its own
    /// iteration's `a`.
    #[test]
    fn a_repeat_condition_closes_what_it_captures() {
        let lua = crate::Lua::new();
        let src = "local fs, n = {}, 0
            repeat local a = n n = n + 1
            until (function() fs[#fs + 1] = function() return a end end)() or n == 3
            return fs[1](), fs[2](), fs[3]()";
        assert_eq!(lua.load(src).eval::<(i64, i64, i64)>().unwrap(), (0, 1, 2));
    }

    /// A deciding constant whose other operand makes no code takes back
    /// its jump over it, also when a jump lands where that jump was: the
    /// target stays in the code, so what follows still merges with it
    /// (one `LoadNil` for `x` and `y`).
    #[test]
    fn a_jump_over_nothing_is_taken_back() {
        let lua = crate::Lua::new();
        for (src, code) in [
            (
                "local x = 1 or 2 return x",
                vec![
                    Op::VarargPrep { n: 0 },
                    Op::LoadInt { a: 0, i: 1 },
                    Op::Return1 { a: 0 },
                    Op::Return0,
                ],
            ),
            (
                "if g then end local x = nil and 1 local y return x, y",
                vec![
                    Op::VarargPrep { n: 0 },
                    Op::GetTabUp { a: 0, up: 0, k: 0 },
                    Op::Test { a: 0, k: false },
                    Op::Jmp { off: 0 },
                    Op::LoadNil { a: 0, n: 1 },
                    Op::Move { a: 2, b: 0 },
                    Op::Move { a: 3, b: 1 },
                    Op::Return {
                        a: 2,
                        b: 3,
                        close: false,
                    },
                    Op::Return0,
                ],
            ),
        ] {
            let new = compiled(&lua, src);
            assert_eq!(new.code, code, "{src}");
            assert_eq!(new.all_lines().count(), new.code.len(), "{src}");
        }
    }

    /// A run of `..`, as lua5.4 gives it: joined right to left, `__concat`
    /// called for the two rightmost values when one is neither a string
    /// nor a number, an error naming what was loaded where the bad value
    /// is, at the line of the last `..`. `M`'s `__concat` logs what it
    /// joins (`T` for a table); `B`'s gives a table.
    #[test]
    fn concat_is_c_luas() {
        let libs = crate::StdLib::ALL_SAFE | crate::StdLib::DEBUG;
        let lua = crate::Lua::new_with(libs, crate::LuaOptions::new()).unwrap();
        let run: crate::Function = lua
            .load(
                r#"local function s(x) return type(x) == "table" and "T" or tostring(x) end
                local M = setmetatable({}, {__concat = function(x, y)
                  log = log .. "[" .. s(x) .. ".." .. s(y) .. "]"
                  return s(x) .. s(y)
                end})
                local B = setmetatable({}, {__concat = function() return {} end})
                return function(src)
                  log = ""
                  local ok, r = pcall(load(src, "=t"), M, B)
                  return log .. (type(r) == "table" and "table" or tostring(r))
                end"#,
            )
            .eval()
            .unwrap();
        let mut cases: Vec<(String, String)> = Vec::new();
        for (value, kind) in [("nil", "nil"), ("{}", "table"), ("true", "boolean")] {
            for var in ["a", "b", "c", "d"] {
                cases.push((
                    format!("local a, b, c, d = 'a', 2, 'c', 4.5 {var} = {value} return a .. b .. c .. d"),
                    format!("t:1: attempt to concatenate a {kind} value (local '{var}')"),
                ));
            }
        }
        let long = format!("local a, b = 'a', {{}} return {}b", "a .. ".repeat(149));
        cases.push((
            long,
            "t:1: attempt to concatenate a table value (local 'b')".into(),
        ));
        let long = format!("local a = 'a' return {}a", "a .. ".repeat(149));
        cases.push((long, "a".repeat(150)));
        for (src, expected) in [
            (
                "local M = ... local a, b, c, d = M, 2, 'c', 4.5 return a .. b .. c .. d",
                "[T..2c4.5]T2c4.5",
            ),
            (
                "local M = ... local a, b, c, d = 'a', M, 'c', 4.5 return a .. b .. c .. d",
                "[T..c4.5]aTc4.5",
            ),
            (
                "local M = ... local a, b, c, d = 'a', 2, M, 4.5 return a .. b .. c .. d",
                "[T..4.5]a2T4.5",
            ),
            (
                "local M = ... local a, b, c, d = 'a', 2, 'c', M return a .. b .. c .. d",
                "[c..T]a2cT",
            ),
            (
                "local M = ... return M .. 'a' .. 'b' .. M",
                "[b..T][T..abT]TabT",
            ),
            (
                "local M = ... return 1 .. M .. 2 .. M .. 3",
                "[T..3][T..2T3]1T2T3",
            ),
            ("local M = ... return M .. M .. M", "[T..T][T..TT]TTT"),
            (
                "local M = ... return 'a' .. (M .. 'b') .. 'c'",
                "[T..b]aTbc",
            ),
            (
                "local M = ... return ('a' .. M) .. 'b' .. M",
                "[a..T][b..T]aTbT",
            ),
            (
                "local _, B = ... return 'a' .. B .. 'c'",
                "t:1: attempt to concatenate a table value (local 'B')",
            ),
            (
                "local _, B = ... return 'a' .. 'b' .. B .. 'c'",
                "t:1: attempt to concatenate a table value (local 'B')",
            ),
            ("local _, B = ... return B .. 'c' .. 'd'", "table"),
            (
                "local M, B = ... return 'a' .. B .. M .. 'c'",
                "[T..c]t:1: attempt to concatenate a table value (local 'B')",
            ),
            (
                "local M, B = ... return nil .. B .. M .. 'c'",
                "[T..c]t:1: attempt to concatenate a nil value",
            ),
            (
                "local M, B = ... local n return n .. B .. M .. 'c'",
                "[T..c]t:1: attempt to concatenate a nil value (local 'n')",
            ),
            (
                "return 'a' .. 1 .. 2 .. 'b' .. 1.5 .. -0.0 .. 2^63 .. math.mininteger",
                "a12b1.5-0.09.2233720368548e+18-9223372036854775808",
            ),
            (
                "return x .. 'b' .. 'c'",
                "t:1: attempt to concatenate a nil value (global 'x')",
            ),
            (
                "local t = {} return 'a' .. t.k .. 'c'",
                "t:1: attempt to concatenate a nil value (field 'k')",
            ),
            (
                "local t = {} return 'a' .. t[1] .. 'c'",
                "t:1: attempt to concatenate a nil value (field 'integer index')",
            ),
            (
                "local u return (function() return 'a' .. u .. 'c' end)()",
                "t:1: attempt to concatenate a nil value (upvalue 'u')",
            ),
            // With a hook set; in a coroutine that yields; library functions.
            (
                "local M = ... debug.sethook(function() end, '', 1) local r = 'a' .. M .. 'b' .. 'c' debug.sethook() return r",
                "[T..bc]aTbc",
            ),
            (
                "local M, B = ... debug.sethook(function() end, '', 1) return 'a' .. B .. M .. 'c'",
                "[T..c]t:1: attempt to concatenate a table value (local 'B')",
            ),
            (
                "local Y = setmetatable({}, {__concat = function() coroutine.yield('y') return 'Y' end}) local co = coroutine.wrap(function() return 'a' .. Y .. 'b' .. 'c' end) local y = co() return y .. co()",
                "yaY",
            ),
            (
                "local Q = setmetatable({}, {__concat = function(x) return type(x) end}) return 'a' .. 'b' .. Q .. 'c'",
                "abtable",
            ),
            (
                "local Q = setmetatable({}, {__concat = function(x) return type(x) end}) debug.sethook(function() end, 'crl', 1) local r = 'a' .. 'b' .. Q .. 'c' debug.sethook() return r",
                "abtable",
            ),
            (
                "local Q = setmetatable({}, {__concat = function(x, y) return select(2, pcall(string.upper, y)) end}) return 'a' .. Q .. 'c' .. 'd'",
                "aCD",
            ),
            (
                "local T = setmetatable({}, {__concat = type}) return 'a' .. 'b' .. T .. 3 .. 'c'",
                "abtable",
            ),
            (
                "local R = setmetatable({}, {__concat = rawequal}) return 'a' .. R .. 3",
                "t:1: attempt to concatenate a boolean value (local 'R')",
            ),
            (
                "local a, b = 'a' return a .. (b and 'x' .. a)",
                "t:1: attempt to concatenate a nil value",
            ),
            (
                "local a, b = 'a', 'b' return a .. (b and 'x' .. a) .. b",
                "axab",
            ),
            (
                "local a, b = 'a' return a .. (b or b .. a)",
                "t:1: attempt to concatenate a nil value (local 'b')",
            ),
            (
                "local a, b, c = 'a', 'b'\nreturn a ..\n b ..\n c",
                "t:3: attempt to concatenate a nil value (local 'c')",
            ),
            (
                "local a, b, c = nil, 'b', 'c'\nreturn a ..\n b ..\n c",
                "t:3: attempt to concatenate a nil value (local 'a')",
            ),
            (
                "local a, b, c = 'a', nil, 'c'\nreturn a\n .. b\n .. c",
                "t:4: attempt to concatenate a nil value (local 'b')",
            ),
            (
                "local a, b, c = 'a', 'b', 'c'\nreturn a\n .. b\n .. c\n .. {}",
                "t:5: attempt to concatenate a table value",
            ),
        ] {
            cases.push((src.into(), expected.into()));
        }
        let differ: Vec<_> = cases
            .iter()
            .filter_map(|(src, expected)| {
                let got: String = run.call(src.as_str()).unwrap();
                (got != *expected)
                    .then(|| format!("{src:?}\n  gives {got:?}\n  C Lua {expected:?}"))
            })
            .collect();
        assert!(differ.is_empty(), "{}", differ.join("\n"));
    }

    /// Lines as C Lua gives them: a link of a chain, or an operand, is
    /// loaded at the last token read when it is wanted (as `lua5.4`
    /// reports errors in these).
    #[test]
    fn lines_are_c_luas() {
        let lua = crate::Lua::new();
        for (src, lines) in [
            // `a.b` is loaded once `:c` is read.
            ("a.b\n:c\n(1)", [1, 1, 2, 2, 3, 3, 3].as_slice()),
            // `x` at its line, the `-` at the operator's.
            ("local a = -\nx", &[1, 2, 1, 2]),
            // The generic `for`'s missing values where its list ends (the
            // `nil` on line 3); its call and test at the token after `in`.
            ("for k, v in\nf,\nt\ndo end", &[1, 2, 3, 3, 4, 2, 2, 4, 4]),
        ] {
            let new = compiled(&lua, src);
            assert_eq!(new.all_lines().collect::<Vec<_>>(), lines, "{src:?}");
        }
    }

    /// Line hooks see what C Lua's see, events recorded from lua5.4: a
    /// `goto`'s jump at its name, a label's `Close` after the empty
    /// statements read with it.
    #[test]
    fn line_events_are_c_luas() {
        let libs = crate::StdLib::ALL_SAFE | crate::StdLib::DEBUG;
        let lua = crate::Lua::new_with(libs, crate::LuaOptions::new()).unwrap();
        let driver: crate::Function = lua
            .load(
                "return function(f)
                  local events = {}
                  debug.sethook(function(_, line)
                    if debug.getinfo(2, 'f').func == f then events[#events + 1] = line end
                  end, 'l')
                  pcall(f)
                  debug.sethook()
                  return table.concat(events, ' ')
                end",
            )
            .call(())
            .unwrap();
        for (src, events) in [
            ("local a = 1 goto\nx\na = 2 ::x::\na = 3", "1 2 4"),
            (
                "do\nlocal x = 1\nf = function() return x end\ngoto a\nend\n::a::\n\ny = 1",
                "2 3 4 6 8",
            ),
            (
                "do\nlocal x = 1\nf = function() return x end\ngoto a\nend\n::a:: ;\n;\n\ny = 1",
                "2 3 4 7 9",
            ),
            (
                "local n = 0\n::top:: do\nlocal x = n\nf = function() return x end\nn = n + 1\nif n < 2 then goto\ntop end\nend",
                "1 3 4 5 6 7 3 4 5 6 7 8",
            ),
        ] {
            let f = lua.load(src).into_function().unwrap();
            assert_eq!(driver.call::<String>(f).unwrap(), events, "{src:?}");
        }
    }

    const OPERANDS: [&str; 7] = ["nil", "false", "true", "1", "l", "g", "f()"];
    const BINARY: [&str; 4] = ["and", "or", "==", "<"];

    /// An expression of the matrix: an operand, `not`, or an operator
    /// (indices in `OPERANDS` and `BINARY`).
    enum Expr {
        Operand(usize),
        Not(Rc<Expr>),
        Binary(usize, Rc<Expr>, Rc<Expr>),
    }

    /// A value of the matrix.
    #[derive(Clone, Copy, PartialEq)]
    enum V {
        Nil,
        Bool(bool),
        Int(i64),
    }

    impl V {
        fn truthy(self) -> bool {
            !matches!(self, V::Nil | V::Bool(false))
        }

        fn kind(self) -> &'static str {
            match self {
                V::Nil => "nil",
                V::Bool(_) => "boolean",
                V::Int(_) => "number",
            }
        }

        fn text(self) -> String {
            match self {
                V::Nil => "nil".into(),
                V::Bool(b) => b.to_string(),
                V::Int(i) => i.to_string(),
            }
        }
    }

    impl Expr {
        fn source(&self) -> String {
            match self {
                Expr::Operand(i) => OPERANDS[*i].into(),
                Expr::Not(e) => format!("not {}", e.source()),
                Expr::Binary(op, l, r) => {
                    format!("({} {} {})", l.source(), BINARY[*op], r.source())
                }
            }
        }

        /// What it gives with `l`, `g` and what `f()` returns: operands
        /// from left to right (as C Lua), `and` and `or` short, `<` between
        /// numbers only. `calls` counts the calls of `f`.
        fn eval(&self, [l, g, fv]: [V; 3], calls: &mut u32) -> Result<V, String> {
            Ok(match self {
                Expr::Operand(i) => match OPERANDS[*i] {
                    "nil" => V::Nil,
                    "false" => V::Bool(false),
                    "true" => V::Bool(true),
                    "1" => V::Int(1),
                    "l" => l,
                    "g" => g,
                    _ => {
                        *calls += 1;
                        fv
                    }
                },
                Expr::Not(e) => V::Bool(!e.eval([l, g, fv], calls)?.truthy()),
                Expr::Binary(op, x, y) => {
                    let a = x.eval([l, g, fv], calls)?;
                    match (BINARY[*op], a.truthy()) {
                        ("and", false) | ("or", true) => a,
                        ("and" | "or", _) => y.eval([l, g, fv], calls)?,
                        (op, _) => match (op, a, y.eval([l, g, fv], calls)?) {
                            ("==", a, b) => V::Bool(a == b),
                            (_, V::Int(p), V::Int(q)) => V::Bool(p < q),
                            (_, a, b) if a.kind() == b.kind() => {
                                return Err(format!("attempt to compare two {} values", a.kind()));
                            }
                            (_, a, b) => {
                                return Err(format!(
                                    "attempt to compare {} with {}",
                                    a.kind(),
                                    b.kind()
                                ));
                            }
                        },
                    }
                }
            })
        }
    }

    /// Every expression with `ops` operators.
    fn expressions(ops: usize) -> Vec<Rc<Expr>> {
        if ops == 0 {
            return (0..OPERANDS.len())
                .map(|i| Rc::new(Expr::Operand(i)))
                .collect();
        }
        let mut out: Vec<_> = expressions(ops - 1)
            .into_iter()
            .map(|e| Rc::new(Expr::Not(e)))
            .collect();
        for left_ops in 0..ops {
            let (lefts, rights) = (expressions(left_ops), expressions(ops - 1 - left_ops));
            for op in 0..BINARY.len() {
                for l in &lefts {
                    for r in &rights {
                        out.push(Rc::new(Expr::Binary(op, l.clone(), r.clone())));
                    }
                }
            }
        }
        out
    }

    /// One expression with `ops` operators, drawn with `seed`.
    fn drawn(ops: usize, seed: &mut u64) -> Rc<Expr> {
        let mut next = |n: usize| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed % n as u64) as usize
        };
        if ops == 0 {
            return Rc::new(Expr::Operand(next(OPERANDS.len())));
        }
        if next(5) == 0 {
            return Rc::new(Expr::Not(drawn(ops - 1, seed)));
        }
        let left_ops = next(ops);
        let op = next(BINARY.len());
        let left = drawn(left_ops, seed);
        Rc::new(Expr::Binary(op, left, drawn(ops - 1 - left_ops, seed)))
    }

    /// Every expression of `OPERANDS` and `BINARY` with up to two
    /// operators, and 5,000 with three, as a value and as a condition, run
    /// with seven sets of inputs: each gives what `Expr::eval` does, the
    /// jump lists' oracle.
    #[test]
    fn matrix() {
        let lua = crate::Lua::new();
        let run: crate::Function = lua
            .load(
                r#"calls = 0
                function f() calls = calls + 1 return fv end
                return function(src)
                  local chunk, out = assert(load(src, "=t")), {}
                  local function run(l, gv, fv_)
                    g, fv, calls = gv, fv_, 0
                    local ok, r = pcall(chunk, l)
                    out[#out + 1] = tostring(ok) .. " " .. tostring(r) .. " " .. calls .. ";"
                  end
                  run(nil, false, 1) run(false, 1, nil) run(1, nil, false) run(1, 1, 1)
                  run(nil, nil, nil) run(false, false, false) run(2, 1, 2)
                  return table.concat(out, " ")
                end"#,
            )
            .eval()
            .unwrap();
        let (n, f, t) = (V::Nil, V::Bool(false), V::Int(1));
        let inputs = [
            [n, f, t],
            [f, t, n],
            [t, n, f],
            [t, t, t],
            [n, n, n],
            [f, f, f],
            [V::Int(2), t, V::Int(2)],
        ];
        let mut all: Vec<Rc<Expr>> = (0..=2).flat_map(expressions).collect();
        let mut seed = 0x2545_f491_4f6c_dd1d;
        all.extend((0..5000).map(|_| drawn(3, &mut seed)));
        assert_eq!(all.len(), 16_781);
        for e in &all {
            let e_src = e.source();
            for as_value in [true, false] {
                let src = if as_value {
                    format!("local l = ... local x = {e_src} return x")
                } else {
                    format!("local l = ... if {e_src} then return 'T' end return 'F'")
                };
                let expected: Vec<String> = inputs
                    .iter()
                    .map(|&inputs| {
                        let mut calls = 0;
                        let r = match e.eval(inputs, &mut calls) {
                            Ok(v) if as_value => format!("true {}", v.text()),
                            Ok(v) => format!("true {}", if v.truthy() { "T" } else { "F" }),
                            Err(m) => format!("false t:1: {m}"),
                        };
                        format!("{r} {calls};")
                    })
                    .collect();
                let got: String = run.call(src.as_str()).unwrap();
                assert_eq!(got, expected.join(" "), "{src}");
            }
        }
    }

    /// A `not` waiting to be made (`E::Not`) is made before what follows
    /// it is evaluated, wherever C Lua evaluates it first.
    #[test]
    fn a_deferred_not_is_made_before_what_follows() {
        let lua = crate::Lua::new();
        for src in [
            "local x = ... local z = (not x) == f()",
            "local x = ... local z = (not x) < f()",
            "local x = ... local z = (not x) + f()",
            "local x = ... local s = (not x) .. f()",
            "local x = ... g((not x), f())",
            "local x = ... local a, b = not x, f()",
            "local x = ... return not x, f()",
            "local x = ... local a = (not x)[f()]",
            "local x = ... local a = (not x)(f())",
            "local x = ... local a = (not x):m(f())",
        ] {
            let new = compiled(&lua, src);
            let made = new.code.iter().position(|op| {
                matches!(
                    op,
                    Op::Unary {
                        op: UnaryOp::Not,
                        ..
                    }
                )
            });
            let call = new.code.iter().position(|op| matches!(op, Op::Call { .. }));
            assert!(made.is_some() && made < call, "{src}: {:?}", new.code);
        }
    }

    /// Nested constructs, `levels` deep or as deep as the locals' limit
    /// lets them, and how deep.
    fn nested(levels: usize) -> Vec<(String, usize)> {
        let (half, quarter) = (levels / 2, levels / 4);
        vec![
            (
                format!("return {}1{}", "(".repeat(levels), ")".repeat(levels)),
                levels,
            ),
            (
                format!("{}{}", "do ".repeat(levels), " end".repeat(levels)),
                levels,
            ),
            (format!("return {}1", "- ".repeat(levels)), levels),
            (format!("return {}x", "not ".repeat(levels)), levels),
            (
                format!("{}{}", "if x then ".repeat(levels), " end".repeat(levels)),
                levels,
            ),
            (
                format!("return {}1{}", "f(".repeat(levels), ")".repeat(levels)),
                levels,
            ),
            (format!("return 'a'{}", " .. 'a'".repeat(levels)), levels),
            (
                format!("x = {}{}", "{".repeat(levels), "}".repeat(levels)),
                levels,
            ),
            (
                format!("{}{}", "while x do ".repeat(levels), " end".repeat(levels)),
                levels,
            ),
            (
                format!("{}{}", "repeat ".repeat(levels), " until x".repeat(levels)),
                levels,
            ),
            (
                format!(
                    "{}{}",
                    "function f() ".repeat(levels),
                    " end".repeat(levels)
                ),
                levels,
            ),
            // Two levels each: the operand or the value, and what is in
            // the parentheses or the body.
            (
                format!("return x{}", " and (x".repeat(half) + &")".repeat(half)),
                2 * half,
            ),
            (
                format!(
                    "return {}1{}",
                    "function() return ".repeat(half),
                    " end".repeat(half)
                ),
                2 * half,
            ),
            // Four locals each.
            (
                format!(
                    "{}{}",
                    "for i = 1, 2 do ".repeat(quarter),
                    " end".repeat(quarter)
                ),
                quarter,
            ),
            (
                format!(
                    "{}{}",
                    "for k, v in f do ".repeat(quarter / 2),
                    " end".repeat(quarter / 2)
                ),
                quarter / 2,
            ),
        ]
    }

    /// What one level of nesting costs, to keep an eye on it: run with
    /// `--nocapture`. C Lua's full 200 levels must fit the budget in a
    /// release build.
    #[test]
    fn stack_per_level() {
        let mut heap = Heap::new();
        for (src, depth) in nested(150) {
            STACK_USED.with(|used| used.set(0));
            let result = compile(
                src.as_bytes(),
                "t".into(),
                "t".into(),
                &mut heap,
                StackGuard::new(),
            );
            let per_level = STACK_USED.with(|used| used.get()) / depth;
            eprintln!("stack per level: {per_level:>6} bytes for {}", &src[..12]);
            if !cfg!(debug_assertions) {
                assert!(result.is_ok(), "{}", message(&result));
                assert!(per_level * 200 < crate::stack::STACK_BUDGET);
            }
        }
    }

    /// The limits' errors and the gotos', as C Lua gives them (checked
    /// with lua5.4): a limit's at the token where it is passed.
    #[test]
    fn limits_are_c_luas() {
        let names = |n: usize, p: &str| {
            let names: Vec<String> = (1..=n).map(|i| format!("{p}{i}")).collect();
            names.join(", ")
        };
        let sets = |n: usize, p: &str| {
            let sets: Vec<String> = (1..=n).map(|i| format!("{p}{i} = 1")).collect();
            sets.join("\n")
        };
        let locals = "too many local variables (limit is 200) in";
        let registers = "function or expression needs too many registers";
        let lua = crate::Lua::new();
        for (src, error) in [
            (
                format!("local {} = 1", names(201, "a")),
                format!("1: {locals} main function near '='"),
            ),
            (
                format!("local {}\nlocal b = 1", names(200, "a")),
                format!("2: {locals} main function near '='"),
            ),
            (
                format!("local {}\nlocal b <const> = 1", names(200, "a")),
                format!("2: {locals} main function near '<'"),
            ),
            (
                format!("local {}\ndo local x end", names(200, "a")),
                format!("2: {locals} main function near 'end'"),
            ),
            (
                format!("local {}\nfor i = 1, 2 do end", names(197, "a")),
                format!("2: {locals} main function near '='"),
            ),
            (
                format!("local {}\nfor i = 1, 2 do end", names(196, "a")),
                "compiled".into(),
            ),
            (
                format!("local {}\nfor k in f do end", names(196, "a")),
                format!("2: {locals} main function near 'in'"),
            ),
            (
                format!("local {}\nfor k, v in f do end", names(196, "a")),
                format!("2: {locals} main function near ','"),
            ),
            (
                format!("local {}\nfor k, v in f do end", names(195, "a")),
                format!("2: {locals} main function near 'in'"),
            ),
            (
                format!("local {}\nlocal function f() end", names(200, "a")),
                format!("2: {locals} main function near '('"),
            ),
            (
                format!("function f({}) end", names(201, "a")),
                format!("1: {locals} function at line 1 near ')'"),
            ),
            (
                format!("function f({}, ...) end", names(200, "a")),
                "compiled".into(),
            ),
            (
                format!("function a:f({}) end", names(200, "a")),
                format!("1: {locals} function at line 1 near ')'"),
            ),
            (
                format!("return f({},\n{})", names(253, "x"), names(10, "y")),
                format!("2: {registers} near 'y2'"),
            ),
            (format!("return f({})", names(253, "x")), "compiled".into()),
            (
                format!("return f({})", names(254, "x")),
                format!("1: {registers} near <eof>"),
            ),
            (
                "goto\nfoo".into(),
                "2: no visible label 'foo' for <goto> at line 2".into(),
            ),
            (
                "goto a\nlocal x\n::a::\nprint(x)".into(),
                "4: <goto a> at line 1 jumps into the scope of local 'x'".into(),
            ),
            (
                "goto a\nlocal x\n::a:: ;\n\nprint(x)".into(),
                "5: <goto a> at line 1 jumps into the scope of local 'x'".into(),
            ),
            (
                "::a::\n::a::\nx = 1".into(),
                "3: label 'a' already defined on line 2".into(),
            ),
            (
                "::a:: ::b::\n::a::\nx = 1".into(),
                "3: label 'a' already defined on line 2".into(),
            ),
            (
                "local function f()\nbreak\nend\n".into(),
                "4: break outside loop at line 2".into(),
            ),
            (
                format!(
                    "local {} local function f() local {} local function g()\n{}\n{} end end",
                    names(150, "a"),
                    names(150, "b"),
                    sets(150, "a"),
                    sets(150, "b")
                ),
                "257: too many upvalues (limit is 255) in function at line 1 near '='".into(),
            ),
        ] {
            assert_eq!(message(&compile_in(&lua, &src)), error, "{src:?}");
        }
    }

    #[test]
    fn nesting_is_limited() {
        let mut heap = Heap::new();
        let mut run = |src: &str| {
            let result = compile(
                src.as_bytes(),
                "t".into(),
                "t".into(),
                &mut heap,
                StackGuard::new(),
            );
            message(&result)
        };
        // 40 levels fit even a debug build's budget; release takes 200.
        for (src, _) in nested(40) {
            assert_eq!(run(&src), "compiled", "{src}");
        }
        for deep in [
            format!("return {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
            "do ".repeat(100_000),
            format!("return {}1", "- ".repeat(100_000)),
            format!("return {}x", "not ".repeat(100_000)),
            "if x then ".repeat(100_000),
            format!("return {}1", "f(".repeat(100_000)),
            format!("x = {}", "{".repeat(100_000)),
            "while x do ".repeat(100_000),
            "function f() ".repeat(100_000),
            format!("return {}", "function() return ".repeat(100_000)),
            "repeat ".repeat(100_000),
            format!("return 'a'{}", " .. 'a'".repeat(1000)),
            format!("a{} = 1", ", a".repeat(500)),
            // A run of labels nests, as in C Lua.
            (1..=100_000).map(|i| format!("::l{i}:: ")).collect(),
        ] {
            let message = run(&deep);
            assert!(message.contains("C stack overflow"), "{message}");
        }
    }

    /// Long chains are loops, not nesting.
    #[test]
    fn long_chains_stay_flat() {
        let lua = crate::Lua::new();
        for src in [
            format!("return x{}", " + x".repeat(10_000)),
            format!("return a{}", ".b".repeat(10_000)),
            format!("f{}", "()".repeat(10_000)),
            format!("return x{}", " and x".repeat(10_000)),
            format!("if x{} then end", " or x".repeat(10_000)),
        ] {
            compiled(&lua, &src);
        }
    }
}
