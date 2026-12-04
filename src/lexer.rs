//! Lexer for BlumScript.

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    Char(char),
    Ident(String),

    // keywords
    Let,
    Var,
    Func,
    If,
    Else,
    While,
    Do,
    For,
    Switch,
    Case,
    Default,
    Enum,
    Return,
    Break,
    Continue,
    Defer,
    True,
    False,
    Null,
    Struct,
    Import,
    Asm,
    AsmRaw(String),
    Sizeof,
    Cast,
    And,
    Or,
    Not,

    // punctuation / operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Colon,
    Dot,
    Arrow,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    AmpAssign,
    PipeAssign,
    CaretAssign,
    ShlAssign,
    ShrAssign,
    PlusPlus,
    MinusMinus,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    NotEq,
    AmpAmp,
    PipePipe,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Shl,
    Shr,
    Eof,
}

pub fn lex(src: &str) -> Result<Vec<Tok>, String> {
    Ok(lex_lines(src)?.0)
}

/// Tokenise `src` and return the 1-based source line of every token.
///
/// The two vectors are parallel (`lines[i]` is the line of `toks[i]`), which
/// keeps the parser free of per-token wrappers while still giving the code
/// generator everything CodeView line tables need.
pub fn lex_lines(src: &str) -> Result<(Vec<Tok>, Vec<u32>), String> {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut out: Vec<Tok> = Vec::new();
    let mut lines: Vec<u32> = Vec::new();

    // line_of[k] = line number of the character at index k
    let mut line_of: Vec<u32> = Vec::with_capacity(n + 1);
    let mut cur = 1u32;
    for &ch in &chars {
        line_of.push(cur);
        if ch == '\n' {
            cur += 1;
        }
    }
    line_of.push(cur);

    while i < n {
        let c = chars[i];
        let tok_start = i;

        if c.is_whitespace() || c == '\u{feff}' {
            i += 1;
            continue;
        }

        // comments
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            loop {
                if i + 1 >= n {
                    return Err("unterminated block comment".into());
                }
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // string
        if c == '"' {
            i += 1;
            let mut s = String::new();
            while i < n && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < n {
                    i += 1;
                    match chars[i] {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        '0' => s.push('\0'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        other => s.push(other),
                    }
                    i += 1;
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            if i >= n {
                return Err("unterminated string literal".into());
            }
            i += 1;
            out.push(Tok::Str(s));
            lines.push(line_of[tok_start]);
            continue;
        }

        // char
        if c == '\'' {
            i += 1;
            if i >= n {
                return Err("unterminated char literal".into());
            }
            let ch = if chars[i] == '\\' {
                i += 1;
                if i >= n {
                    return Err("unterminated char literal".into());
                }
                let e = match chars[i] {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '0' => '\0',
                    '\\' => '\\',
                    '\'' => '\'',
                    other => other,
                };
                i += 1;
                e
            } else {
                let ch = chars[i];
                i += 1;
                ch
            };
            if i >= n || chars[i] != '\'' {
                return Err("unterminated char literal".into());
            }
            i += 1;
            out.push(Tok::Char(ch));
            lines.push(line_of[tok_start]);
            continue;
        }

        // number
        if c.is_ascii_digit() {
            let start = i;
            while i < n && chars[i].is_ascii_digit() {
                i += 1;
            }
            // hex
            if i < n && (chars[i] == 'x' || chars[i] == 'X') && i + 1 < n && chars[i + 1].is_ascii_hexdigit() {
                i += 1;
                while i < n && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let val = i64::from_str_radix(&text[2..], 16).map_err(|e| e.to_string())?;
                out.push(Tok::Int(val));
                lines.push(line_of[tok_start]);
                continue;
            }
            let mut is_float = false;
            if i < n && chars[i] == '.' && i + 1 < n && chars[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let text: String = chars[start..i].iter().collect();
            if is_float {
                out.push(Tok::Float(text.parse::<f64>().map_err(|e| e.to_string())?));
            } else {
                out.push(Tok::Int(text.parse::<i64>().map_err(|e| e.to_string())?));
            }
            lines.push(line_of[tok_start]);
            continue;
        }

        // identifier / keyword
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();

            // raw asm block: asm { ... } captures verbatim text
            if word == "asm" {
                let mut j = i;
                while j < n && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < n && chars[j] == '{' {
                    j += 1;
                    let body_start = j;
                    let mut depth = 1i32;
                    while j < n {
                        if chars[j] == '{' {
                            depth += 1;
                        } else if chars[j] == '}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        j += 1;
                    }
                    if depth != 0 {
                        return Err("unterminated asm block".into());
                    }
                    let raw: String = chars[body_start..j].iter().collect();
                    out.push(Tok::AsmRaw(raw));
                    lines.push(line_of[tok_start]);
                    i = j + 1;
                    continue;
                }
                out.push(Tok::Asm);
                lines.push(line_of[tok_start]);
                continue;
            }

            let tok = match word.as_str() {
                "let" => Tok::Let,
                "var" => Tok::Var,
                "func" => Tok::Func,
                "if" => Tok::If,
                "else" => Tok::Else,
                "while" => Tok::While,
                "do" => Tok::Do,
                "for" => Tok::For,
                "switch" => Tok::Switch,
                "case" => Tok::Case,
                "default" => Tok::Default,
                "enum" => Tok::Enum,
                "return" => Tok::Return,
                "break" => Tok::Break,
                "continue" => Tok::Continue,
                "defer" => Tok::Defer,
                "true" => Tok::True,
                "false" => Tok::False,
                "null" => Tok::Null,
                "struct" => Tok::Struct,
                "import" => Tok::Import,
                "asm" => Tok::Asm,
                "sizeof" => Tok::Sizeof,
                "cast" => Tok::Cast,
                "and" => Tok::And,
                "or" => Tok::Or,
                "not" => Tok::Not,
                _ => Tok::Ident(word),
            };
            out.push(tok);
            lines.push(line_of[tok_start]);
            continue;
        }

        // multi-char operators first (three characters before two)
        let three: Option<Tok> = if i + 2 < n {
            match (c, chars[i + 1], chars[i + 2]) {
                ('<', '<', '=') => Some(Tok::ShlAssign),
                ('>', '>', '=') => Some(Tok::ShrAssign),
                _ => None,
            }
        } else {
            None
        };
        if let Some(t) = three {
            out.push(t);
            lines.push(line_of[tok_start]);
            i += 3;
            continue;
        }

        let two: Option<Tok> = if i + 1 < n {
            match (c, chars[i + 1]) {
                ('=', '=') => Some(Tok::EqEq),
                ('!', '=') => Some(Tok::NotEq),
                ('<', '=') => Some(Tok::Le),
                ('>', '=') => Some(Tok::Ge),
                ('&', '&') => Some(Tok::AmpAmp),
                ('|', '|') => Some(Tok::PipePipe),
                ('<', '<') => Some(Tok::Shl),
                ('>', '>') => Some(Tok::Shr),
                ('-', '>') => Some(Tok::Arrow),
                ('+', '=') => Some(Tok::PlusAssign),
                ('-', '=') => Some(Tok::MinusAssign),
                ('*', '=') => Some(Tok::StarAssign),
                ('/', '=') => Some(Tok::SlashAssign),
                ('%', '=') => Some(Tok::PercentAssign),
                ('&', '=') => Some(Tok::AmpAssign),
                ('|', '=') => Some(Tok::PipeAssign),
                ('^', '=') => Some(Tok::CaretAssign),
                ('+', '+') => Some(Tok::PlusPlus),
                ('-', '-') => Some(Tok::MinusMinus),
                _ => None,
            }
        } else {
            None
        };
        if let Some(t) = two {
            out.push(t);
            lines.push(line_of[tok_start]);
            i += 2;
            continue;
        }

        let tok = match c {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            '[' => Tok::LBracket,
            ']' => Tok::RBracket,
            ';' => Tok::Semi,
            ',' => Tok::Comma,
            ':' => Tok::Colon,
            '.' => Tok::Dot,
            '=' => Tok::Assign,
            '+' => Tok::Plus,
            '-' => Tok::Minus,
            '*' => Tok::Star,
            '/' => Tok::Slash,
            '%' => Tok::Percent,
            '<' => Tok::Lt,
            '>' => Tok::Gt,
            '&' => Tok::Amp,
            '|' => Tok::Pipe,
            '^' => Tok::Caret,
            '~' => Tok::Tilde,
            '!' => Tok::Not,
            other => return Err(format!("unexpected character '{}'", other)),
        };
        out.push(tok);
        lines.push(line_of[tok_start]);
        i += 1;
    }

    out.push(Tok::Eof);
    lines.push(line_of[n]);
    Ok((out, lines))
}
