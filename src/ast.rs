#![allow(dead_code)]
//! AST definitions for BlumScript.

use crate::types::Type;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn c(&self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    Deref,
    AddrOf,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(String),
    Char(char),
    Bool(bool),
    Null,
    Ident(String),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `[a, b, c]`
    ArrayLit(Vec<Expr>),
    /// `Point { x: 1, y: 2 }`
    StructLit(String, Vec<(String, Expr)>),
    Index(Box<Expr>, Box<Expr>),
    Member(Box<Expr>, String),      // dot: value.field
    Arrow(Box<Expr>, String),       // ptr->field
    Assign(String, Box<Expr>),      // name = expr
    AssignLValue(Box<Expr>, Box<Expr>), // lvalue = expr (member/index/deref)
    /// `lvalue op= expr`; the lvalue is evaluated exactly once.
    AssignOp(Box<Expr>, BinOp, Box<Expr>),
    /// `++lvalue` / `lvalue++`; `delta` is +1 or -1, `postfix` controls
    /// whether the old or the new value is the result of the expression.
    IncDec(Box<Expr>, i64, bool),
    Cast(Type, Box<Expr>),
    Sizeof(Type),
    SizeofExpr(Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct FuncDecl {
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub ret: Type,
    /// `func f(a: int, ...)` — extra arguments are passed by the C varargs
    /// convention (positional slots, floats duplicated into the GP registers).
    pub variadic: bool,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<(String, Type)>,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: String,
    /// `(constant, value)` in declaration order.  The parser resolves the
    /// values, so the backend only needs the declaration for diagnostics.
    pub values: Vec<(String, i64)>,
}

#[derive(Clone, Debug)]
pub struct SwitchCase {
    /// `None` is the `default` arm.
    pub value: Option<Expr>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let(String, Option<Type>, Expr),
    Var(String, Option<Type>, Expr),
    Assign(String, Expr),
    Func(FuncDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    DoWhile(Vec<Stmt>, Expr),
    Switch(Expr, Vec<SwitchCase>),
    For(Box<Stmt>, Expr, Box<Stmt>, Vec<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Defer(Box<Stmt>),
    Expr(Expr),
    Block(Vec<Stmt>),
    Asm(String),
    /// Source line marker: the next statement starts on this line.  Emitters
    /// turn it into CodeView line-table entries; it carries no semantics.
    Line(u32),
}
