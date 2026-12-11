#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Number(f64),
    String(String),
    Template(Vec<TemplatePart>),
    Ident(String),
    // Keywords
    Var,
    Let,
    Const,
    Function,
    Return,
    If,
    Else,
    Do,
    While,
    For,
    Of,
    In,
    Break,
    Continue,
    True,
    False,
    Null,
    Undefined,
    Typeof,
    New,
    Try,
    Catch,
    Finally,
    Throw,
    Switch,
    Case,
    Default,
    Delete,
    Void,
    // Punctuation & Operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
    OptChain, // ?.
    Spread,   // ...
    Colon,
    Question,
    Arrow, // =>
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusPlus,
    MinusMinus,
    Eq,
    EqEq,
    EqEqEq,
    Bang,
    BangEq,
    BangEqEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Nullish, // ??
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePart {
    Literal(String),
    Expr(String),
}

pub fn tokenize(src: &str) -> Vec<Token> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::with_capacity(src.len() / 4);

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Single-line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // Strings
        if b == b'"' || b == b'\'' {
            let q = b;
            i += 1;
            let mut s = String::new();
            while i < len && bytes[i] != q {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 1;
                    match bytes[i] {
                        b'n' => s.push('\n'),
                        b'r' => s.push('\r'),
                        b't' => s.push('\t'),
                        b'\\' => s.push('\\'),
                        b'\'' => s.push('\''),
                        b'"' => s.push('"'),
                        b'0' => s.push('\0'),
                        other => s.push(other as char),
                    }
                    i += 1;
                } else {
                    let ch = src[i..].chars().next().unwrap();
                    s.push(ch);
                    i += ch.len_utf8();
                }
            }
            if i < len {
                i += 1;
            }
            tokens.push(Token::String(s));
            continue;
        }
        // Template literals
        if b == b'`' {
            i += 1;
            let mut parts = Vec::new();
            let mut lit = String::new();
            while i < len && bytes[i] != b'`' {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 1;
                    match bytes[i] {
                        b'n' => lit.push('\n'),
                        b't' => lit.push('\t'),
                        other => lit.push(other as char),
                    }
                    i += 1;
                } else if bytes[i] == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                    if !lit.is_empty() {
                        parts.push(TemplatePart::Literal(std::mem::take(&mut lit)));
                    }
                    i += 2;
                    let start = i;
                    let mut depth = 1i32;
                    while i < len && depth > 0 {
                        if bytes[i] == b'{' {
                            depth += 1;
                        } else if bytes[i] == b'}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        i += 1;
                    }
                    parts.push(TemplatePart::Expr(src[start..i].to_string()));
                    if i < len && bytes[i] == b'}' {
                        i += 1;
                    }
                } else {
                    let ch = src[i..].chars().next().unwrap();
                    lit.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !lit.is_empty() {
                parts.push(TemplatePart::Literal(lit));
            }
            if i < len {
                i += 1;
            }
            tokens.push(Token::Template(parts));
            continue;
        }
        // Numbers
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            if b == b'0' && i + 1 < len && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                while i < len && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let n = i64::from_str_radix(&src[start + 2..i], 16).unwrap_or(0) as f64;
                tokens.push(Token::Number(n));
                continue;
            }
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if i < len && matches!(bytes[i], b'e' | b'E') {
                i += 1;
                if i < len && matches!(bytes[i], b'+' | b'-') {
                    i += 1;
                }
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let n = src[start..i].parse::<f64>().unwrap_or(0.0);
            tokens.push(Token::Number(n));
            continue;
        }
        // Identifiers & Keywords
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            let ident = &src[start..i];
            let tok = match ident {
                "var" => Token::Var,
                "let" => Token::Let,
                "const" => Token::Const,
                "function" => Token::Function,
                "return" => Token::Return,
                "if" => Token::If,
                "else" => Token::Else,
                "do" => Token::Do,
                "while" => Token::While,
                "for" => Token::For,
                "of" => Token::Of,
                "in" => Token::In,
                "break" => Token::Break,
                "continue" => Token::Continue,
                "true" => Token::True,
                "false" => Token::False,
                "null" => Token::Null,
                "undefined" => Token::Undefined,
                "typeof" => Token::Typeof,
                "new" => Token::New,
                "try" => Token::Try,
                "catch" => Token::Catch,
                "finally" => Token::Finally,
                "throw" => Token::Throw,
                "switch" => Token::Switch,
                "case" => Token::Case,
                "default" => Token::Default,
                "delete" => Token::Delete,
                "void" => Token::Void,
                other => Token::Ident(other.to_string()),
            };
            tokens.push(tok);
            continue;
        }

        // Multi-char operators
        let rem = &src[i..];
        if rem.starts_with("===") {
            tokens.push(Token::EqEqEq);
            i += 3;
        } else if rem.starts_with("!==") {
            tokens.push(Token::BangEqEq);
            i += 3;
        } else if rem.starts_with("...") {
            tokens.push(Token::Spread);
            i += 3;
        } else if rem.starts_with("==") {
            tokens.push(Token::EqEq);
            i += 2;
        } else if rem.starts_with("!=") {
            tokens.push(Token::BangEq);
            i += 2;
        } else if rem.starts_with("<=") {
            tokens.push(Token::Le);
            i += 2;
        } else if rem.starts_with(">=") {
            tokens.push(Token::Ge);
            i += 2;
        } else if rem.starts_with("&&") {
            tokens.push(Token::AndAnd);
            i += 2;
        } else if rem.starts_with("||") {
            tokens.push(Token::OrOr);
            i += 2;
        } else if rem.starts_with("??") {
            tokens.push(Token::Nullish);
            i += 2;
        } else if rem.starts_with("?.") {
            tokens.push(Token::OptChain);
            i += 2;
        } else if rem.starts_with("=>") {
            tokens.push(Token::Arrow);
            i += 2;
        } else if rem.starts_with("++") {
            tokens.push(Token::PlusPlus);
            i += 2;
        } else if rem.starts_with("--") {
            tokens.push(Token::MinusMinus);
            i += 2;
        } else if rem.starts_with("**") {
            tokens.push(Token::StarStar);
            i += 2;
        } else if rem.starts_with("+=") {
            tokens.push(Token::PlusEq);
            i += 2;
        } else if rem.starts_with("-=") {
            tokens.push(Token::MinusEq);
            i += 2;
        } else if rem.starts_with("*=") {
            tokens.push(Token::StarEq);
            i += 2;
        } else if rem.starts_with("/=") {
            tokens.push(Token::SlashEq);
            i += 2;
        } else {
            let tok = match b {
                b'(' => Some(Token::LParen),
                b')' => Some(Token::RParen),
                b'{' => Some(Token::LBrace),
                b'}' => Some(Token::RBrace),
                b'[' => Some(Token::LBracket),
                b']' => Some(Token::RBracket),
                b';' => Some(Token::Semi),
                b',' => Some(Token::Comma),
                b'.' => Some(Token::Dot),
                b':' => Some(Token::Colon),
                b'?' => Some(Token::Question),
                b'+' => Some(Token::Plus),
                b'-' => Some(Token::Minus),
                b'*' => Some(Token::Star),
                b'/' => Some(Token::Slash),
                b'%' => Some(Token::Percent),
                b'=' => Some(Token::Eq),
                b'!' => Some(Token::Bang),
                b'<' => Some(Token::Lt),
                b'>' => Some(Token::Gt),
                _ => None,
            };
            if let Some(t) = tok {
                tokens.push(t);
            }
            i += 1;
        }
    }

    tokens.push(Token::Eof);
    tokens
}
