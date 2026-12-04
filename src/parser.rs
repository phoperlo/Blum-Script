//! Recursive-descent parser for BlumScript.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::lexer::Tok;
use crate::types::Type;

pub struct Parser {
    toks: Vec<Tok>,
    /// Parallel to `toks`: 1-based source line of every token (may be empty).
    lines: Vec<u32>,
    pos: usize,
    /// Compile-time constants introduced by `enum` declarations.  They are
    /// substituted at parse time, so the backends never need an enum type.
    consts: HashMap<String, i64>,
    enum_types: HashSet<String>,
    /// Lexical scopes: name -> is `let` (immutable binding).
    bindings: Vec<HashMap<String, bool>>,
}

impl Parser {
    #[allow(dead_code)]
    pub fn new(toks: Vec<Tok>) -> Self {
        Self {
            toks,
            lines: Vec::new(),
            pos: 0,
            consts: HashMap::new(),
            enum_types: HashSet::new(),
            bindings: vec![HashMap::new()],
        }
    }

    pub fn with_lines(toks: Vec<Tok>, lines: Vec<u32>) -> Self {
        Self {
            toks,
            lines,
            pos: 0,
            consts: HashMap::new(),
            enum_types: HashSet::new(),
            bindings: vec![HashMap::new()],
        }
    }

    /// Source line of the token under the cursor (0 when unknown).
    fn line(&self) -> u32 {
        self.lines.get(self.pos).copied().unwrap_or(0)
    }

    /// Public diagnostic view of the cursor line.
    pub fn current_line(&self) -> u32 {
        self.line()
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.pos]
    }

    fn peek_at(&self, off: usize) -> &Tok {
        let idx = (self.pos + off).min(self.toks.len() - 1);
        &self.toks[idx]
    }

    fn advance(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn same(a: &Tok, b: &Tok) -> bool {
        std::mem::discriminant(a) == std::mem::discriminant(b)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if Self::same(self.peek(), t) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &Tok) -> Result<(), String> {
        if Self::same(self.peek(), t) {
            self.advance();
            Ok(())
        } else {
            Err(format!("expected {:?}, got {:?}", t, self.peek()))
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        match self.advance() {
            Tok::Ident(s) => Ok(s),
            other => Err(format!("expected identifier, got {:?}", other)),
        }
    }

    fn binding_is_let(&self, name: &str) -> bool {
        for scope in self.bindings.iter().rev() {
            if let Some(is_let) = scope.get(name) {
                return *is_let;
            }
        }
        false
    }

    fn check_mutable(&self, name: &str) -> Result<(), String> {
        if self.binding_is_let(name) {
            Err(format!("cannot assign to immutable binding '{}'", name))
        } else {
            Ok(())
        }
    }

    fn declare_binding(&mut self, name: &str, is_let: bool) {
        self.bindings
            .last_mut()
            .expect("parser scope stack is never empty")
            .insert(name.to_string(), is_let);
    }

    // ---------------- program ----------------

    pub fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut stmts = Vec::new();
        while *self.peek() != Tok::Eof {
            let line = self.line();
            if line != 0 {
                stmts.push(Stmt::Line(line));
            }
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.expect(&Tok::LBrace)?;
        self.bindings.push(HashMap::new());
        let mut stmts = Vec::new();
        while *self.peek() != Tok::RBrace && *self.peek() != Tok::Eof {
            let line = self.line();
            if line != 0 {
                stmts.push(Stmt::Line(line));
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&Tok::RBrace)?;
        self.bindings.pop();
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        match self.peek().clone() {
            Tok::Let | Tok::Var => self.parse_var_decl(),
            Tok::Func => self.parse_func_decl(),
            Tok::Struct => self.parse_struct_decl(),
            Tok::Enum => self.parse_enum_decl(),
            Tok::If => self.parse_if(),
            Tok::While => self.parse_while(),
            Tok::Do => self.parse_do_while(),
            Tok::Switch => self.parse_switch(),
            Tok::For => self.parse_for(),
            Tok::Return => {
                self.advance();
                if self.eat(&Tok::Semi) {
                    Ok(Stmt::Return(None))
                } else {
                    let e = self.parse_expr()?;
                    self.expect(&Tok::Semi)?;
                    Ok(Stmt::Return(Some(e)))
                }
            }
            Tok::Break => {
                self.advance();
                self.expect(&Tok::Semi)?;
                Ok(Stmt::Break)
            }
            Tok::Continue => {
                self.advance();
                self.expect(&Tok::Semi)?;
                Ok(Stmt::Continue)
            }
            Tok::Defer => {
                self.advance();
                let inner = self.parse_stmt()?;
                Ok(Stmt::Defer(Box::new(inner)))
            }
            Tok::AsmRaw(raw) => {
                self.advance();
                Ok(Stmt::Asm(raw))
            }
            Tok::Asm => {
                // asm without braces is an error
                Err("asm must be followed by a brace block".into())
            }
            Tok::LBrace => {
                let b = self.parse_block()?;
                Ok(Stmt::Block(b))
            }
            Tok::Ident(name) if Self::same(self.peek_at(1), &Tok::Assign) => {
                // assignment statement
                self.check_mutable(&name)?;
                self.advance();
                self.advance();
                let e = self.parse_expr()?;
                self.expect(&Tok::Semi)?;
                Ok(Stmt::Assign(name, e))
            }
            _ => {
                let e = self.parse_expr()?;
                self.expect(&Tok::Semi)?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn parse_var_decl(&mut self) -> Result<Stmt, String> {
        let is_let = matches!(self.peek(), Tok::Let);
        self.advance();
        let name = self.expect_ident()?;
        let ty = if self.eat(&Tok::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let init = if self.eat(&Tok::Assign) {
            self.parse_expr()?
        } else {
            Expr::Int(0)
        };
        self.expect(&Tok::Semi)?;
        self.declare_binding(&name, is_let);
        if is_let {
            Ok(Stmt::Let(name, ty, init))
        } else {
            Ok(Stmt::Var(name, ty, init))
        }
    }

    fn parse_func_decl(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::Func)?;
        let name = self.expect_ident()?;
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        let mut variadic = false;
        if *self.peek() != Tok::RParen {
            loop {
                // `...` вЂ” the function takes extra arguments.
                if *self.peek() == Tok::Dot {
                    self.advance();
                    self.expect(&Tok::Dot)?;
                    self.expect(&Tok::Dot)?;
                    variadic = true;
                    break;
                }
                let p = self.expect_ident()?;
                self.expect(&Tok::Colon)?;
                let t = self.parse_type()?;
                params.push((p, t));
                if self.eat(&Tok::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        let ret = if self.eat(&Tok::Arrow) {
            self.parse_type()?
        } else {
            Type::Void
        };
        let body = self.parse_block()?;
        Ok(Stmt::Func(FuncDecl {
            name,
            params,
            ret,
            variadic,
            body,
        }))
    }

    fn parse_struct_decl(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::Struct)?;
        let name = self.expect_ident()?;
        self.expect(&Tok::LBrace)?;
        let mut fields = Vec::new();
        while *self.peek() != Tok::RBrace && *self.peek() != Tok::Eof {
            let f = self.expect_ident()?;
            self.expect(&Tok::Colon)?;
            let t = self.parse_type()?;
            self.expect(&Tok::Semi)?;
            fields.push((f, t));
        }
        self.expect(&Tok::RBrace)?;
        self.eat(&Tok::Semi);
        Ok(Stmt::Struct(StructDecl { name, fields }))
    }

    fn parse_enum_decl(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::Enum)?;
        let name = self.expect_ident()?;
        self.enum_types.insert(name.clone());
        self.expect(&Tok::LBrace)?;
        let mut values = Vec::new();
        let mut next = 0i64;
        while *self.peek() != Tok::RBrace && *self.peek() != Tok::Eof {
            let cname = self.expect_ident()?;
            let value = if self.eat(&Tok::Assign) {
                let e = self.parse_expr()?;
                self.eval_const(&e)?
            } else {
                next
            };
            self.consts.insert(cname.clone(), value);
            values.push((cname, value));
            next = value.wrapping_add(1);
            if self.eat(&Tok::Comma) {
                continue;
            }
            break;
        }
        self.expect(&Tok::RBrace)?;
        self.eat(&Tok::Semi);
        Ok(Stmt::Enum(EnumDecl { name, values }))
    }

    fn eval_const(&self, e: &Expr) -> Result<i64, String> {
        match e {
            Expr::Int(v) => Ok(*v),
            Expr::Char(c) => Ok(*c as i64),
            Expr::Bool(b) => Ok(*b as i64),
            Expr::Ident(n) => self
                .consts
                .get(n)
                .copied()
                .ok_or_else(|| format!("'{}' is not an enum constant", n)),
            Expr::Unary(UnOp::Neg, x) => Ok(self.eval_const(x)?.wrapping_neg()),
            Expr::Unary(UnOp::BitNot, x) => Ok(!self.eval_const(x)?),
            Expr::Binary(op, l, r) => {
                let a = self.eval_const(l)?;
                let b = self.eval_const(r)?;
                Ok(match op {
                    BinOp::Add => a.wrapping_add(b),
                    BinOp::Sub => a.wrapping_sub(b),
                    BinOp::Mul => a.wrapping_mul(b),
                    BinOp::Div => {
                        if b == 0 {
                            return Err("division by zero in enum constant".into());
                        }
                        a.wrapping_div(b)
                    }
                    BinOp::Mod => {
                        if b == 0 {
                            return Err("division by zero in enum constant".into());
                        }
                        a.wrapping_rem(b)
                    }
                    BinOp::BitAnd => a & b,
                    BinOp::BitOr => a | b,
                    BinOp::BitXor => a ^ b,
                    BinOp::Shl => a.wrapping_shl(b as u32),
                    BinOp::Shr => a.wrapping_shr(b as u32),
                    _ => return Err("unsupported operator in enum constant".into()),
                })
            }
            _ => Err("enum value must be a constant integer expression".into()),
        }
    }

    fn parse_if(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::If)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        let then_b = self.parse_block()?;
        let else_b = if self.eat(&Tok::Else) {
            if *self.peek() == Tok::If {
                vec![self.parse_stmt()?]
            } else {
                self.parse_block()?
            }
        } else {
            Vec::new()
        };
        Ok(Stmt::If(cond, then_b, else_b))
    }

    fn parse_while(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::While)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        let body = self.parse_block()?;
        Ok(Stmt::While(cond, body))
    }

    fn parse_do_while(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::Do)?;
        let body = self.parse_block()?;
        self.expect(&Tok::While)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        self.expect(&Tok::Semi)?;
        Ok(Stmt::DoWhile(body, cond))
    }

    fn parse_switch(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::Switch)?;
        self.expect(&Tok::LParen)?;
        let subject = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        self.expect(&Tok::LBrace)?;
        let mut cases = Vec::new();
        let mut seen_default = false;
        while *self.peek() != Tok::RBrace && *self.peek() != Tok::Eof {
            let value = match self.peek().clone() {
                Tok::Case => {
                    self.advance();
                    let e = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    Some(e)
                }
                Tok::Default => {
                    self.advance();
                    self.expect(&Tok::Colon)?;
                    if seen_default {
                        return Err("duplicate `default` in switch".into());
                    }
                    seen_default = true;
                    None
                }
                other => {
                    return Err(format!(
                        "expected `case` or `default` in switch, got {:?}",
                        other
                    ))
                }
            };
            let mut body = Vec::new();
            while !matches!(self.peek(), Tok::Case | Tok::Default | Tok::RBrace | Tok::Eof) {
                let line = self.line();
                if line != 0 {
                    body.push(Stmt::Line(line));
                }
                body.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase { value, body });
        }
        self.expect(&Tok::RBrace)?;
        Ok(Stmt::Switch(subject, cases))
    }

    fn parse_simple_stmt(&mut self) -> Result<Stmt, String> {
        // for-loop init/update: no trailing semicolon
        match self.peek().clone() {
            Tok::Let | Tok::Var => {
                let is_let = matches!(self.peek(), Tok::Let);
                self.advance();
                let name = self.expect_ident()?;
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                let init = if self.eat(&Tok::Assign) {
                    self.parse_expr()?
                } else {
                    Expr::Int(0)
                };
                self.declare_binding(&name, is_let);
                if is_let {
                    Ok(Stmt::Let(name, ty, init))
                } else {
                    Ok(Stmt::Var(name, ty, init))
                }
            }
            Tok::Ident(name) if Self::same(self.peek_at(1), &Tok::Assign) => {
                self.check_mutable(&name)?;
                self.advance();
                self.advance();
                let e = self.parse_expr()?;
                Ok(Stmt::Assign(name, e))
            }
            _ => {
                let e = self.parse_expr()?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn parse_for(&mut self) -> Result<Stmt, String> {
        self.expect(&Tok::For)?;
        self.expect(&Tok::LParen)?;
        self.bindings.push(HashMap::new());
        let init = self.parse_simple_stmt()?;
        self.expect(&Tok::Semi)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::Semi)?;
        let update = self.parse_simple_stmt()?;
        self.expect(&Tok::RParen)?;
        let body = self.parse_block()?;
        self.bindings.pop();
        Ok(Stmt::For(Box::new(init), cond, Box::new(update), body))
    }

    // ---------------- types ----------------

    fn primitive_type(name: &str) -> bool {
        matches!(
            name,
            "int" | "uint" | "float" | "double" | "bool" | "char" | "byte" | "void" | "string"
        )
    }

    pub fn parse_type(&mut self) -> Result<Type, String> {
        if self.eat(&Tok::Star) {
            let inner = self.parse_type()?;
            return Ok(Type::Ptr(Box::new(inner)));
        }
        let name = match self.peek().clone() {
            Tok::Ident(s) => {
                self.advance();
                s
            }
            other => return Err(format!("expected type name, got {:?}", other)),
        };
        let mut ty = match name.as_str() {
            _ if self.enum_types.contains(&name) => Type::Int,
            "int" => Type::Int,
            "uint" => Type::UInt,
            "float" | "double" => Type::Float,
            "bool" => Type::Bool,
            "char" => Type::Char,
            "byte" => Type::Byte,
            "void" => Type::Void,
            "string" => Type::String,
            _ => Type::Named(name),
        };
        if self.eat(&Tok::LBracket) {
            let n = match self.peek() {
                Tok::Int(v) => *v,
                _ => return Err("array size must be an integer literal".into()),
            };
            self.advance();
            self.expect(&Tok::RBracket)?;
            ty = Type::Array(Box::new(ty), n as usize);
        }
        Ok(ty)
    }

    // ---------------- expressions ----------------

    pub fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expr, String> {
        let lhs = self.parse_or()?;
        if self.eat(&Tok::Assign) {
            let rhs = self.parse_assignment()?;
            return Ok(match lhs {
                Expr::Ident(name) => {
                    self.check_mutable(&name)?;
                    Expr::Assign(name, Box::new(rhs))
                }
                other => Expr::AssignLValue(Box::new(other), Box::new(rhs)),
            });
        }
        let op = match self.peek() {
            Tok::PlusAssign => Some(BinOp::Add),
            Tok::MinusAssign => Some(BinOp::Sub),
            Tok::StarAssign => Some(BinOp::Mul),
            Tok::SlashAssign => Some(BinOp::Div),
            Tok::PercentAssign => Some(BinOp::Mod),
            Tok::AmpAssign => Some(BinOp::BitAnd),
            Tok::PipeAssign => Some(BinOp::BitOr),
            Tok::CaretAssign => Some(BinOp::BitXor),
            Tok::ShlAssign => Some(BinOp::Shl),
            Tok::ShrAssign => Some(BinOp::Shr),
            _ => None,
        };
        if let Some(op) = op {
            if let Expr::Ident(name) = &lhs {
                self.check_mutable(name)?;
            }
            self.advance();
            let rhs = self.parse_assignment()?;
            return Ok(Expr::AssignOp(Box::new(lhs), op, Box::new(rhs)));
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        loop {
            if self.eat(&Tok::Or) || self.eat(&Tok::PipePipe) {
                let right = self.parse_and()?;
                left = Expr::Binary(BinOp::Or, Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_bitor()?;
        loop {
            if self.eat(&Tok::And) || self.eat(&Tok::AmpAmp) {
                let right = self.parse_bitor()?;
                left = Expr::Binary(BinOp::And, Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_bitor(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_bitxor()?;
        while self.eat(&Tok::Pipe) {
            let right = self.parse_bitxor()?;
            left = Expr::Binary(BinOp::BitOr, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bitxor(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_bitand()?;
        while self.eat(&Tok::Caret) {
            let right = self.parse_bitand()?;
            left = Expr::Binary(BinOp::BitXor, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bitand(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_equality()?;
        while self.eat(&Tok::Amp) {
            let right = self.parse_equality()?;
            left = Expr::Binary(BinOp::BitAnd, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_relational()?;
        loop {
            if self.eat(&Tok::EqEq) {
                let right = self.parse_relational()?;
                left = Expr::Binary(BinOp::Eq, Box::new(left), Box::new(right));
            } else if self.eat(&Tok::NotEq) {
                let right = self.parse_relational()?;
                left = Expr::Binary(BinOp::Ne, Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_shift()?;
        loop {
            let op = match self.peek() {
                Tok::Lt => BinOp::Lt,
                Tok::Gt => BinOp::Gt,
                Tok::Le => BinOp::Le,
                Tok::Ge => BinOp::Ge,
                _ => break,
            };
            self.advance();
            let right = self.parse_shift()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_shift(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                _ => break,
            };
            self.advance();
            let right = self.parse_additive()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::Percent => BinOp::Mod,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Tok::PlusPlus => {
                self.advance();
                let e = self.parse_unary()?;
                if let Expr::Ident(name) = &e {
                    self.check_mutable(name)?;
                }
                Ok(Expr::IncDec(Box::new(e), 1, false))
            }
            Tok::MinusMinus => {
                self.advance();
                let e = self.parse_unary()?;
                if let Expr::Ident(name) = &e {
                    self.check_mutable(name)?;
                }
                Ok(Expr::IncDec(Box::new(e), -1, false))
            }
            Tok::Minus => {
                self.advance();
                Ok(Expr::Unary(UnOp::Neg, Box::new(self.parse_unary()?)))
            }
            Tok::Not => {
                self.advance();
                Ok(Expr::Unary(UnOp::Not, Box::new(self.parse_unary()?)))
            }
            Tok::Tilde => {
                self.advance();
                Ok(Expr::Unary(UnOp::BitNot, Box::new(self.parse_unary()?)))
            }
            Tok::Star => {
                self.advance();
                Ok(Expr::Unary(UnOp::Deref, Box::new(self.parse_unary()?)))
            }
            Tok::Amp => {
                self.advance();
                Ok(Expr::Unary(UnOp::AddrOf, Box::new(self.parse_unary()?)))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek().clone() {
                Tok::LParen => {
                    // call only makes sense on a plain identifier
                    if let Expr::Ident(name) = &e {
                        self.advance();
                        let mut args = Vec::new();
                        if *self.peek() != Tok::RParen {
                            loop {
                                args.push(self.parse_expr()?);
                                if self.eat(&Tok::Comma) {
                                    continue;
                                }
                                break;
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        e = Expr::Call(name.clone(), args);
                    } else {
                        return Err("only named functions can be called".into());
                    }
                }
                Tok::LBrace if matches!(e, Expr::Ident(_)) => {
                    let Expr::Ident(name) = e.clone() else {
                        unreachable!()
                    };
                    self.advance();
                    let mut fields = Vec::new();
                    if *self.peek() != Tok::RBrace {
                        loop {
                            if *self.peek() == Tok::RBrace {
                                break;
                            }
                            let f = self.expect_ident()?;
                            self.expect(&Tok::Colon)?;
                            let v = self.parse_expr()?;
                            fields.push((f, v));
                            if self.eat(&Tok::Comma) {
                                continue;
                            }
                            break;
                        }
                    }
                    self.expect(&Tok::RBrace)?;
                    e = Expr::StructLit(name, fields);
                }
                Tok::LBracket => {
                    self.advance();
                    let idx = self.parse_expr()?;
                    self.expect(&Tok::RBracket)?;
                    e = Expr::Index(Box::new(e), Box::new(idx));
                }
                Tok::Dot => {
                    self.advance();
                    let field = self.expect_ident()?;
                    e = Expr::Member(Box::new(e), field);
                }
                Tok::Arrow => {
                    self.advance();
                    let field = self.expect_ident()?;
                    e = Expr::Arrow(Box::new(e), field);
                }
                Tok::PlusPlus => {
                    if let Expr::Ident(name) = &e {
                        self.check_mutable(name)?;
                    }
                    self.advance();
                    e = Expr::IncDec(Box::new(e), 1, true);
                }
                Tok::MinusMinus => {
                    if let Expr::Ident(name) = &e {
                        self.check_mutable(name)?;
                    }
                    self.advance();
                    e = Expr::IncDec(Box::new(e), -1, true);
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.advance() {
            Tok::Int(v) => Ok(Expr::Int(v)),
            Tok::Float(v) => Ok(Expr::Float(v)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::Char(c) => Ok(Expr::Char(c)),
            Tok::True => Ok(Expr::Bool(true)),
            Tok::False => Ok(Expr::Bool(false)),
            Tok::Null => Ok(Expr::Null),
            Tok::Ident(name) => {
                if let Some(v) = self.consts.get(&name) {
                    Ok(Expr::Int(*v))
                } else {
                    Ok(Expr::Ident(name))
                }
            }
            Tok::LBracket => {
                let mut elems = Vec::new();
                if *self.peek() != Tok::RBracket {
                    loop {
                        if *self.peek() == Tok::RBracket {
                            break;
                        }
                        elems.push(self.parse_expr()?);
                        if self.eat(&Tok::Comma) {
                            continue;
                        }
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::ArrayLit(elems))
            }
            Tok::LParen => {
                let e = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(e)
            }
            Tok::Cast => {
                self.expect(&Tok::Lt)?;
                let ty = self.parse_type()?;
                self.expect(&Tok::Gt)?;
                self.expect(&Tok::LParen)?;
                let e = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::Cast(ty, Box::new(e)))
            }
            Tok::Sizeof => {
                self.expect(&Tok::LParen)?;
                let is_type = match self.peek() {
                    Tok::Ident(name) => Self::primitive_type(name),
                    Tok::Star => matches!(self.peek_at(1), Tok::Ident(name) if Self::primitive_type(name)),
                    _ => false,
                };
                let e = if is_type {
                    let ty = self.parse_type()?;
                    Expr::Sizeof(ty)
                } else {
                    Expr::SizeofExpr(Box::new(self.parse_expr()?))
                };
                self.expect(&Tok::RParen)?;
                Ok(e)
            }
            other => Err(format!("unexpected token in expression: {:?}", other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Result<Vec<Stmt>, String> {
        let (toks, lines) = crate::lexer::lex_lines(src)?;
        let mut p = Parser::with_lines(toks, lines);
        p.parse_program()
    }

    #[test]
    fn parses_modern_control_flow() {
        let src = r#"
            enum Color { Red, Green = 5, Blue }
            struct P { x: int; y: int; }
            func main() -> int {
                var i: int = 0;
                var a: int[3] = [1, 2, 3];
                var p: P = P { x: 4, y: 5 };
                i += 2;
                i++;
                ++i;
                do { i--; } while (i > 0);
                switch (i) {
                    case 1:
                        i = 2;
                        break;
                    default:
                        i = 3;
                }
                print(sizeof(i), sizeof(a), sizeof(P), Blue);
                return i;
            }
        "#;
        let program = parse(src).expect("modern syntax should parse");
        assert!(program
            .iter()
            .any(|s| matches!(s, Stmt::Enum(e) if e.values.len() == 3)));
        assert!(program
            .iter()
            .any(|s| matches!(s, Stmt::Func(f) if f.name == "main")));
    }

    #[test]
    fn rejects_assignment_to_let() {
        let src = "func main() -> int { let x: int = 1; x = 2; return x; }";
        let err = parse(src).unwrap_err();
        assert!(err.contains("immutable binding"), "unexpected error: {err}");
    }

    #[test]
    fn sizeof_expression_and_type() {
        let src = "func main() -> int { var x: int = 1; return sizeof(x) + sizeof(int); }";
        let program = parse(src).expect("sizeof should parse");
        let body = program
            .iter()
            .find_map(|s| match s {
                Stmt::Func(f) => Some(&f.body),
                _ => None,
            })
            .expect("main function should be present");
        let ret = body.iter().find_map(|s| match s {
            Stmt::Return(Some(e)) => Some(e),
            _ => None,
        });
        assert!(matches!(
            ret,
            Some(Expr::Binary(_, _, _))
        ));
    }
}
