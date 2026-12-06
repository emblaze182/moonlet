//! The syntax tree the parser builds and the compiler walks.
//!
//! Every tree is at most as deep as the parser's nesting limit: chains that
//! Lua allows at any length (`a + b + c`, `a.b.c()`, `x and y and z`) are
//! one node holding a list, not a left-deep tree.

use std::rc::Rc;

pub(crate) type Name = Rc<[u8]>;

#[derive(Debug)]
pub(crate) struct Block {
    pub stats: Vec<Stat>,
    pub ret: Option<Return>,
    /// The line of its last token (of the one before it, if it is
    /// empty), where C Lua closes it.
    pub end_line: u32,
}

#[derive(Debug)]
pub(crate) struct Return {
    pub exprs: Vec<Expr>,
    /// Where C Lua puts each value in its register (see `Stat::Local`).
    pub put_lines: Vec<u32>,
    pub line: u32,
    /// The line of its last value (of `return` without values), where
    /// C Lua returns.
    pub end_line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attrib {
    None,
    Const,
    Close,
}

#[derive(Debug)]
pub(crate) struct LocalName {
    pub name: Name,
    pub attrib: Attrib,
}

#[derive(Debug)]
pub(crate) enum Stat {
    /// A function call used as a statement.
    Call(Expr),
    /// `end_line`: the line of the statement's last token, where C Lua
    /// puts what the statement itself does (stores, a `<close>` check).
    ///
    /// `put_lines`, in this and other lists of expressions: for each, the
    /// line where C Lua puts its value in its register, which is when it
    /// has read the comma after it (the last: its own last token).
    Local {
        names: Vec<LocalName>,
        exprs: Vec<Expr>,
        put_lines: Vec<u32>,
        end_line: u32,
    },
    Assign {
        targets: Vec<Expr>,
        /// For each target, the line of the token after it, where C Lua
        /// checks that it may be assigned (not a `<const>` local).
        target_lines: Vec<u32>,
        exprs: Vec<Expr>,
        put_lines: Vec<u32>,
        end_line: u32,
    },
    Do(Block),
    /// `end_line`, in loops: the line of their `end`, where C Lua closes
    /// the loop (the variables a `break` leaves, a generic loop's).
    While {
        cond: Expr,
        body: Block,
        line: u32,
        end_line: u32,
    },
    Repeat {
        body: Block,
        cond: Expr,
        line: u32,
    },
    If {
        /// Each condition, its block, and the line of its `then`, where
        /// C Lua tests it.
        arms: Vec<(Expr, Block, u32)>,
        orelse: Option<Block>,
    },
    NumFor(Box<NumFor>),
    GenFor {
        names: Vec<Name>,
        exprs: Vec<Expr>,
        put_lines: Vec<u32>,
        body: Block,
        /// As C Lua's lines: the token after `in` (the iterator's call and
        /// the loop), and `do` (the preparation).
        in_line: u32,
        do_line: u32,
        end_line: u32,
    },
    /// `function a.b.c:m() end`: `target` is where it is stored.
    Function {
        target: Expr,
        body: Box<FuncBody>,
        line: u32,
    },
    LocalFunction {
        name: Name,
        body: Box<FuncBody>,
    },
    Break {
        line: u32,
    },
    Goto {
        label: Name,
        line: u32,
    },
    Label {
        name: Name,
        line: u32,
    },
}

#[derive(Debug)]
pub(crate) struct NumFor {
    pub var: Name,
    pub start: Expr,
    pub limit: Expr,
    pub step: Option<Expr>,
    pub body: Block,
    pub line: u32,
    /// The line of `do`, where C Lua's preparation (and its errors) is.
    pub do_line: u32,
    pub end_line: u32,
}

#[derive(Debug)]
pub(crate) struct FuncBody {
    pub params: Vec<Name>,
    pub vararg: bool,
    pub body: Block,
    pub line: u32,
    pub end_line: u32,
    /// The line of the token after `end`, where C Lua stands when it
    /// closes the function and reports a goto left without a label.
    pub close_line: u32,
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub kind: ExprKind,
    pub line: u32,
    /// The line of its last token (in the padding after `line`: no cost).
    pub end_line: u32,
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

impl BinOp {
    /// Left and right priority, as in the manual's precedence table
    /// (§3.4.8): higher binds tighter; right-associative operators have a
    /// lower right priority.
    pub(crate) fn priority(self) -> (u8, u8) {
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
pub(crate) const UNARY_PRIORITY: u8 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnOp {
    Neg,
    Not,
    Len,
    BNot,
}

#[derive(Debug)]
pub(crate) enum Suffix {
    /// `[key]` or `.name`, and the line where it ends (the `]`, the name).
    Index(Expr, u32),
    /// `(args)`, `{table}` or `"string"`; the line of its first token,
    /// which is the call's line in C Lua; where each argument is put in
    /// its register (see `Stat::Local`; the last: at the `)`).
    Call(Vec<Expr>, u32, Vec<u32>),
    /// `:name(args)`: the line of the name, and of the arguments' first
    /// token; where each argument is put in its register.
    Method(Name, Vec<Expr>, u32, u32, Vec<u32>),
}

#[derive(Debug)]
pub(crate) enum ExprKind {
    Nil,
    True,
    False,
    Vararg,
    Int(i64),
    Float(f64),
    Str(Rc<[u8]>),
    Function(Box<FuncBody>),
    Table(Vec<Field>),
    Name(Name),
    /// `( expr )`: one value.
    Paren(Box<Expr>),
    /// A base and a chain of indexes and calls, applied left to right.
    Suffixed(Box<Expr>, Vec<Suffix>),
    /// A first operand and a chain of operators with their right operands
    /// and lines, applied left to right.
    Chain(Box<Expr>, Vec<(BinOp, Expr, u32)>),
    Unary(UnOp, Box<Expr>),
}

#[derive(Debug)]
pub(crate) enum Field {
    /// `expr`: the next array item, and the line where C Lua puts it in
    /// its register (the separator after it, read when the next field
    /// starts; the last: the `}`).
    Item(Expr, u32),
    /// `name = expr` or `[key] = expr`, and the line of the `=`.
    Pair(Expr, Expr, u32),
}

impl Expr {
    pub(crate) fn new(kind: ExprKind, line: u32) -> Self {
        Expr {
            kind,
            line,
            end_line: line,
        }
    }

    /// Whether this expression may give several values: a call or `...`
    /// not in parentheses.
    pub(crate) fn is_multi(&self) -> bool {
        match &self.kind {
            ExprKind::Vararg => true,
            ExprKind::Suffixed(_, suffixes) => {
                matches!(suffixes.last(), Some(Suffix::Call(..) | Suffix::Method(..)))
            }
            _ => false,
        }
    }
}
