//! The parser: tokens into a syntax tree, after the grammar of §9 of the
//! manual. Nesting is limited so hostile source cannot overflow the stack.

use crate::ast::*;
use crate::lexer::{Lexer, SyntaxError, Tok, Token};
use crate::stack::StackGuard;
use std::rc::Rc;

/// The most locals one function may declare, as in C Lua.
const MAX_LOCALS: usize = 200;

/// The most nested syntax levels a chunk may have, as C Lua's limit.
pub(crate) const MAX_LEVELS: u32 = 200;

pub(crate) struct Parser<'a> {
    /// What compiling may still allocate (see `spend`).
    memory_left: usize,
    /// The line of the last token taken (C Lua's `lastline`).
    last_line: u32,
    lexer: Lexer<'a>,
    tok: Token,
    ahead: Option<Token>,
    level: u32,
    guard: StackGuard,
    /// For each function being parsed: whether it takes `...`, and the line
    /// it starts on (0 for the main chunk).
    functions: Vec<(bool, u32)>,
    /// For each function being read: the locals it declares (as C Lua
    /// counts them, its loops' hidden state included) and the line it
    /// starts on, 0 for the main chunk. Counted here, as C Lua's one-pass
    /// compiler does, so "too many local variables" comes where C Lua
    /// gives it, before a syntax error further on.
    locals: Vec<(usize, u32)>,
    /// The labels of the blocks open now, with their lines; those of the
    /// function being parsed start at the last floor. Kept here, not only
    /// in the compiler, so a repeated label is reported where C Lua
    /// reports it, before any later syntax error.
    labels: Vec<(Name, u32)>,
    label_floors: Vec<usize>,
}

/// Parses a whole chunk, using stack below `guard`'s base.
/// The chunk's block, and the line its end of input is on. `memory` is
/// what the state may still allocate: a source too large to compile in it
/// is an `out_of_memory` error, as C Lua's parser, whose memory is
/// counted, would fail.
pub(crate) fn parse_chunk(
    src: &[u8],
    guard: StackGuard,
    memory: usize,
) -> Result<(Block, (u32, u32)), SyntaxError> {
    let mut lexer = Lexer::new(src);
    let tok = lexer.next_token()?;
    let mut parser = Parser {
        memory_left: memory,
        last_line: 1,
        lexer,
        tok,
        ahead: None,
        level: 0,
        guard,
        functions: vec![(true, 0)],
        locals: vec![(0, 0)],
        labels: Vec::new(),
        label_floors: vec![0],
    };
    let block = parser.block()?;
    if parser.tok.tok != Tok::Eof {
        return Err(parser.expected(&Tok::Eof));
    }
    // The end of the chunk's text, and its last token's line.
    Ok((block, (parser.tok.line, parser.last_line)))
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

impl Parser<'_> {
    // ---- tokens and errors ----

    /// Counts `bytes` of nodes against the memory left (a container counts
    /// only what is not an `Expr` it holds inline, which `node` counted):
    /// twice their size,
    /// for the vectors' spare room, the allocator's and the compiler's
    /// arrays (measured at 1.3 to 2 times the nodes' own sizes). The
    /// syntax tree is not in the memory count, so this stands in for it.
    fn spend(&mut self, bytes: usize) -> Result<(), SyntaxError> {
        self.memory_left = self
            .memory_left
            .checked_sub(2 * bytes)
            .ok_or_else(SyntaxError::out_of_memory)?;
        Ok(())
    }

    /// An expression node, counted.
    fn node(&mut self, kind: ExprKind, line: u32) -> Result<Expr, SyntaxError> {
        self.spend(size_of::<Expr>())?;
        let mut e = Expr::new(kind, line);
        // Made once its tokens are read, or (one token) before: the later.
        e.end_line = self.last_line.max(line);
        Ok(e)
    }

    fn next(&mut self) -> Result<(), SyntaxError> {
        self.last_line = self.tok.line;
        self.tok = match self.ahead.take() {
            Some(t) => t,
            None => self.lexer.next_token()?,
        };
        crate::cov::hit_kind(&self.tok.tok);
        Ok(())
    }

    /// Whether the token after the current one is `tok`.
    fn ahead_is(&mut self, tok: &Tok) -> Result<bool, SyntaxError> {
        if self.ahead.is_none() {
            self.ahead = Some(self.lexer.next_token()?);
        }
        Ok(self.ahead.as_ref().is_some_and(|t| t.tok == *tok))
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

    fn error(&self, message: impl Into<String>) -> SyntaxError {
        let message = message.into();
        crate::cov::hit_message(&message);
        SyntaxError {
            line: self.tok.line,
            message,
            // A zero byte is token 0 in C Lua, whose message then names
            // no token (`if (token)` in `lexerror`).
            near: (self.tok.tok != Tok::Char(0)).then(|| self.near()),
        }
    }

    /// An error about meaning rather than form: C Lua names no token.
    fn semantic_error(&self, message: impl Into<String>) -> SyntaxError {
        SyntaxError {
            line: self.tok.line,
            message: message.into(),
            near: None,
        }
    }

    fn expected(&self, tok: &Tok) -> SyntaxError {
        self.error(format!("{} expected", tok.describe()))
    }

    fn check(&mut self, tok: &Tok) -> Result<(), SyntaxError> {
        if self.tok.tok == *tok {
            self.next()
        } else {
            Err(self.expected(tok))
        }
    }

    fn test(&mut self, tok: &Tok) -> Result<bool, SyntaxError> {
        if self.tok.tok == *tok {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Expects `what`, which closes `who` opened at `line`.
    fn check_match(&mut self, what: &Tok, who: &Tok, line: u32) -> Result<(), SyntaxError> {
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

    fn name(&mut self) -> Result<Name, SyntaxError> {
        if let Tok::Name(name) = &self.tok.tok {
            let name: Name = Rc::from(name.as_slice());
            // Its bytes and the `Rc`'s counts.
            self.spend(name.len() + 16)?;
            self.next()?;
            Ok(name)
        } else {
            Err(self.expected(&Tok::Name(Vec::new())))
        }
    }

    fn enter(&mut self) -> Result<(), SyntaxError> {
        self.level += 1;
        #[cfg(test)]
        STACK_USED.with(|used| used.set(used.get().max(self.guard.used())));
        if self.level > MAX_LEVELS || self.guard.exhausted() {
            return Err(SyntaxError::stack_overflow());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.level -= 1;
    }

    // ---- blocks and statements ----

    fn block_follows(&self, with_until: bool) -> bool {
        match self.tok.tok {
            Tok::Else | Tok::Elseif | Tok::End | Tok::Eof => true,
            Tok::Until => with_until,
            _ => false,
        }
    }

    /// Declares `n` locals in the function being read.
    fn declare(&mut self, n: usize) -> Result<(), SyntaxError> {
        let Some((count, line)) = self.locals.last_mut() else {
            return Ok(());
        };
        *count += n;
        if *count > MAX_LOCALS {
            let line = *line;
            let place = if line == 0 {
                "main function".to_string()
            } else {
                format!("function at line {line}")
            };
            return Err(self.error(format!(
                "too many local variables (limit is {MAX_LOCALS}) in {place}"
            )));
        }
        Ok(())
    }

    /// The locals declared so far, to forget those of a block at its end.
    fn declared(&self) -> usize {
        self.locals.last().map_or(0, |l| l.0)
    }

    fn forget(&mut self, to: usize) {
        if let Some((count, _)) = self.locals.last_mut() {
            *count = to;
        }
    }

    fn block(&mut self) -> Result<Block, SyntaxError> {
        let declared = self.declared();
        let block = self.block_inner();
        self.forget(declared);
        block
    }

    fn block_inner(&mut self) -> Result<Block, SyntaxError> {
        let mut stats = Vec::new();
        let mut ret = None;
        let labels_before = self.labels.len();
        while !self.block_follows(true) {
            if self.tok.tok == Tok::Return {
                self.enter()?;
                ret = Some(self.retstat()?);
                self.leave();
                break;
            }
            if self.tok.tok == Tok::DbColon {
                self.label_run(&mut stats)?;
                continue;
            }
            self.enter()?;
            if let Some(stat) = self.statement()? {
                self.spend(size_of::<Stat>())?;
                stats.push(stat);
            }
            self.leave();
        }
        self.labels.truncate(labels_before);
        Ok(Block {
            stats,
            ret,
            end_line: self.last_line,
        })
    }

    /// Labels in a row (with `;` between), checked as C Lua's `labelstat`
    /// does: it parses the labels that follow one before it checks that one
    /// is not repeated, so the last is checked first, each against the
    /// labels open in this function and those after it in the row.
    fn label_run(&mut self, stats: &mut Vec<Stat>) -> Result<(), SyntaxError> {
        let start = stats.len();
        while matches!(self.tok.tok, Tok::DbColon | Tok::Char(b';')) {
            if self.tok.tok == Tok::DbColon {
                let line = self.tok.line;
                self.spend(size_of::<Stat>())?;
                stats.push(self.label_stat(line)?);
            } else {
                self.next()?;
            }
        }
        let floor = self.label_floors.last().copied().unwrap_or(0);
        for stat in stats[start..].iter().rev() {
            let Stat::Label { name, line } = stat else {
                continue;
            };
            if let Some((_, first)) = self.labels[floor..].iter().find(|(n, _)| n == name) {
                return Err(self.semantic_error(format!(
                    "label '{}' already defined on line {first}",
                    crate::text::name(name)
                )));
            }
            self.labels.push((name.clone(), *line));
        }
        Ok(())
    }

    #[inline(never)]
    fn retstat(&mut self) -> Result<Return, SyntaxError> {
        let line = self.tok.line;
        self.next()?;
        let (exprs, put_lines) = if self.block_follows(true) || self.tok.tok == Tok::Char(b';') {
            (Vec::new(), Vec::new())
        } else {
            self.exprlist()?
        };
        // Before an optional `;`, as C Lua returns.
        let end_line = self.last_line;
        self.test(&Tok::Char(b';'))?;
        Ok(Return {
            exprs,
            put_lines,
            line,
            end_line,
        })
    }

    // Each statement has its own small function, so one nesting level
    // costs little stack (see `stack_per_level`).
    fn statement(&mut self) -> Result<Option<Stat>, SyntaxError> {
        let line = self.tok.line;
        let stat = match self.tok.tok {
            Tok::Char(b';') => {
                self.next()?;
                return Ok(None);
            }
            Tok::If => self.if_stat(line)?,
            Tok::While => self.while_stat(line)?,
            Tok::Do => self.do_stat(line)?,
            Tok::For => self.for_stat(line)?,
            Tok::Repeat => self.repeat_stat(line)?,
            Tok::Function => self.function_stat(line)?,
            Tok::Local => self.local_entry()?,
            Tok::DbColon => self.label_stat(line)?,
            // Only reached when `return` is not where a block may end.
            Tok::Return => return Err(self.error("unexpected symbol")),
            Tok::Break => {
                self.next()?;
                Stat::Break { line }
            }
            Tok::Goto => self.goto_stat(line)?,
            _ => self.expr_stat()?,
        };
        Ok(Some(stat))
    }

    #[inline(never)]
    fn while_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let cond = self.expr()?;
        self.check(&Tok::Do)?;
        let body = self.block()?;
        self.check_match(&Tok::End, &Tok::While, line)?;
        Ok(Stat::While {
            cond,
            body,
            line,
            end_line: self.last_line,
        })
    }

    #[inline(never)]
    fn do_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let body = self.block()?;
        self.check_match(&Tok::End, &Tok::Do, line)?;
        Ok(Stat::Do(body))
    }

    #[inline(never)]
    fn repeat_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let body = self.block()?;
        self.check_match(&Tok::Until, &Tok::Repeat, line)?;
        let cond = self.expr()?;
        Ok(Stat::Repeat { body, cond, line })
    }

    #[inline(never)]
    fn function_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        // funcname: Name {'.' Name} [':' Name]
        let first_line = self.tok.line;
        let name = self.name()?;
        let base = self.node(ExprKind::Name(name), first_line)?;
        let mut suffixes = Vec::new();
        let mut method = false;
        loop {
            let key_line = self.tok.line;
            if self.test(&Tok::Char(b'.'))? {
                let key = self.name()?;
                self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                let end = self.last_line;
                suffixes.push(Suffix::Index(self.node(ExprKind::Str(key), key_line)?, end));
            } else if self.test(&Tok::Char(b':'))? {
                let key = self.name()?;
                self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                let end = self.last_line;
                suffixes.push(Suffix::Index(self.node(ExprKind::Str(key), key_line)?, end));
                method = true;
                break;
            } else {
                break;
            }
        }
        let target = if suffixes.is_empty() {
            base
        } else {
            self.node(ExprKind::Suffixed(Box::new(base), suffixes), first_line)?
        };
        let body = self.func_body(method, line)?;
        Ok(Stat::Function {
            target,
            body: Box::new(body),
            line,
        })
    }

    #[inline(never)]
    fn local_entry(&mut self) -> Result<Stat, SyntaxError> {
        self.next()?;
        if self.test(&Tok::Function)? {
            let name = self.name()?;
            self.declare(1)?;
            // As C Lua: defined at the token after the name.
            let body = self.func_body(false, self.tok.line)?;
            Ok(Stat::LocalFunction {
                name,
                body: Box::new(body),
            })
        } else {
            self.local_stat()
        }
    }

    #[inline(never)]
    fn label_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let name = self.name()?;
        self.check(&Tok::DbColon)?;
        Ok(Stat::Label { name, line })
    }

    #[inline(never)]
    fn goto_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let label = self.name()?;
        Ok(Stat::Goto { label, line })
    }

    #[inline(never)]
    fn if_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        let mut arms = Vec::new();
        let mut orelse = None;
        // `if` or `elseif` is the current token.
        loop {
            self.next()?;
            let cond = self.expr()?;
            self.check(&Tok::Then)?;
            let then_line = self.last_line;
            let block = self.block()?;
            arms.push((cond, block, then_line));
            match self.tok.tok {
                Tok::Elseif => continue,
                Tok::Else => {
                    self.next()?;
                    orelse = Some(self.block()?);
                    break;
                }
                _ => break,
            }
        }
        self.check_match(&Tok::End, &Tok::If, line)?;
        Ok(Stat::If { arms, orelse })
    }

    #[inline(never)]
    fn for_stat(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        let declared = self.declared();
        let stat = self.for_stat_inner(line);
        self.forget(declared);
        stat
    }

    fn for_stat_inner(&mut self, line: u32) -> Result<Stat, SyntaxError> {
        self.next()?;
        let first = self.name()?;
        // Its hidden state (three locals, four for a generic loop) and the
        // variable, as C Lua declares them.
        match self.tok.tok {
            Tok::Char(b'=') => self.declare(4)?,
            _ => self.declare(5)?,
        }
        match self.tok.tok {
            Tok::Char(b'=') => {
                self.next()?;
                let start = self.expr()?;
                self.check(&Tok::Char(b','))?;
                let limit = self.expr()?;
                let step = if self.test(&Tok::Char(b','))? {
                    Some(self.expr()?)
                } else {
                    None
                };
                let do_line = self.tok.line;
                self.check(&Tok::Do)?;
                let body = self.block()?;
                self.check_match(&Tok::End, &Tok::For, line)?;
                Ok(Stat::NumFor(Box::new(NumFor {
                    do_line,
                    end_line: self.last_line,
                    var: first,
                    start,
                    limit,
                    step,
                    body,
                    line,
                })))
            }
            Tok::Char(b',') | Tok::In => {
                let mut names = vec![first];
                while self.test(&Tok::Char(b','))? {
                    names.push(self.name()?);
                    self.declare(1)?;
                }
                self.check(&Tok::In)?;
                let in_line = self.tok.line;
                let (exprs, put_lines) = self.exprlist()?;
                let do_line = self.tok.line;
                self.check(&Tok::Do)?;
                let body = self.block()?;
                self.check_match(&Tok::End, &Tok::For, line)?;
                Ok(Stat::GenFor {
                    names,
                    exprs,
                    put_lines,
                    body,
                    in_line,
                    do_line,
                    end_line: self.last_line,
                })
            }
            _ => Err(self.error("'=' or 'in' expected")),
        }
    }

    #[inline(never)]
    fn local_stat(&mut self) -> Result<Stat, SyntaxError> {
        let mut names = Vec::new();
        let mut close = false;
        loop {
            let name = self.name()?;
            self.declare(1)?;
            let attrib = if self.test(&Tok::Char(b'<'))? {
                let attr = self.name()?;
                self.check(&Tok::Char(b'>'))?;
                match &*attr {
                    b"const" => Attrib::Const,
                    b"close" => {
                        if close {
                            return Err(self
                                .semantic_error("multiple to-be-closed variables in local list"));
                        }
                        close = true;
                        Attrib::Close
                    }
                    other => {
                        return Err(self.semantic_error(format!(
                            "unknown attribute '{}'",
                            crate::text::lossless(other)
                        )));
                    }
                }
            } else {
                Attrib::None
            };
            names.push(LocalName { name, attrib });
            if !self.test(&Tok::Char(b','))? {
                break;
            }
        }
        let (exprs, put_lines) = if self.test(&Tok::Char(b'='))? {
            self.exprlist()?
        } else {
            (Vec::new(), Vec::new())
        };
        Ok(Stat::Local {
            names,
            exprs,
            put_lines,
            end_line: self.last_line,
        })
    }

    #[inline(never)]
    fn expr_stat(&mut self) -> Result<Stat, SyntaxError> {
        let first = self.suffixed_expr()?;
        if matches!(self.tok.tok, Tok::Char(b'=') | Tok::Char(b',')) {
            let mut targets = vec![first];
            let mut target_lines = Vec::new();
            loop {
                if !is_assignable(&targets[targets.len() - 1]) {
                    return Err(self.error("syntax error"));
                }
                target_lines.push(self.tok.line);
                if !self.test(&Tok::Char(b','))? {
                    break;
                }
                // Each target is a nested level in C Lua.
                if targets.len() as u32 + self.level >= MAX_LEVELS {
                    return Err(SyntaxError::stack_overflow());
                }
                targets.push(self.suffixed_expr()?);
            }
            self.check(&Tok::Char(b'='))?;
            let (exprs, put_lines) = self.exprlist()?;
            Ok(Stat::Assign {
                targets,
                target_lines,
                exprs,
                put_lines,
                end_line: self.last_line,
            })
        } else if first.is_multi() && !matches!(first.kind, ExprKind::Vararg) {
            Ok(Stat::Call(first))
        } else {
            Err(self.error("syntax error"))
        }
    }

    // ---- functions ----

    /// `( params ) block end`; `method` adds `self` as the first parameter.
    #[inline(never)]
    fn func_body(&mut self, method: bool, line: u32) -> Result<FuncBody, SyntaxError> {
        self.locals.push((0, line));
        let body = self.func_body_inner(method, line);
        self.locals.pop();
        body
    }

    fn func_body_inner(&mut self, method: bool, line: u32) -> Result<FuncBody, SyntaxError> {
        let mut params: Vec<Name> = Vec::new();
        if method {
            params.push(Rc::from(&b"self"[..]));
            self.declare(1)?;
        }
        let mut vararg = false;
        self.check(&Tok::Char(b'('))?;
        if self.tok.tok != Tok::Char(b')') {
            loop {
                match &self.tok.tok {
                    Tok::Name(_) => {
                        params.push(self.name()?);
                        self.declare(1)?;
                    }
                    Tok::Dots => {
                        self.next()?;
                        vararg = true;
                        break;
                    }
                    _ => return Err(self.error("<name> or '...' expected")),
                }
                if !self.test(&Tok::Char(b','))? {
                    break;
                }
            }
        }
        self.check(&Tok::Char(b')'))?;
        self.functions.push((vararg, line));
        // A function sees only its own labels.
        self.label_floors.push(self.labels.len());
        let body = self.block();
        self.label_floors.pop();
        self.functions.pop();
        let body = body?;
        let end_line = self.tok.line;
        self.check_match(&Tok::End, &Tok::Function, line)?;
        Ok(FuncBody {
            params,
            vararg,
            body,
            line,
            end_line,
            close_line: self.tok.line,
        })
    }

    // ---- expressions ----

    /// Expressions separated by commas, and where C Lua puts each in its
    /// register: when it has read the comma after it, the last at its end.
    fn exprlist(&mut self) -> Result<(Vec<Expr>, Vec<u32>), SyntaxError> {
        let mut exprs = vec![self.expr()?];
        let mut put_lines = Vec::new();
        while self.test(&Tok::Char(b','))? {
            self.spend(size_of::<u32>())?;
            put_lines.push(self.last_line);
            exprs.push(self.expr()?);
        }
        self.spend(size_of::<u32>())?;
        put_lines.push(self.last_line);
        Ok((exprs, put_lines))
    }

    pub(crate) fn expr(&mut self) -> Result<Expr, SyntaxError> {
        self.subexpr(0)
    }

    fn subexpr(&mut self, limit: u8) -> Result<Expr, SyntaxError> {
        self.enter()?;
        let line = self.tok.line;
        let first = if let Some(op) = unop(&self.tok.tok) {
            self.next()?;
            let operand = self.subexpr(UNARY_PRIORITY)?;
            self.node(ExprKind::Unary(op, Box::new(operand)), line)?
        } else {
            self.simple_expr()?
        };
        let mut chain = Vec::new();
        while let Some(op) = binop(&self.tok.tok) {
            let (left, right) = op.priority();
            if left <= limit {
                break;
            }
            let op_line = self.tok.line;
            self.next()?;
            let operand = self.subexpr(right)?;
            self.spend(size_of::<(BinOp, Expr, u32)>() - size_of::<Expr>())?;
            chain.push((op, operand, op_line));
        }
        self.leave();
        Ok(if chain.is_empty() {
            first
        } else {
            self.node(ExprKind::Chain(Box::new(first), chain), line)?
        })
    }

    fn simple_expr(&mut self) -> Result<Expr, SyntaxError> {
        let line = self.tok.line;
        let kind = match &self.tok.tok {
            Tok::Int(i) => ExprKind::Int(*i),
            Tok::Float(f) => ExprKind::Float(*f),
            Tok::Str(s) => ExprKind::Str(Rc::from(s.as_slice())),
            Tok::Nil => ExprKind::Nil,
            Tok::True => ExprKind::True,
            Tok::False => ExprKind::False,
            Tok::Dots => {
                if !self.functions.last().is_some_and(|f| f.0) {
                    return Err(self.error("cannot use '...' outside a vararg function"));
                }
                ExprKind::Vararg
            }
            Tok::Char(b'{') => return self.table(),
            Tok::Function => {
                self.next()?;
                // As C Lua: defined at the token after `function`.
                let body = self.func_body(false, self.tok.line)?;
                return self.node(ExprKind::Function(Box::new(body)), line);
            }
            _ => return self.suffixed_expr(),
        };
        self.next()?;
        self.node(kind, line)
    }

    fn primary_expr(&mut self) -> Result<Expr, SyntaxError> {
        let line = self.tok.line;
        match self.tok.tok {
            Tok::Name(_) => {
                let name = self.name()?;
                self.node(ExprKind::Name(name), line)
            }
            Tok::Char(b'(') => {
                self.next()?;
                let inner = self.expr()?;
                self.check_match(&Tok::Char(b')'), &Tok::Char(b'('), line)?;
                self.node(ExprKind::Paren(Box::new(inner)), line)
            }
            _ => Err(self.error("unexpected symbol")),
        }
    }

    fn suffixed_expr(&mut self) -> Result<Expr, SyntaxError> {
        let line = self.tok.line;
        let base = self.primary_expr()?;
        let mut suffixes = Vec::new();
        loop {
            match self.tok.tok {
                Tok::Char(b'.') => {
                    self.next()?;
                    let key_line = self.tok.line;
                    let key = self.name()?;
                    self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                    let key = self.node(ExprKind::Str(key), key_line)?;
                    suffixes.push(Suffix::Index(key, key_line));
                }
                Tok::Char(b'[') => {
                    self.next()?;
                    let key = self.expr()?;
                    self.check(&Tok::Char(b']'))?;
                    self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                    suffixes.push(Suffix::Index(key, self.last_line));
                }
                Tok::Char(b':') => {
                    self.next()?;
                    let name_line = self.tok.line;
                    let name = self.name()?;
                    let call_line = self.tok.line;
                    let (args, put_lines) = self.call_args(line)?;
                    self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                    suffixes.push(Suffix::Method(name, args, name_line, call_line, put_lines));
                }
                Tok::Char(b'(') | Tok::Str(_) | Tok::Char(b'{') => {
                    let call_line = self.tok.line;
                    let (args, put_lines) = self.call_args(line)?;
                    self.spend(size_of::<Suffix>() - size_of::<Expr>())?;
                    suffixes.push(Suffix::Call(args, call_line, put_lines));
                }
                _ => break,
            }
        }
        Ok(if suffixes.is_empty() {
            base
        } else {
            self.node(ExprKind::Suffixed(Box::new(base), suffixes), line)?
        })
    }

    #[inline(never)]
    /// The arguments, and where C Lua puts each in its register: the last
    /// once it has read the `)`.
    fn call_args(&mut self, _line: u32) -> Result<(Vec<Expr>, Vec<u32>), SyntaxError> {
        let line = self.tok.line;
        match &self.tok.tok {
            Tok::Str(s) => {
                let arg = self.node(ExprKind::Str(Rc::from(s.as_slice())), line)?;
                self.next()?;
                Ok((vec![arg], vec![line]))
            }
            Tok::Char(b'{') => {
                let t = self.table()?;
                let end = t.end_line;
                Ok((vec![t], vec![end]))
            }
            Tok::Char(b'(') => {
                self.next()?;
                let (args, mut put_lines) = if self.tok.tok == Tok::Char(b')') {
                    (Vec::new(), Vec::new())
                } else {
                    self.exprlist()?
                };
                self.check_match(&Tok::Char(b')'), &Tok::Char(b'('), line)?;
                if let Some(last) = put_lines.last_mut() {
                    *last = self.last_line;
                }
                Ok((args, put_lines))
            }
            _ => Err(self.error("function arguments expected")),
        }
    }

    #[inline(never)]
    fn table(&mut self) -> Result<Expr, SyntaxError> {
        let line = self.tok.line;
        // C Lua makes the table before it reads the `{`.
        let made_at = self.last_line;
        self.check(&Tok::Char(b'{'))?;
        let mut fields = Vec::new();
        // The last item, which goes to its register when the next field
        // starts (or at the `}`).
        let mut waiting: Option<usize> = None;
        let mut separator = line;
        while self.tok.tok != Tok::Char(b'}') {
            if let Some(Field::Item(_, l)) = waiting.take().and_then(|i| fields.get_mut(i)) {
                *l = separator;
            }
            let named = matches!(self.tok.tok, Tok::Name(_)) && self.ahead_is(&Tok::Char(b'='))?;
            let field = match &self.tok.tok {
                Tok::Name(_) if named => {
                    let key_line = self.tok.line;
                    let key = self.name()?;
                    self.next()?; // '='
                    let eq = self.last_line;
                    Field::Pair(self.node(ExprKind::Str(key), key_line)?, self.expr()?, eq)
                }
                Tok::Char(b'[') => {
                    self.next()?;
                    let key = self.expr()?;
                    self.check(&Tok::Char(b']'))?;
                    self.check(&Tok::Char(b'='))?;
                    let eq = self.last_line;
                    Field::Pair(key, self.expr()?, eq)
                }
                _ => {
                    waiting = Some(fields.len());
                    Field::Item(self.expr()?, 0)
                }
            };
            self.spend(size_of::<Field>() - size_of::<Expr>())?;
            fields.push(field);
            if !(self.test(&Tok::Char(b','))? || self.test(&Tok::Char(b';'))?) {
                break;
            }
            separator = self.last_line;
        }
        self.check_match(&Tok::Char(b'}'), &Tok::Char(b'{'), line)?;
        if let Some(Field::Item(_, l)) = waiting.and_then(|i| fields.get_mut(i)) {
            *l = self.last_line;
        }
        self.node(ExprKind::Table(fields), made_at)
    }
}

fn is_assignable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(_) => true,
        ExprKind::Suffixed(_, suffixes) => matches!(suffixes.last(), Some(Suffix::Index(..))),
        _ => false,
    }
}

#[cfg(test)]
thread_local! {
    /// The most stack a parse used, for `stack_per_level`.
    static STACK_USED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(levels: usize) -> Vec<String> {
        vec![
            format!("return {}1{}", "(".repeat(levels), ")".repeat(levels)),
            format!("x = {}{}", "{".repeat(levels), "}".repeat(levels)),
            format!("{}{}", "do ".repeat(levels), " end".repeat(levels)),
            format!("return {}1", "- ".repeat(levels)),
            format!("{}{}", "while x do ".repeat(levels), " end".repeat(levels)),
            format!("{}{}", "if x then ".repeat(levels), " end".repeat(levels)),
            format!("return {}1{}", "f(".repeat(levels), ")".repeat(levels)),
            format!(
                "{}{}",
                "function f() ".repeat(levels),
                " end".repeat(levels)
            ),
        ]
    }

    /// What one level of nesting costs, to keep an eye on it: run with
    /// `--nocapture`. C Lua's full 200 levels must fit the budget in a
    /// release build.
    #[test]
    fn stack_per_level() {
        for src in nested(150) {
            STACK_USED.with(|used| used.set(0));
            let result = parse_chunk(src.as_bytes(), StackGuard::new(), usize::MAX);
            let per_level = STACK_USED.with(|used| used.get()) / 150;
            eprintln!("stack per level: {per_level:>6} bytes for {}", &src[..12]);
            if !cfg!(debug_assertions) {
                assert!(result.is_ok());
                assert!(per_level * 200 < crate::stack::STACK_BUDGET);
            }
        }
    }

    fn ok(src: &str) -> Block {
        match parse_chunk(src.as_bytes(), StackGuard::new(), usize::MAX) {
            Ok((b, _)) => b,
            Err(e) => panic!("{src:?}: {} near {:?}", e.message, e.near),
        }
    }

    fn err(src: &str) -> String {
        match parse_chunk(src.as_bytes(), StackGuard::new(), usize::MAX) {
            Ok(_) => panic!("{src:?} parsed"),
            Err(e) => match e.near {
                Some(near) => format!("{}: {} near {}", e.line, e.message, near),
                None => format!("{}: {}", e.line, e.message),
            },
        }
    }

    #[test]
    fn statements_parse() {
        ok("local a, b <const>, c <close> = 1, 2, nil");
        ok("a, b.c, d[1] = 1, 2, 3");
        ok("f() f'x' f{} a.b:c(1)(2) ;;");
        ok("if a then elseif b then else end");
        ok("while x do break end repeat local y until y");
        ok("for i = 1, 10, 2 do end for k, v in pairs(t) do end");
        ok("function a.b.c:m(x, ...) return ... end local function f() end");
        ok("goto done ::done::");
        ok("do return end");
        ok("return 1, 2;");
        ok("local t = {1, 2; x = 1, [3] = 4, f(), ...}");
        ok("x = - - 1 + #t ^ 2 .. 'a' .. 'b' < 3 and not y or z");
        ok("x = 1 // 2 & 3 | 4 ~ 5 << 6 >> 7 ~= ~8");
    }

    #[test]
    fn precedence() {
        // 1 + 2 * 3: the chain at the top is `1 + (2 * 3)`.
        let block = ok("return 1 + 2 * 3");
        let ret = block.ret.unwrap();
        let ExprKind::Chain(first, chain) = &ret.exprs[0].kind else {
            panic!()
        };
        assert!(matches!(first.kind, ExprKind::Int(1)));
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].0, BinOp::Add);
        assert!(matches!(chain[0].1.kind, ExprKind::Chain(..)));
        // 2 ^ 3 ^ 2 is right-associative; -x ^ 2 is -(x ^ 2).
        let block = ok("return -x ^ 2");
        let ExprKind::Unary(UnOp::Neg, inner) = &block.ret.unwrap().exprs[0].kind else {
            panic!()
        };
        assert!(matches!(inner.kind, ExprKind::Chain(..)));
        // a + b - c is one flat chain.
        let block = ok("return a + b - c + d");
        let ExprKind::Chain(_, chain) = &block.ret.unwrap().exprs[0].kind else {
            panic!()
        };
        assert_eq!(chain.len(), 3);
    }

    #[test]
    fn long_chains_stay_flat() {
        let src = format!("return x{}", " + x".repeat(100_000));
        let block = ok(&src);
        let ExprKind::Chain(_, chain) = &block.ret.unwrap().exprs[0].kind else {
            panic!()
        };
        assert_eq!(chain.len(), 100_000);
        ok(&format!("return a{}", ".b".repeat(100_000)));
        ok(&format!("f{}", "()".repeat(100_000)));
    }

    #[test]
    fn nesting_is_limited() {
        // 40 levels fit even a debug build's budget; release takes 200.
        for src in nested(40) {
            ok(&src);
        }
        for deep in [
            format!("return {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
            format!("x = {}", "{".repeat(100_000)),
            "do ".repeat(100_000),
            format!("return {}1", "- ".repeat(100_000)),
            format!("return 'a'{}", " .. 'a'".repeat(1000)),
            format!("a{} = 1", ", a".repeat(500)),
        ] {
            let message = err(&deep);
            assert!(message.contains("C stack overflow"), "{message}");
        }
    }

    #[test]
    fn errors_match_c_lua() {
        assert_eq!(err("x = = 1"), "1: unexpected symbol near '='");
        assert_eq!(err("x"), "1: syntax error near <eof>");
        assert_eq!(err("f() = 1"), "1: syntax error near '='");
        assert_eq!(err("if x then"), "1: 'end' expected near <eof>");
        assert_eq!(
            err("if x then\n\n"),
            "3: 'end' expected (to close 'if' at line 1) near <eof>"
        );
        assert_eq!(err("x = (1"), "1: ')' expected near <eof>");
        assert_eq!(err("local function 1"), "1: <name> expected near '1'");
        assert_eq!(err("for i do"), "1: '=' or 'in' expected near 'do'");
        assert_eq!(err("local x <foo> = 1"), "1: unknown attribute 'foo'");
        assert_eq!(
            err("function f() return ... end"),
            "1: cannot use '...' outside a vararg function near '...'"
        );
        assert_eq!(err("return 1 x = 2"), "1: <eof> expected near 'x'");
        assert_eq!(err("f 1"), "1: syntax error near '1'");
        assert_eq!(err("x = 'abc"), "1: unfinished string near <eof>");
        assert_eq!(err("x = 'abc\ny'"), "1: unfinished string near ''abc'");
        assert_eq!(err("x = 3x"), "1: malformed number near '3x'");
        assert_eq!(err("a.b:c = 1"), "1: function arguments expected near '='");
        assert_eq!(
            err("local a <close>, b <close>"),
            "1: multiple to-be-closed variables in local list"
        );
    }
}
