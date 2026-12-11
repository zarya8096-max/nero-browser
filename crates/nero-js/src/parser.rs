use crate::ast::{AssignOp, BinOp, Expr, ObjEntry, Stmt, UnaryOp, UpdateOp};
use crate::lexer::{tokenize, Token};
use nero_core::{NeroError, Result};

pub fn parse_program(src: &str) -> Result<Vec<Stmt>> {
    let tokens = tokenize(src);
    let mut p = Parser { tokens, pos: 0 };
    let mut stmts = Vec::new();
    while !p.at_eof() {
        stmts.push(p.parse_stmt()?);
    }
    Ok(stmts)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    #[inline]
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens.get(self.pos + offset).unwrap_or(&Token::Eof)
    }

    #[inline]
    fn at_eof(&self) -> bool {
        matches!(self.peek(), Token::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek() == expected {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &Token) -> Result<()> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(NeroError::JavaScript(format!(
                "expected {expected:?}, got {:?}",
                self.peek()
            )))
        }
    }

    fn eat_semi(&mut self) {
        self.eat(&Token::Semi);
    }

    fn parse_stmt(&mut self) -> Result<Stmt> {
        match self.peek() {
            Token::Semi => {
                self.bump();
                Ok(Stmt::Empty)
            }
            Token::LBrace => Ok(Stmt::Block(self.parse_block()?)),
            Token::Var | Token::Let | Token::Const => self.parse_var_decl(true),
            Token::Function => self.parse_fn_decl(),
            Token::If => self.parse_if(),
            Token::Do => self.parse_do_while(),
            Token::While => self.parse_while(),
            Token::Switch => self.parse_switch(),
            Token::For => self.parse_for(),
            Token::Return => {
                self.bump();
                let val = if matches!(self.peek(), Token::Semi | Token::RBrace | Token::Eof) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                self.eat_semi();
                Ok(Stmt::Return(val))
            }
            Token::Break => {
                self.bump();
                self.eat_semi();
                Ok(Stmt::Break)
            }
            Token::Continue => {
                self.bump();
                self.eat_semi();
                Ok(Stmt::Continue)
            }
            Token::Throw => {
                self.bump();
                let e = self.parse_expr()?;
                self.eat_semi();
                Ok(Stmt::Throw(e))
            }
            Token::Try => self.parse_try(),
            _ => {
                let e = self.parse_expr()?;
                self.eat_semi();
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(&Token::LBrace)?;
        let mut stmts = Vec::new();
        while !matches!(self.peek(), Token::RBrace | Token::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&Token::RBrace)?;
        Ok(stmts)
    }

    fn parse_var_decl(&mut self, consume_semi: bool) -> Result<Stmt> {
        self.bump(); // var/let/const
        // Object destructuring: `const { a, b: alias } = expr`
        if self.eat(&Token::LBrace) {
            let mut fields = Vec::new();
            while !matches!(self.peek(), Token::RBrace | Token::Eof) {
                let key = self.bump_prop_name()?;
                let local = if self.eat(&Token::Colon) {
                    self.bump_prop_name()?
                } else {
                    key.clone()
                };
                if self.eat(&Token::Eq) {
                    let _default = self.parse_assign()?;
                }
                fields.push((key, local));
                if !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect(&Token::RBrace)?;
            self.expect(&Token::Eq)?;
            let init = self.parse_expr()?;
            if consume_semi {
                self.eat_semi();
            }
            return Ok(Stmt::DestructureObj { fields, init });
        }
        // Array destructuring: `const [x, y] = expr`
        if self.eat(&Token::LBracket) {
            let mut names = Vec::new();
            while !matches!(self.peek(), Token::RBracket | Token::Eof) {
                self.eat(&Token::Spread);
                if let Token::Ident(n) = self.bump() {
                    names.push(n);
                }
                if !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect(&Token::RBracket)?;
            self.expect(&Token::Eq)?;
            let init = self.parse_expr()?;
            if consume_semi {
                self.eat_semi();
            }
            return Ok(Stmt::DestructureArr { names, init });
        }

        let mut decls = Vec::new();
        loop {
            let name = match self.bump() {
                Token::Ident(n) => n,
                other => {
                    return Err(NeroError::JavaScript(format!(
                        "expected identifier in variable declaration, got {other:?}"
                    )))
                }
            };
            let init = if self.eat(&Token::Eq) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            decls.push(Stmt::VarDecl { name, init });
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        if consume_semi {
            self.eat_semi();
        }
        if decls.len() == 1 {
            Ok(decls.pop().unwrap())
        } else {
            Ok(Stmt::Block(decls))
        }
    }

    fn parse_fn_decl(&mut self) -> Result<Stmt> {
        self.bump(); // function
        let name = match self.bump() {
            Token::Ident(n) => n,
            other => {
                return Err(NeroError::JavaScript(format!(
                    "expected function name, got {other:?}"
                )))
            }
        };
        let params = self.parse_params()?;
        let body = self.parse_block()?;
        Ok(Stmt::FnDecl { name, params, body })
    }

    fn parse_params(&mut self) -> Result<Vec<String>> {
        self.expect(&Token::LParen)?;
        let mut params = Vec::new();
        while !matches!(self.peek(), Token::RParen | Token::Eof) {
            if self.eat(&Token::Spread) {
                // rest parameter
            }
            if let Token::Ident(n) = self.bump() {
                params.push(n);
                if self.eat(&Token::Eq) {
                    let _default = self.parse_assign()?;
                }
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RParen)?;
        Ok(params)
    }

    fn parse_if(&mut self) -> Result<Stmt> {
        self.bump();
        self.expect(&Token::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Token::RParen)?;
        let then_branch = Box::new(self.parse_stmt()?);
        let else_branch = if self.eat(&Token::Else) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
        })
    }

    fn parse_do_while(&mut self) -> Result<Stmt> {
        self.bump(); // do
        let body = Box::new(self.parse_stmt()?);
        self.expect(&Token::While)?;
        self.expect(&Token::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Token::RParen)?;
        self.eat_semi();
        Ok(Stmt::DoWhile { body, cond })
    }

    fn parse_switch(&mut self) -> Result<Stmt> {
        self.bump(); // switch
        self.expect(&Token::LParen)?;
        let disc = self.parse_expr()?;
        self.expect(&Token::RParen)?;
        self.expect(&Token::LBrace)?;
        let mut cases = Vec::new();
        while !matches!(self.peek(), Token::RBrace | Token::Eof) {
            let test = if self.eat(&Token::Case) {
                let e = self.parse_expr()?;
                self.expect(&Token::Colon)?;
                Some(e)
            } else if self.eat(&Token::Default) {
                self.expect(&Token::Colon)?;
                None
            } else {
                break;
            };
            let mut body = Vec::new();
            while !matches!(
                self.peek(),
                Token::Case | Token::Default | Token::RBrace | Token::Eof
            ) {
                body.push(self.parse_stmt()?);
            }
            cases.push((test, body));
        }
        self.expect(&Token::RBrace)?;
        Ok(Stmt::Switch { disc, cases })
    }

    fn parse_while(&mut self) -> Result<Stmt> {
        self.bump();
        self.expect(&Token::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Token::RParen)?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::While { cond, body })
    }

    fn parse_for(&mut self) -> Result<Stmt> {
        self.bump();
        self.expect(&Token::LParen)?;

        // Check for `for (const x of arr)` / `for (let k in obj)`
        if matches!(self.peek(), Token::Var | Token::Let | Token::Const)
            && matches!(self.peek_at(1), Token::Ident(_))
            && matches!(self.peek_at(2), Token::Of | Token::In)
        {
            self.bump();
            let var = match self.bump() {
                Token::Ident(n) => n,
                _ => unreachable!(),
            };
            let is_in = matches!(self.bump(), Token::In);
            let iterable = self.parse_expr()?;
            self.expect(&Token::RParen)?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::ForOf {
                var,
                iterable,
                is_in,
                body,
            });
        }

        let init = if self.eat(&Token::Semi) {
            None
        } else if matches!(self.peek(), Token::Var | Token::Let | Token::Const) {
            let s = self.parse_var_decl(true)?;
            Some(Box::new(s))
        } else {
            let e = self.parse_expr()?;
            self.eat_semi();
            Some(Box::new(Stmt::Expr(e)))
        };

        let cond = if matches!(self.peek(), Token::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&Token::Semi)?;

        let update = if matches!(self.peek(), Token::RParen) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&Token::RParen)?;
        let body = Box::new(self.parse_stmt()?);

        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_try(&mut self) -> Result<Stmt> {
        self.bump();
        let try_block = self.parse_block()?;
        let (catch_var, catch_block) = if self.eat(&Token::Catch) {
            let cv = if self.eat(&Token::LParen) {
                let name = match self.bump() {
                    Token::Ident(n) => Some(n),
                    _ => None,
                };
                self.expect(&Token::RParen)?;
                name
            } else {
                None
            };
            (cv, Some(self.parse_block()?))
        } else {
            (None, None)
        };
        let finally_block = if self.eat(&Token::Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(Stmt::Try {
            try_block,
            catch_var,
            catch_block,
            finally_block,
        })
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_assign()
    }

    fn parse_assign(&mut self) -> Result<Expr> {
        // Check for single-param arrow function `x => ...`
        if let Token::Ident(_) = self.peek() {
            if matches!(self.peek_at(1), Token::Arrow) {
                let param = match self.bump() {
                    Token::Ident(n) => n,
                    _ => unreachable!(),
                };
                self.bump(); // =>
                return self.parse_arrow_body(vec![param]);
            }
        }
        // Check for parenthesized arrow function `(a, b) => ...`
        if let Some(arrow) = self.try_parse_paren_arrow()? {
            return Ok(arrow);
        }

        let left = self.parse_conditional()?;
        let op = match self.peek() {
            Token::Eq => Some(AssignOp::Assign),
            Token::PlusEq => Some(AssignOp::AddAssign),
            Token::MinusEq => Some(AssignOp::SubAssign),
            Token::StarEq => Some(AssignOp::MulAssign),
            Token::SlashEq => Some(AssignOp::DivAssign),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let value = self.parse_assign()?;
            return Ok(Expr::Assign {
                op,
                target: Box::new(left),
                value: Box::new(value),
            });
        }
        Ok(left)
    }

    fn try_parse_paren_arrow(&mut self) -> Result<Option<Expr>> {
        if !matches!(self.peek(), Token::LParen) {
            return Ok(None);
        }
        let saved = self.pos;
        self.bump(); // (
        let mut params = Vec::new();
        let mut ok = true;
        while !matches!(self.peek(), Token::RParen | Token::Eof) {
            if let Token::Ident(n) = self.bump() {
                params.push(n);
            } else {
                ok = false;
                break;
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        if ok && self.eat(&Token::RParen) && self.eat(&Token::Arrow) {
            return Ok(Some(self.parse_arrow_body(params)?));
        }
        self.pos = saved;
        Ok(None)
    }

    fn parse_arrow_body(&mut self, params: Vec<String>) -> Result<Expr> {
        let body = if matches!(self.peek(), Token::LBrace) {
            self.parse_block()?
        } else {
            let e = self.parse_assign()?;
            vec![Stmt::Return(Some(e))]
        };
        Ok(Expr::Function {
            name: None,
            params,
            body,
        })
    }

    fn parse_conditional(&mut self) -> Result<Expr> {
        let cond = self.parse_nullish()?;
        if self.eat(&Token::Question) {
            let then_expr = self.parse_assign()?;
            self.expect(&Token::Colon)?;
            let else_expr = self.parse_assign()?;
            return Ok(Expr::Conditional {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn parse_nullish(&mut self) -> Result<Expr> {
        let mut left = self.parse_or()?;
        while self.eat(&Token::Nullish) {
            let right = self.parse_or()?;
            left = Expr::Binary {
                op: BinOp::Nullish,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut left = self.parse_and()?;
        while self.eat(&Token::OrOr) {
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut left = self.parse_equality()?;
        while self.eat(&Token::AndAnd) {
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match self.peek() {
                Token::EqEq => BinOp::Eq,
                Token::BangEq => BinOp::Ne,
                Token::EqEqEq => BinOp::StrictEq,
                Token::BangEqEq => BinOp::StrictNe,
                _ => break,
            };
            self.bump();
            let right = self.parse_comparison()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Token::Lt => BinOp::Lt,
                Token::Le => BinOp::Le,
                Token::Gt => BinOp::Gt,
                Token::Ge => BinOp::Ge,
                Token::In => BinOp::In,
                _ => break,
            };
            self.bump();
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Token::Plus => BinOp::Add,
                Token::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr> {
        let mut left = self.parse_power()?;
        loop {
            let op = match self.peek() {
                Token::Star => BinOp::Mul,
                Token::Slash => BinOp::Div,
                Token::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.parse_power()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> Result<Expr> {
        let left = self.parse_unary()?;
        if self.eat(&Token::StarStar) {
            let right = self.parse_power()?;
            return Ok(Expr::Binary {
                op: BinOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        match self.peek() {
            Token::Minus => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Plus => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Pos,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Bang => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Typeof => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Typeof,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Void => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Void,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Delete => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Delete,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::PlusPlus => {
                self.bump();
                Ok(Expr::Update {
                    op: UpdateOp::Inc,
                    target: Box::new(self.parse_unary()?),
                    prefix: true,
                })
            }
            Token::MinusMinus => {
                self.bump();
                Ok(Expr::Update {
                    op: UpdateOp::Dec,
                    target: Box::new(self.parse_unary()?),
                    prefix: true,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut expr = if self.eat(&Token::New) {
            let mut callee = self.parse_primary()?;
            while matches!(self.peek(), Token::Dot) {
                self.bump();
                let prop = self.bump_prop_name()?;
                callee = Expr::Member {
                    object: Box::new(callee),
                    property: prop,
                    optional: false,
                };
            }
            let args = if matches!(self.peek(), Token::LParen) {
                self.parse_args()?
            } else {
                Vec::new()
            };
            Expr::New {
                callee: Box::new(callee),
                args,
            }
        } else {
            self.parse_primary()?
        };
        loop {
            match self.peek() {
                Token::Dot | Token::OptChain => {
                    let optional = matches!(self.bump(), Token::OptChain);
                    if matches!(self.peek(), Token::LBracket) {
                        self.bump();
                        let index = self.parse_expr()?;
                        self.expect(&Token::RBracket)?;
                        expr = Expr::Index {
                            object: Box::new(expr),
                            index: Box::new(index),
                            optional,
                        };
                    } else if matches!(self.peek(), Token::LParen) {
                        let args = self.parse_args()?;
                        expr = Expr::Call {
                            callee: Box::new(expr),
                            args,
                            optional,
                        };
                    } else {
                        let prop = self.bump_prop_name()?;
                        expr = Expr::Member {
                            object: Box::new(expr),
                            property: prop,
                            optional,
                        };
                    }
                }
                Token::LBracket => {
                    self.bump();
                    let index = self.parse_expr()?;
                    self.expect(&Token::RBracket)?;
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                        optional: false,
                    };
                }
                Token::LParen => {
                    let args = self.parse_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: false,
                    };
                }
                Token::PlusPlus => {
                    self.bump();
                    expr = Expr::Update {
                        op: UpdateOp::Inc,
                        target: Box::new(expr),
                        prefix: false,
                    };
                }
                Token::MinusMinus => {
                    self.bump();
                    expr = Expr::Update {
                        op: UpdateOp::Dec,
                        target: Box::new(expr),
                        prefix: false,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_args(&mut self) -> Result<Vec<Expr>> {
        self.expect(&Token::LParen)?;
        let mut args = Vec::new();
        while !matches!(self.peek(), Token::RParen | Token::Eof) {
            let is_spread = self.eat(&Token::Spread);
            let e = self.parse_assign()?;
            args.push(if is_spread { Expr::Spread(Box::new(e)) } else { e });
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RParen)?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match self.bump() {
            Token::Undefined => Ok(Expr::Undefined),
            Token::Null => Ok(Expr::Null),
            Token::True => Ok(Expr::Bool(true)),
            Token::False => Ok(Expr::Bool(false)),
            Token::Number(n) => Ok(Expr::Number(n)),
            Token::String(s) => Ok(Expr::String(s)),
            Token::Template(parts) => Ok(Expr::Template(parts)),
            Token::Ident(n) => Ok(Expr::Ident(n)),
            Token::LParen => {
                let e = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                Ok(e)
            }
            Token::LBracket => {
                let mut elems = Vec::new();
                while !matches!(self.peek(), Token::RBracket | Token::Eof) {
                    let is_spread = self.eat(&Token::Spread);
                    let e = self.parse_assign()?;
                    elems.push(if is_spread { Expr::Spread(Box::new(e)) } else { e });
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.expect(&Token::RBracket)?;
                Ok(Expr::Array(elems))
            }
            Token::LBrace => {
                let mut props = Vec::new();
                while !matches!(self.peek(), Token::RBrace | Token::Eof) {
                    if self.eat(&Token::Spread) {
                        props.push(ObjEntry::Spread(self.parse_assign()?));
                    } else if self.eat(&Token::LBracket) {
                        let key_expr = self.parse_expr()?;
                        self.expect(&Token::RBracket)?;
                        self.expect(&Token::Colon)?;
                        let val_expr = self.parse_assign()?;
                        props.push(ObjEntry::Computed(key_expr, val_expr));
                    } else {
                        let key = match self.bump() {
                            Token::Ident(k) | Token::String(k) => k,
                            Token::Number(n) => n.to_string(),
                            other => {
                                return Err(NeroError::JavaScript(format!(
                                    "invalid object key: {other:?}"
                                )))
                            }
                        };
                        let val = if self.eat(&Token::Colon) {
                            self.parse_assign()?
                        } else if matches!(self.peek(), Token::LParen) {
                            let params = self.parse_params()?;
                            let body = self.parse_block()?;
                            Expr::Function {
                                name: Some(key.clone()),
                                params,
                                body,
                            }
                        } else {
                            Expr::Ident(key.clone())
                        };
                        props.push(ObjEntry::Prop(key, val));
                    }
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.expect(&Token::RBrace)?;
                Ok(Expr::Object(props))
            }
            Token::Function => {
                let name = if let Token::Ident(n) = self.peek().clone() {
                    self.bump();
                    Some(n)
                } else {
                    None
                };
                let params = self.parse_params()?;
                let body = self.parse_block()?;
                Ok(Expr::Function { name, params, body })
            }
            other => Err(NeroError::JavaScript(format!(
                "unexpected token in expression: {other:?}"
            ))),
        }
    }

    fn bump_prop_name(&mut self) -> Result<String> {
        Ok(match self.bump() {
            Token::Ident(s) | Token::String(s) => s,
            Token::Default => "default".into(),
            Token::Delete => "delete".into(),
            Token::Return => "return".into(),
            Token::In => "in".into(),
            Token::Of => "of".into(),
            Token::Case => "case".into(),
            Token::New => "new".into(),
            Token::Typeof => "typeof".into(),
            Token::Null => "null".into(),
            Token::True => "true".into(),
            Token::False => "false".into(),
            other => {
                return Err(NeroError::JavaScript(format!(
                    "expected property name, got {other:?}"
                )))
            }
        })
    }
}
