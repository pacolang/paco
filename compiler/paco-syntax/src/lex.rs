//! Hand-written lexer for Paco compiler features.

use paco_diag::{Diagnostic, Reporter};
use paco_span::{FileId, Span};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokenKind {
    Fn,
    Struct,
    Enum,
    Trait,
    Dyn,
    Where,
    Methods,
    Use,
    Let,
    Mut,
    Const,
    Type,
    Module,
    Pub,
    As,
    Extern,
    Unsafe,
    Spawn,
    Select,
    Yield,
    Iter,
    Comptime,
    Quote,
    Match,
    If,
    Else,
    While,
    For,
    In,
    Loop,
    Break,
    Continue,
    Return,
    True,
    False,
    Identifier,
    Lifetime,
    Integer,
    Float,
    String,
    Char,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Equal,
    EqualEqual,
    Bang,
    BangEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    AndAnd,
    OrOr,
    Arrow,
    Colon,
    ColonColon,
    Comma,
    Dot,
    DotDot,
    DotDotDot,
    DotDotEqual,
    Semicolon,
    FatArrow,
    At,
    Ampersand,
    Pipe,
    Underscore,
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Question,
    Hash,
    Caret,
    Tilde,
    PlusEqual,
    MinusEqual,
    StarEqual,
    SlashEqual,
    PercentEqual,
    AmpersandEqual,
    PipeEqual,
    CaretEqual,
    LessLessEqual,
    GreaterGreaterEqual,
    Error,
    Eof,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub lexeme: String,
    pub span: Span,
}

impl Token {
    fn new(kind: TokenKind, lexeme: impl Into<String>, span: Span) -> Self {
        Self { kind, lexeme: lexeme.into(), span }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentKind {
    Line,
    Block,
    Doc,
}

/// A comment the lexer found, with the exact source text (only a line
/// comment's trailing whitespace is trimmed).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub kind: CommentKind,
    pub text: String,
    pub span: Span,
}

/// Lexes `source`, returning the tokens and the comments separately. The
/// parser's token stream contains no comments; the formatter puts them back.
pub fn lex_with_comments(source: &str, file_id: FileId, reporter: &mut Reporter) -> (Vec<Token>, Vec<Comment>) {
    Lexer { source, file_id, reporter, tokens: Vec::new(), comments: Vec::new(), offset: 0 }.run()
}

pub fn lex(source: &str, file_id: FileId, reporter: &mut Reporter) -> Vec<Token> {
    lex_with_comments(source, file_id, reporter).0
}

struct Lexer<'a, 'reporter> {
    source: &'a str,
    file_id: FileId,
    reporter: &'reporter mut Reporter,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    offset: usize,
}

impl Lexer<'_, '_> {
    fn run(mut self) -> (Vec<Token>, Vec<Comment>) {
        while !self.is_at_end() {
            self.scan_token();
        }
        self.tokens.push(Token::new(TokenKind::Eof, "", Span::new(self.file_id, self.offset, self.offset)));
        (self.tokens, self.comments)
    }

    fn scan_token(&mut self) {
        let start = self.offset;
        let Some(ch) = self.advance() else {
            return;
        };

        match ch {
            '(' => self.push(TokenKind::LeftParen, start),
            ')' => self.push(TokenKind::RightParen, start),
            '{' => self.push(TokenKind::LeftBrace, start),
            '}' => self.push(TokenKind::RightBrace, start),
            '[' => self.push(TokenKind::LeftBracket, start),
            ']' => self.push(TokenKind::RightBracket, start),
            ',' => self.push(TokenKind::Comma, start),
            '.' => {
                if self.match_char('.') {
                    if self.match_char('=') {
                        self.push(TokenKind::DotDotEqual, start);
                    } else if self.match_char('.') {
                        self.push(TokenKind::DotDotDot, start);
                    } else {
                        self.push(TokenKind::DotDot, start);
                    }
                } else {
                    self.push(TokenKind::Dot, start);
                }
            }
            ':' if self.match_char(':') => self.push(TokenKind::ColonColon, start),
            ':' => self.push(TokenKind::Colon, start),
            ';' => self.push(TokenKind::Semicolon, start),
            '+' if self.match_char('=') => self.push(TokenKind::PlusEqual, start),
            '+' => self.push(TokenKind::Plus, start),
            '*' if self.match_char('=') => self.push(TokenKind::StarEqual, start),
            '*' => self.push(TokenKind::Star, start),
            '%' if self.match_char('=') => self.push(TokenKind::PercentEqual, start),
            '%' => self.push(TokenKind::Percent, start),
            '-' if self.match_char('>') => self.push(TokenKind::Arrow, start),
            '-' if self.match_char('=') => self.push(TokenKind::MinusEqual, start),
            '-' => self.push(TokenKind::Minus, start),
            '!' if self.match_char('=') => self.push(TokenKind::BangEqual, start),
            '!' => self.push(TokenKind::Bang, start),
            '=' if self.match_char('=') => self.push(TokenKind::EqualEqual, start),
            '=' if self.match_char('>') => self.push(TokenKind::FatArrow, start),
            '=' => self.push(TokenKind::Equal, start),
            // `<<` and `>>` stay two tokens (the parser joins them) so nested
            // generics close one `>` at a time; `<<=` and `>>=` are one.
            '<' if self.peek() == Some('<') && self.peek_next() == Some('=') => {
                self.advance();
                self.advance();
                self.push(TokenKind::LessLessEqual, start);
            }
            '<' if self.match_char('=') => self.push(TokenKind::LessEqual, start),
            '<' => self.push(TokenKind::Less, start),
            '>' if self.peek() == Some('>') && self.peek_next() == Some('=') => {
                self.advance();
                self.advance();
                self.push(TokenKind::GreaterGreaterEqual, start);
            }
            '>' if self.match_char('=') => self.push(TokenKind::GreaterEqual, start),
            '>' => self.push(TokenKind::Greater, start),
            '&' if self.match_char('&') => self.push(TokenKind::AndAnd, start),
            '&' if self.match_char('=') => self.push(TokenKind::AmpersandEqual, start),
            '&' => self.push(TokenKind::Ampersand, start),
            '|' if self.match_char('|') => self.push(TokenKind::OrOr, start),
            '|' if self.match_char('=') => self.push(TokenKind::PipeEqual, start),
            '|' => self.push(TokenKind::Pipe, start),
            '@' => self.push(TokenKind::At, start),
            '?' => self.push(TokenKind::Question, start),
            '#' => self.push(TokenKind::Hash, start),
            '^' if self.match_char('=') => self.push(TokenKind::CaretEqual, start),
            '^' => self.push(TokenKind::Caret, start),
            '~' => self.push(TokenKind::Tilde, start),
            '/' if self.match_char('/') => self.line_comment(start),
            '/' if self.match_char('*') => self.block_comment(start),
            '/' if self.match_char('=') => self.push(TokenKind::SlashEqual, start),
            '/' => self.push(TokenKind::Slash, start),
            '"' => self.string(start),
            '\'' if self.looks_like_char_literal() => self.char_literal(start),
            '\'' if self.peek().is_some_and(is_identifier_start) => self.lifetime(start),
            ch if ch.is_ascii_whitespace() => {}
            ch if ch.is_ascii_digit() => self.number(start),
            ch if is_identifier_start(ch) => self.identifier(start),
            _ => {
                let span = Span::new(self.file_id, start, self.offset);
                self.tokens.push(Token::new(TokenKind::Error, &self.source[start..self.offset], span));
                self.reporter.push(Diagnostic::error("PACO-E0100", span, format!("invalid character `{ch}`")));
            }
        }
    }

    fn string(&mut self, start: usize) {
        let mut escaped = false;
        while let Some(ch) = self.peek() {
            if escaped {
                escaped = false;
                self.advance();
                continue;
            }
            match ch {
                '\\' => {
                    escaped = true;
                    self.advance();
                }
                '"' => break,
                _ => {
                    self.advance();
                }
            }
        }

        if self.is_at_end() {
            let span = Span::new(self.file_id, start, self.offset);
            self.tokens.push(Token::new(TokenKind::Error, &self.source[start..self.offset], span));
            self.reporter.push(Diagnostic::error("PACO-E0101", span, "unterminated string"));
            return;
        }

        self.advance();
        self.push(TokenKind::String, start);
    }

    fn number(&mut self, start: usize) {
        if self.source.as_bytes().get(start) == Some(&b'0') {
            let radix = match self.peek() {
                Some('x' | 'X') => Some(16),
                Some('o' | 'O') => Some(8),
                Some('b' | 'B') => Some(2),
                _ => None,
            };
            if let Some(radix) = radix {
                self.advance();
                self.prefixed_digits(start, radix);
                return;
            }
        }

        while matches!(self.peek(), Some(ch) if ch.is_ascii_digit() || ch == '_') {
            self.advance();
        }
        self.check_no_trailing_separator(start);

        let mut kind = TokenKind::Integer;
        if self.peek() == Some('.') && self.peek_next().is_some_and(|ch| ch.is_ascii_digit()) {
            kind = TokenKind::Float;
            self.advance();
            while matches!(self.peek(), Some(ch) if ch.is_ascii_digit() || ch == '_') {
                self.advance();
            }
            self.check_no_trailing_separator(start);
        }

        self.push(kind, start);
    }

    /// The digits of a `0x`/`0o`/`0b` literal, `self.offset` already past the
    /// prefix letter: every ASCII alphanumeric character and `_` belongs to
    /// the literal (so a later token boundary can't accidentally swallow
    /// part of it), with a `PACO-E0103` for each one not a valid digit of
    /// `radix`, on top of the shared leading/trailing `_` check.
    fn prefixed_digits(&mut self, start: usize, radix: u32) {
        let digits_start = self.offset;
        if self.peek() == Some('_') {
            self.reporter.push(Diagnostic::error(
                "PACO-E0104",
                Span::new(self.file_id, self.offset, self.offset + 1),
                "a numeric literal can't start with a `_` separator",
            ));
        }
        while matches!(self.peek(), Some(ch) if ch.is_ascii_alphanumeric() || ch == '_') {
            let ch = self.advance().expect("just peeked");
            if ch != '_' && !ch.is_digit(radix) {
                self.reporter.push(Diagnostic::error(
                    "PACO-E0103",
                    Span::new(self.file_id, self.offset - ch.len_utf8(), self.offset),
                    format!("`{ch}` is not a valid base-{radix} digit"),
                ));
            }
        }
        if self.offset == digits_start {
            self.reporter.push(Diagnostic::error(
                "PACO-E0103",
                Span::new(self.file_id, start, self.offset),
                format!("expected at least one base-{radix} digit"),
            ));
        }
        self.check_no_trailing_separator(start);
        self.push(TokenKind::Integer, start);
    }

    /// `PACO-E0104`: a numeric literal's separator can't be its first digit
    /// (checked at the call site right after a prefix, where one exists) or
    /// its last.
    fn check_no_trailing_separator(&mut self, start: usize) {
        if self.source[start..self.offset].ends_with('_') {
            self.reporter.push(Diagnostic::error(
                "PACO-E0104",
                Span::new(self.file_id, self.offset - 1, self.offset),
                "a numeric literal can't end with a `_` separator",
            ));
        }
    }

    fn identifier(&mut self, start: usize) {
        while matches!(self.peek(), Some(ch) if is_identifier_continue(ch)) {
            self.advance();
        }

        let lexeme = &self.source[start..self.offset];
        let kind = match lexeme {
            "fn" => TokenKind::Fn,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "trait" => TokenKind::Trait,
            "dyn" => TokenKind::Dyn,
            "where" => TokenKind::Where,
            "methods" => TokenKind::Methods,
            "use" => TokenKind::Use,
            "module" => TokenKind::Module,
            "pub" => TokenKind::Pub,
            "as" => TokenKind::As,
            "extern" => TokenKind::Extern,
            "unsafe" => TokenKind::Unsafe,
            "comptime" => TokenKind::Comptime,
            "quote" => TokenKind::Quote,
            "spawn" => TokenKind::Spawn,
            "select" => TokenKind::Select,
            "yield" => TokenKind::Yield,
            "iter" => TokenKind::Iter,
            "let" => TokenKind::Let,
            "mut" => TokenKind::Mut,
            "const" => TokenKind::Const,
            "type" => TokenKind::Type,
            "match" => TokenKind::Match,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "loop" => TokenKind::Loop,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "return" => TokenKind::Return,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "_" => TokenKind::Underscore,
            _ => TokenKind::Identifier,
        };
        self.push(kind, start);
    }

    fn lifetime(&mut self, start: usize) {
        while matches!(self.peek(), Some(ch) if is_identifier_continue(ch)) {
            self.advance();
        }
        self.push(TokenKind::Lifetime, start);
    }

    /// Disambiguates `'a'` (a char literal) from `'a` (a lifetime, e.g.
    /// `&'a string`) by lookahead: a char literal's content is either a
    /// `\`-escape followed immediately by a closing `'`, or a single
    /// character followed immediately by a closing `'`. A lifetime's
    /// identifier is not immediately followed by a closing `'`.
    fn looks_like_char_literal(&self) -> bool {
        match self.peek() {
            Some('\\') => self.peek_at(2) == Some('\''),
            Some('\'') | None => false,
            Some(_) => self.peek_next() == Some('\''),
        }
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.source[self.offset..].chars().nth(ahead)
    }

    fn char_literal(&mut self, start: usize) {
        if self.peek() == Some('\\') {
            self.advance();
        }
        self.advance();
        if self.peek() == Some('\'') {
            self.advance();
        }
        self.push(TokenKind::Char, start);
    }

    fn line_comment(&mut self, start: usize) {
        while !self.is_at_end() && self.peek() != Some('\n') {
            self.advance();
        }
        let text = self.source[start..self.offset].trim_end();
        let kind =
            if text.starts_with("///") && !text.starts_with("////") { CommentKind::Doc } else { CommentKind::Line };
        self.comments.push(Comment { kind, text: text.to_string(), span: Span::new(self.file_id, start, self.offset) });
    }

    fn block_comment(&mut self, start: usize) {
        while !self.is_at_end() {
            if self.peek() == Some('*') && self.peek_next() == Some('/') {
                self.advance();
                self.advance();
                self.comments.push(Comment {
                    kind: CommentKind::Block,
                    text: self.source[start..self.offset].to_string(),
                    span: Span::new(self.file_id, start, self.offset),
                });
                return;
            }
            self.advance();
        }

        let span = Span::new(self.file_id, start, self.offset);
        self.reporter.push(Diagnostic::error("PACO-E0102", span, "unterminated block comment"));
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token::new(
            kind,
            &self.source[start..self.offset],
            Span::new(self.file_id, start, self.offset),
        ));
    }

    fn advance(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.offset += ch.len_utf8();
        Some(ch)
    }

    fn match_char(&mut self, expected: char) -> bool {
        if self.peek() != Some(expected) {
            return false;
        }
        self.advance();
        true
    }

    fn peek(&self) -> Option<char> {
        self.source[self.offset..].chars().next()
    }

    fn peek_next(&self) -> Option<char> {
        let mut chars = self.source[self.offset..].chars();
        chars.next()?;
        chars.next()
    }

    fn is_at_end(&self) -> bool {
        self.offset >= self.source.len()
    }
}

fn is_identifier_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_identifier_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}
