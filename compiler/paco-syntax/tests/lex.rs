use paco_diag::Reporter;
use paco_span::{FileId, SourceMap, Span};
use paco_syntax::lex::{TokenKind, lex, lex_around};

#[test]
fn lexer_tokenizes_core_program() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "fn main() { print(\"Hello, world!\") }");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(
        kinds,
        vec![
            TokenKind::Fn,
            TokenKind::Identifier,
            TokenKind::LeftParen,
            TokenKind::RightParen,
            TokenKind::LeftBrace,
            TokenKind::Identifier,
            TokenKind::LeftParen,
            TokenKind::String,
            TokenKind::RightParen,
            TokenKind::RightBrace,
            TokenKind::Eof,
        ]
    );
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_brackets() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "[]T");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(kinds, vec![TokenKind::LeftBracket, TokenKind::RightBracket, TokenKind::Identifier, TokenKind::Eof,]);
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_const_as_a_keyword_not_an_identifier() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "const TILE: i64 = 64;");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(
        kinds,
        vec![
            TokenKind::Const,
            TokenKind::Identifier,
            TokenKind::Colon,
            TokenKind::Identifier,
            TokenKind::Equal,
            TokenKind::Integer,
            TokenKind::Semicolon,
            TokenKind::Eof,
        ]
    );
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_type_as_a_keyword_not_an_identifier() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "type Output");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(kinds, vec![TokenKind::Type, TokenKind::Identifier, TokenKind::Eof]);
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_module_pub_and_as_as_keywords() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "module nn pub as");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(kinds, vec![TokenKind::Module, TokenKind::Identifier, TokenKind::Pub, TokenKind::As, TokenKind::Eof,]);
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_question_mark_as_its_own_token() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "x?");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(kinds, vec![TokenKind::Identifier, TokenKind::Question, TokenKind::Eof]);
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_dyn_as_a_keyword_not_an_identifier() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "dyn dynamic Dyn");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(kinds, vec![TokenKind::Dyn, TokenKind::Identifier, TokenKind::Identifier, TokenKind::Eof]);
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_extern_and_unsafe_as_keywords_not_identifiers() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "extern unsafe const externally unsafely constant");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(
        kinds,
        vec![
            TokenKind::Extern,
            TokenKind::Unsafe,
            TokenKind::Const,
            TokenKind::Identifier,
            TokenKind::Identifier,
            TokenKind::Identifier,
            TokenKind::Eof,
        ]
    );
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_reports_invalid_characters_without_aborting() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "fn main() { $ }");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(tokens.iter().any(|token| token.kind == TokenKind::Error));
    assert!(reporter.has_errors());
    assert!(reporter.emit_to_string(&sources).contains("PACO-E0100"));
}

#[test]
fn lexer_tokenizes_pattern_matching_tokens() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "match value { n @ 1..=9 => n, _ => 0 } for x in xs { x | 1..2 }");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert!(kinds.contains(&TokenKind::Match));
    assert!(kinds.contains(&TokenKind::At));
    assert!(kinds.contains(&TokenKind::DotDotEqual));
    assert!(kinds.contains(&TokenKind::FatArrow));
    assert!(kinds.contains(&TokenKind::Underscore));
    assert!(kinds.contains(&TokenKind::For));
    assert!(kinds.contains(&TokenKind::In));
    assert!(kinds.contains(&TokenKind::Pipe));
    assert!(kinds.contains(&TokenKind::DotDot));
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_reports_an_empty_char_literal_as_one_error() {
    assert_invalid_char_literal("''");
}

#[test]
fn lexer_reports_a_multi_character_literal_as_one_error() {
    assert_invalid_char_literal("'ab'");
}

fn assert_invalid_char_literal(literal: &str) {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", format!("{literal};"));
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).expect("registered test source"), file, &mut reporter);

    let [diagnostic] = reporter.diagnostics() else {
        panic!("expected one diagnostic for {literal}, got {reporter:?}");
    };
    let span = Span::new(file, 0, literal.len());
    assert_eq!(diagnostic.code(), "PACO-E0100");
    assert_eq!(diagnostic.primary().span, span);
    assert_eq!(diagnostic.notes(), &["a `char` holds one character. Use double quotes for a string."]);

    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();
    assert_eq!(kinds, [TokenKind::Error, TokenKind::Semicolon, TokenKind::Eof]);
    assert_eq!(tokens[0].lexeme, literal);
    assert_eq!(tokens[0].span, span);
}

#[test]
fn lexer_distinguishes_char_literals_from_lifetimes() {
    let mut sources = SourceMap::new();
    let file = sources.add_file(
        "main.paco",
        r"fn f<'a, 'b>(x: &'a string) { let c = 'a'; let n = '\n'; let q = '\''; let u = '\u{e9}'; }",
    );
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(!reporter.has_errors(), "{reporter:?}");
    let lifetimes: Vec<_> =
        tokens.iter().filter(|token| token.kind == TokenKind::Lifetime).map(|token| token.lexeme.as_str()).collect();
    assert_eq!(lifetimes, ["'a", "'b", "'a"]);
    let chars: Vec<_> =
        tokens.iter().filter(|token| token.kind == TokenKind::Char).map(|token| token.lexeme.as_str()).collect();
    assert_eq!(chars, ["'a'", r"'\n'", r"'\''", r"'\u{e9}'"]);
}

#[test]
fn lexer_tokenizes_a_derive_attribute() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "#[derive(Display)]");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert!(!reporter.has_errors(), "{reporter:?}");
    assert_eq!(
        kinds,
        vec![
            TokenKind::Hash,
            TokenKind::LeftBracket,
            TokenKind::Identifier,
            TokenKind::LeftParen,
            TokenKind::Identifier,
            TokenKind::RightParen,
            TokenKind::RightBracket,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn lexer_tokenizes_caret_and_tilde() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "a ^ ~b");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(
        kinds,
        vec![TokenKind::Identifier, TokenKind::Caret, TokenKind::Tilde, TokenKind::Identifier, TokenKind::Eof]
    );
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_tokenizes_hex_octal_and_binary_integer_literals() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "0xFF 0o17 0b1010 0X1a 0O7 0B0");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let lexemes: Vec<_> = tokens.iter().map(|token| token.lexeme.as_str()).collect();

    assert_eq!(lexemes, vec!["0xFF", "0o17", "0b1010", "0X1a", "0O7", "0B0", ""]);
    assert!(tokens[..6].iter().all(|token| token.kind == TokenKind::Integer));
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_accepts_underscore_separators_in_every_base() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "1_000_000 0xFF_FF 0b1010_0101 0o17_17");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(tokens[..4].iter().all(|token| token.kind == TokenKind::Integer));
    assert!(!reporter.has_errors());
}

#[test]
fn lexer_reports_a_digit_outside_the_literals_base() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "0b012");
    let mut reporter = Reporter::new();

    lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(reporter.has_errors());
    let rendered = reporter.emit_to_string(&sources);
    assert!(rendered.contains("PACO-E0103"), "{rendered}");
    assert!(rendered.contains('2'), "{rendered}");
}

#[test]
fn lexer_reports_an_empty_prefixed_literal() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "0x");
    let mut reporter = Reporter::new();

    lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(reporter.emit_to_string(&sources).contains("PACO-E0103"));
}

#[test]
fn lexer_rejects_a_separator_right_after_the_prefix() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "0x_FF");
    let mut reporter = Reporter::new();

    lex(sources.source(file).unwrap(), file, &mut reporter);

    assert!(reporter.emit_to_string(&sources).contains("PACO-E0104"));
}

#[test]
fn lexer_rejects_a_trailing_separator_in_any_base() {
    for source in ["0xFF_", "0o17_", "0b10_", "1000_"] {
        let mut sources = SourceMap::new();
        let file = sources.add_file("main.paco", source);
        let mut reporter = Reporter::new();

        lex(sources.source(file).unwrap(), file, &mut reporter);

        let rendered = reporter.emit_to_string(&sources);
        assert!(rendered.contains("PACO-E0104"), "{source}: {rendered}");
    }
}

#[test]
fn lexer_tokenizes_every_compound_assignment_as_one_token() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", "+= -= *= /= %= &= |= ^= <<= >>= << >>");
    let mut reporter = Reporter::new();

    let tokens = lex(sources.source(file).unwrap(), file, &mut reporter);
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();

    assert_eq!(
        kinds,
        vec![
            TokenKind::PlusEqual,
            TokenKind::MinusEqual,
            TokenKind::StarEqual,
            TokenKind::SlashEqual,
            TokenKind::PercentEqual,
            TokenKind::AmpersandEqual,
            TokenKind::PipeEqual,
            TokenKind::CaretEqual,
            TokenKind::LessLessEqual,
            TokenKind::GreaterGreaterEqual,
            TokenKind::Less,
            TokenKind::Less,
            TokenKind::Greater,
            TokenKind::Greater,
            TokenKind::Eof,
        ]
    );
    assert!(!reporter.has_errors());
}

/// Each error's text in `source` and its message.
fn escape_errors(source: &str) -> Vec<(String, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", source);
    let mut reporter = Reporter::new();
    lex(source, file, &mut reporter);
    reporter
        .diagnostics()
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.code(), "PACO-E0105", "{source}");
            let label = diagnostic.primary();
            (source[label.span.start()..label.span.end()].to_string(), label.message.clone())
        })
        .collect()
}

#[test]
fn lexer_accepts_every_known_escape() {
    assert_eq!(escape_errors(r#""\n\t\r\0\\\"\u{0}\u{e9}\u{1F980}\u{10ffff}""#), []);
    assert_eq!(escape_errors(r"'\n' '\t' '\r' '\0' '\\' '\'' '\u{e9}' '\u{10FFFF}'"), []);
}

#[test]
fn lexer_reports_each_unknown_escape_where_it_is() {
    let errors = escape_errors(r#""a\qb\n\é" '\"' "\'""#);

    let found: Vec<_> = errors.iter().map(|(text, message)| (text.as_str(), message.as_str())).collect();
    assert_eq!(
        found,
        [
            (r"\q", r"unknown escape `\q`"),
            (r"\é", r"unknown escape `\é`"),
            (r#"\""#, r#"unknown escape `\"`"#),
            (r"\'", r"unknown escape `\'`"),
        ]
    );
}

#[test]
fn lexer_reports_a_malformed_code_point() {
    for (escape, message) in [
        (r"\u", "in braces"),
        (r"\u{e9", "in braces"),
        (r"\u{}", "one to six"),
        (r"\u{1234567}", "one to six"),
        (r"\u{xy}", "one to six"),
        (r"\u{d800}", "`d800` is not a Unicode scalar value"),
        (r"\u{110000}", "`110000` is not a Unicode scalar value"),
    ] {
        for source in [format!("\"a{escape} b\""), format!("'{escape}'")] {
            let errors = escape_errors(&source);
            assert_eq!(errors.len(), 1, "{source}: {errors:?}");
            assert_eq!(errors[0].0, escape, "{source}");
            assert!(errors[0].1.contains(message), "{source}: {errors:?}");
        }
    }
}

#[test]
fn a_known_body_is_one_token() {
    let source = "fn a(x: i64) { { } }\nstruct S { n: i64 }\nfn b() { \"}\" }\nfn c() {}\n";
    let mut reporter = Reporter::new();
    let mut asked = Vec::new();
    let (tokens, _, starts) = lex_around(source, FileId::ROOT, &mut reporter, &mut |index, start| {
        asked.push((index, start));
        (index == 1).then(|| start + "{ \"}\" }".len())
    });
    let bodies: Vec<_> = tokens.iter().filter(|token| token.kind == TokenKind::Body).collect();
    let [body] = bodies.as_slice() else { panic!("one body is known: {tokens:?}") };
    assert_eq!(&source[body.span.start()..body.span.end()], "{ \"}\" }");
    assert_eq!(starts.iter().map(|start| &source[*start..][..3]).collect::<Vec<_>>(), ["{ {", "{ \"", "{}\n"]);
    assert_eq!(asked, starts.into_iter().enumerate().collect::<Vec<_>>());
    let module = paco_syntax::parse::parse_module(&tokens, &mut reporter).expect("a known body is a body");
    let unread = module.items.iter().filter_map(|item| match item {
        paco_syntax::ast::Item::Fn(function) => Some(function.is_unread),
        _ => None,
    });
    let unread: Vec<_> = unread.collect();
    assert_eq!(unread, [false, true, false]);
}
