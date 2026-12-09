//! AST-based code formatter for Paco.

use crate::ast::{
    AssocTypeDecl, BinaryOp, Block, ClosureParam, ConstDecl, EnumDecl, Expr, ExternBlock, FnDecl, GenericParam,
    GenericParamKind, Item, Literal, MatchArm, MethodsBlock, Module, Param, Pat, QuoteBody, SPLICED_LIST, SPLICED_NAME,
    SelectArm, Stmt, StructDecl, TraitDecl, Ty, UnaryOp, UseDecl, VariantFields,
};
use crate::lex::{Comment, Token, lex, lex_with_comments};
use crate::parse::{expr_span, is_block_like};
use paco_diag::Reporter;
use paco_span::Span;

pub fn format_module(module: &Module, source: Option<&str>) -> String {
    let mut formatter = Formatter::new(source);
    formatter.format_module(module);
    formatter.output
}

/// Formats `module` and puts every comment in `comments` back where it was.
/// If the formatted token stream cannot be aligned with the source's (the
/// formatter changed a token), the source is returned unchanged, so a
/// comment can never be dropped.
pub fn format_module_with_comments(module: &Module, source: &str, comments: &[Comment]) -> String {
    let formatted = format_module(module, Some(source));
    let first = inject_comments(source, &formatted, comments);

    // Rule 7: formatting its own output must change nothing. A construct the
    // printer cannot yet round-trip (today, a `select` arm's block) falls back
    // to the source rather than emitting text that would change on the next
    // run.
    let mut check = Reporter::new();
    let file_id = comments.first().map_or(paco_span::FileId::ROOT, |comment| comment.span.file_id());
    let (tokens, output_comments) = lex_with_comments(&first, file_id, &mut check);
    if !check.has_errors()
        && let Ok(parsed) = crate::parse::parse_module(&tokens, &mut check)
    {
        let second = inject_comments(&first, &format_module(&parsed, Some(&first)), &output_comments);
        if second != first {
            return source.to_string();
        }
    }
    first
}

fn inject_comments(source: &str, formatted: &str, comments: &[Comment]) -> String {
    let file_id = comments.first().map_or(paco_span::FileId::ROOT, |comment| comment.span.file_id());
    let mut ignored = Reporter::new();
    let source_tokens = lex(source, file_id, &mut ignored);
    if source_tokens.iter().any(|token| token.kind == crate::lex::TokenKind::For) {
        // The parser desugars `for` into generated cursor locals and `$iter`;
        // reprinting that is not valid source yet, so a file using `for` is
        // left exactly as written. Comments and idempotence are preserved.
        return source.to_string();
    }
    let (output_tokens, _) = lex_with_comments(formatted, file_id, &mut ignored);
    let mut parses = Reporter::new();
    if crate::parse::parse_module(&output_tokens, &mut parses).is_err() || parses.has_errors() {
        return source.to_string();
    }
    if comments.is_empty() {
        return formatted.to_string();
    }
    let source_tokens = alignment_tokens(&source_tokens);
    let output_tokens = alignment_tokens(&output_tokens);
    if source_tokens.len() != output_tokens.len()
        || source_tokens
            .iter()
            .zip(&output_tokens)
            .any(|(left, right)| left.kind != right.kind || left.lexeme != right.lexeme)
    {
        return source.to_string();
    }

    let source_lines = line_starts(source);

    // Each comment belongs to the gap before the first token that starts at
    // or after its end.
    let mut groups: Vec<(usize, Vec<&Comment>)> = Vec::new();
    for comment in comments {
        let next = source_tokens
            .iter()
            .position(|token| token.span.start() >= comment.span.end())
            .unwrap_or(source_tokens.len() - 1);
        match groups.last_mut() {
            Some((existing, group)) if *existing == next => group.push(comment),
            _ => groups.push((next, vec![comment])),
        }
    }

    let mut result = String::new();
    let mut cursor = 0;
    for (next, group) in groups {
        let prev = next.checked_sub(1);
        let out_start = prev.map_or(0, |index| output_tokens[index].span.end());
        let out_end = output_tokens[next].span.start();
        if out_start < cursor || out_end < out_start {
            return source.to_string();
        }
        result.push_str(&formatted[cursor..out_start]);
        result.push_str(&gap_with_comments(
            &group,
            prev,
            next,
            &source_tokens,
            &output_tokens,
            &source_lines,
            source,
            formatted,
        ));
        cursor = out_end;
    }
    result.push_str(&formatted[cursor..]);
    result
}

fn alignment_tokens(tokens: &[Token]) -> Vec<&Token> {
    let mut aligned = Vec::with_capacity(tokens.len());
    for (index, token) in tokens.iter().enumerate() {
        // The parser discards a list's optional trailing comma, so the
        // formatter prints the closer without it; align the streams without
        // that comma rather than falling back for every such file.
        let trailing_comma = token.kind == crate::lex::TokenKind::Comma
            && tokens.get(index + 1).is_some_and(|next| {
                matches!(
                    next.kind,
                    crate::lex::TokenKind::RightParen
                        | crate::lex::TokenKind::RightBracket
                        | crate::lex::TokenKind::RightBrace
                )
            });
        if !trailing_comma {
            aligned.push(token);
        }
    }
    aligned
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.char_indices().filter_map(|(index, ch)| (ch == '\n').then_some(index + 1)));
    starts
}

fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.binary_search(&offset).unwrap_or_else(|index| index.saturating_sub(1))
}

fn indent_at(text: &str, offset: usize) -> &str {
    let start = text[..offset].rfind('\n').map_or(0, |index| index + 1);
    let line = &text[start..];
    let trimmed = line.trim_start_matches(' ');
    &line[..line.len() - trimmed.len()]
}

#[allow(clippy::too_many_arguments)]
fn gap_with_comments(
    comments: &[&Comment],
    prev: Option<usize>,
    next: usize,
    source_tokens: &[&Token],
    output_tokens: &[&Token],
    source_lines: &[usize],
    source: &str,
    formatted: &str,
) -> String {
    let next_indent = if output_tokens[next].kind == crate::lex::TokenKind::Eof {
        String::new()
    } else {
        let output_indent = indent_at(formatted, output_tokens[next].span.start());
        let source_indent = indent_at(source, source_tokens[next].span.start());
        let deeper = if source_indent.len() >= output_indent.len() { source_indent } else { output_indent };
        deeper.to_string()
    };
    // A comment before `}` is the last thing in the block, one level deeper
    // than the brace itself.
    let comment_indent = if output_tokens[next].kind == crate::lex::TokenKind::RightBrace {
        format!("{next_indent}    ")
    } else {
        next_indent.clone()
    };
    let prev_end = prev.map_or(0, |index| source_tokens[index].span.end());
    let first = comments[0];
    let trailing = prev.is_some()
        && line_of(source_lines, prev_end.saturating_sub(1)) == line_of(source_lines, first.span.start());

    let mut gap = String::new();
    if trailing {
        gap.push(' ');
        gap.push_str(&first.text);
    } else {
        if prev.is_some() {
            if line_of(source_lines, first.span.start()) > line_of(source_lines, prev_end.saturating_sub(1)) + 1 {
                gap.push_str("\n\n");
            } else {
                gap.push('\n');
            }
        }
        gap.push_str(&comment_indent);
        gap.push_str(&first.text);
    }

    for pair in comments.windows(2) {
        let previous = pair[0];
        let comment = pair[1];
        let same_line = line_of(source_lines, previous.span.end()) == line_of(source_lines, comment.span.start());
        if same_line {
            gap.push(' ');
        } else if line_of(source_lines, comment.span.start()) > line_of(source_lines, previous.span.end()) + 1 {
            gap.push_str("\n\n");
            gap.push_str(&comment_indent);
        } else {
            gap.push('\n');
            gap.push_str(&comment_indent);
        }
        gap.push_str(&comment.text);
    }

    let last = comments[comments.len() - 1];
    if output_tokens[next].kind != crate::lex::TokenKind::Eof {
        let next_line = line_of(source_lines, source_tokens[next].span.start());
        if next_line > line_of(source_lines, last.span.end()) {
            if next_line > line_of(source_lines, last.span.end()) + 1 {
                gap.push_str("\n\n");
            } else {
                gap.push('\n');
            }
            gap.push_str(&next_indent);
        } else {
            gap.push(' ');
        }
    } else {
        gap.push('\n');
    }
    gap
}

/// Renders one standalone `Item` (no `source`-based comment/whitespace
/// preservation) — used to pretty-print a `phase-9-comptime` `Code` value's
/// spliced content, e.g. for tests and future diagnostics referencing
/// generated code.
pub fn format_item(item: &Item) -> String {
    let mut formatter = Formatter::new(None);
    formatter.format_item(item);
    formatter.output
}

/// Renders one standalone `Expr`, for the same `Code`-value use case as
/// [`format_item`].
pub fn format_expr(expr: &Expr) -> String {
    let mut formatter = Formatter::new(None);
    formatter.format_expr(expr);
    formatter.output
}

/// Renders a `Code` value's content: an item, an expression, a match arm
/// or a struct-literal field.
pub fn format_quote_body(body: &QuoteBody) -> String {
    let mut formatter = Formatter::new(None);
    formatter.format_quote_body(body);
    formatter.output
}

struct Formatter<'a> {
    output: String,
    indent_level: usize,
    source: Option<&'a str>,
}

impl<'a> Formatter<'a> {
    fn new(source: Option<&'a str>) -> Self {
        Self { output: String::new(), indent_level: 0, source }
    }

    fn write(&mut self, s: &str) {
        self.output.push_str(s);
    }

    /// A parser-generated `for` cursor's `$paco_for_...` name is not valid
    /// source. The formatter prints it with a valid, still-unlikely prefix so
    /// `paco fmt` output parses again and formatting is idempotent.
    fn write_name(&mut self, name: &str) {
        if let Some(rest) = name.strip_prefix("$paco_for_") {
            self.output.push_str("__paco_for_");
            self.output.push_str(rest);
        } else {
            self.output.push_str(name);
        }
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent_level {
            self.output.push_str("    ");
        }
    }

    fn newline(&mut self) {
        self.output.push('\n');
    }

    fn indent(&mut self) {
        self.indent_level += 1;
    }

    fn dedent(&mut self) {
        if self.indent_level > 0 {
            self.indent_level -= 1;
        }
    }

    fn format_module(&mut self, module: &Module) {
        if let Some(decl) = &module.name {
            self.write("module ");
            self.write(&decl.name);
            self.write(";");
            if !module.items.is_empty() {
                self.newline();
                self.newline();
            }
        }
        for (i, item) in module.items.iter().enumerate() {
            if i > 0 {
                self.newline();
                self.newline();
            }
            self.format_item(item);
        }
        if !self.output.is_empty() && !self.output.ends_with('\n') {
            self.newline();
        }
    }

    fn format_item(&mut self, item: &Item) {
        match item {
            Item::Fn(fn_decl) => self.format_fn_decl(fn_decl),
            Item::Struct(struct_decl) => self.format_struct_decl(struct_decl),
            Item::Enum(enum_decl) => self.format_enum_decl(enum_decl),
            Item::Trait(trait_decl) => self.format_trait_decl(trait_decl),
            Item::Methods(methods_block) => self.format_methods_block(methods_block),
            Item::Use(use_decl) => self.format_use_decl(use_decl),
            Item::Const(const_decl) => self.format_const_decl(const_decl),
            Item::Extern(extern_block) => self.format_extern_block(extern_block),
        }
    }

    fn format_extern_block(&mut self, extern_block: &ExternBlock) {
        self.write_indent();
        self.write("extern \"");
        self.write(&extern_block.abi);
        self.write("\" {");
        self.newline();
        self.indent();

        for signature in &extern_block.functions {
            self.write_indent();
            self.write("fn ");
            self.write(&signature.name);
            self.write("(");
            for (i, param) in signature.params.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.format_param(param);
            }
            self.write(")");
            if let Some(ref ret_ty) = signature.return_ty {
                self.write(" -> ");
                self.format_ty(ret_ty);
            }
            self.write(";");
            self.newline();
        }

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_const_decl(&mut self, const_decl: &ConstDecl) {
        self.write_indent();
        self.write("const ");
        self.write(&const_decl.name);
        self.write(": ");
        self.format_ty(&const_decl.ty);
        self.write(" = ");
        self.format_expr(&const_decl.value);
        self.write(";");
    }

    fn format_use_decl(&mut self, use_decl: &UseDecl) {
        self.write_indent();
        self.write("use ");
        self.write(&use_decl.path.join("::"));
        if let Some(alias) = &use_decl.alias {
            self.write(" as ");
            self.write(alias);
        }
        self.write(";");
    }

    fn format_generics(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.write("<");
        for (i, param) in generics.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            match &param.kind {
                GenericParamKind::Type => {
                    self.write(&param.name);
                    for (index, bound) in param.bounds.iter().enumerate() {
                        self.write(if index == 0 { ": " } else { " + " });
                        self.format_ty(bound);
                    }
                }
                GenericParamKind::Lifetime => {
                    self.write("'");
                    self.write(&param.name);
                }
                GenericParamKind::Dim => {
                    self.write("dim ");
                    self.write(&param.name);
                }
                GenericParamKind::Const(ty) | GenericParamKind::ConstPack(ty) => {
                    self.write("const ");
                    self.write(&param.name);
                    self.write(": ");
                    self.format_ty(ty);
                    if param.is_pack() {
                        self.write("...");
                    }
                }
            }
        }
        self.write(">");
    }

    fn format_fn_decl(&mut self, fn_decl: &FnDecl) {
        self.write_indent();
        if fn_decl.is_unsafe {
            self.write("unsafe ");
        }
        if fn_decl.is_iter {
            self.write("iter ");
        }
        if let Some(abi) = &fn_decl.extern_abi {
            self.write("extern \"");
            self.write(abi);
            self.write("\" ");
        }
        self.write("fn ");
        match &fn_decl.name_splice {
            Some(splice) => {
                self.write("#(");
                self.format_expr(splice);
                self.write(")");
            }
            None => self.write(&fn_decl.name),
        }
        self.format_generics(&fn_decl.generics);
        self.write("(");
        for (i, param) in fn_decl.params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.format_param(param);
        }
        self.write(")");
        if let Some(ref ret_ty) = fn_decl.return_ty {
            self.write(" -> ");
            self.format_ty(ret_ty);
        }
        self.write(" ");
        self.format_block(&fn_decl.body);
    }

    #[allow(clippy::collapsible_if, clippy::collapsible_match)]
    fn format_param(&mut self, param: &Param) {
        if let Pat::Ident(ref name, _) = param.pattern {
            if name == "self" {
                match &param.ty {
                    Ty::Borrow { mutable, ty, .. } => {
                        if let Ty::Path(path, _) = &**ty {
                            if path.as_slice() == ["Self"] {
                                self.write("&");
                                if *mutable {
                                    self.write("mut ");
                                }
                                self.write("self");
                                return;
                            }
                        }
                    }
                    Ty::Path(path, _) => {
                        if path.as_slice() == ["Self"] {
                            self.write("self");
                            return;
                        }
                    }
                    _ => {}
                }
            }
        }
        self.format_pat(&param.pattern);
        self.write(": ");
        self.format_ty(&param.ty);
    }

    fn format_struct_decl(&mut self, struct_decl: &StructDecl) {
        self.write_indent();
        self.write("struct ");
        self.write(&struct_decl.name);
        self.format_generics(&struct_decl.generics);
        self.write(" {");
        self.newline();
        self.indent();

        for field in &struct_decl.fields {
            self.write_indent();
            self.write(&field.name);
            self.write(": ");
            self.format_ty(&field.ty);
            self.write(",");
            self.newline();
        }

        if !struct_decl.methods.is_empty() {
            if !struct_decl.fields.is_empty() {
                self.newline();
            }
            for (i, method) in struct_decl.methods.iter().enumerate() {
                if i > 0 {
                    self.newline();
                }
                self.format_fn_decl(method);
                self.newline();
            }
        }
        for constant in &struct_decl.consts {
            self.format_const_decl(constant);
            self.newline();
        }
        self.format_assoc_types(&struct_decl.assoc_types);

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_assoc_types(&mut self, assoc_types: &[AssocTypeDecl]) {
        for assoc_type in assoc_types {
            self.write_indent();
            self.write("type ");
            self.write(&assoc_type.name);
            if let Some(default) = &assoc_type.default {
                self.write(" = ");
                self.format_ty(default);
            }
            self.write(";");
            self.newline();
        }
    }

    fn format_enum_decl(&mut self, enum_decl: &EnumDecl) {
        self.write_indent();
        self.write("enum ");
        self.write(&enum_decl.name);
        self.format_generics(&enum_decl.generics);
        self.write(" {");
        self.newline();
        self.indent();

        for variant in &enum_decl.variants {
            self.write_indent();
            self.write(&variant.name);
            match &variant.fields {
                VariantFields::Unit => {}
                VariantFields::Tuple(tys) => {
                    self.write("(");
                    for (j, ty) in tys.iter().enumerate() {
                        if j > 0 {
                            self.write(", ");
                        }
                        self.format_ty(ty);
                    }
                    self.write(")");
                }
                VariantFields::Struct(fields) => {
                    self.write(" {");
                    self.newline();
                    self.indent();
                    for (j, field) in fields.iter().enumerate() {
                        self.write_indent();
                        self.write(&field.name);
                        self.write(": ");
                        self.format_ty(&field.ty);
                        if j < fields.len() - 1 {
                            self.write(",");
                        }
                        self.newline();
                    }
                    self.dedent();
                    self.write_indent();
                    self.write("}");
                }
            }
            self.write(",");
            self.newline();
        }

        if !enum_decl.methods.is_empty() {
            if !enum_decl.variants.is_empty() {
                self.newline();
            }
            for (i, method) in enum_decl.methods.iter().enumerate() {
                if i > 0 {
                    self.newline();
                }
                self.format_fn_decl(method);
                self.newline();
            }
        }
        for constant in &enum_decl.consts {
            self.format_const_decl(constant);
            self.newline();
        }

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_trait_decl(&mut self, trait_decl: &TraitDecl) {
        self.write_indent();
        self.write("trait ");
        self.write(&trait_decl.name);
        self.format_generics(&trait_decl.generics);
        self.write(" {");
        self.newline();
        self.indent();

        for (i, method) in trait_decl.methods.iter().enumerate() {
            if i > 0 {
                self.newline();
            }
            self.write_indent();
            self.write("fn ");
            self.write(&method.name);
            self.format_generics(&method.generics);
            self.write("(");
            for (j, param) in method.params.iter().enumerate() {
                if j > 0 {
                    self.write(", ");
                }
                self.format_param(param);
            }
            self.write(")");
            if let Some(ref ret_ty) = method.return_ty {
                self.write(" -> ");
                self.format_ty(ret_ty);
            }
            match &method.body {
                Some(body) => {
                    self.write(" ");
                    self.format_block(body);
                }
                None => self.write(";"),
            }
            self.newline();
        }
        for constant in &trait_decl.consts {
            self.format_const_decl(constant);
            self.newline();
        }
        self.format_assoc_types(&trait_decl.assoc_types);

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_methods_block(&mut self, methods_block: &MethodsBlock) {
        self.write_indent();
        self.write("methods ");
        self.format_generics(&methods_block.generics);
        if !methods_block.generics.is_empty() {
            self.write(" ");
        }
        self.format_ty(&methods_block.target);
        self.write(" {");
        self.newline();
        self.indent();

        for (i, method) in methods_block.methods.iter().enumerate() {
            if i > 0 {
                self.newline();
            }
            self.format_fn_decl(method);
            self.newline();
        }
        for constant in &methods_block.consts {
            self.format_const_decl(constant);
            self.newline();
        }

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_block(&mut self, block: &Block) {
        self.write("{");
        if block.stmts.is_empty() && block.tail.is_none() {
            self.write("}");
            return;
        }
        self.newline();
        self.indent();

        for (i, stmt) in block.stmts.iter().enumerate() {
            let is_last = i + 1 == block.stmts.len() && block.tail.is_none();
            self.format_stmt(stmt, is_last);
        }
        if let Some(ref tail) = block.tail {
            self.write_indent();
            self.format_expr(tail);
            self.newline();
        }

        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_stmt(&mut self, stmt: &Stmt, is_last: bool) {
        match stmt {
            Stmt::Let(let_stmt) => {
                self.write_indent();
                self.write("let ");
                if let_stmt.mutable {
                    self.write("mut ");
                }
                self.format_pat(&let_stmt.pattern);
                if let Some(ref ty) = let_stmt.ty {
                    self.write(": ");
                    self.format_ty(ty);
                }
                if let Some(ref value) = let_stmt.value {
                    self.write(" = ");
                    self.format_expr(value);
                }
                self.write(";");
                self.newline();
            }
            Stmt::Expr(expr) => {
                self.write_indent();
                self.format_expr(expr);
                if is_last || !is_block_like(expr) {
                    self.write(";");
                }
                self.newline();
            }
            Stmt::Item(item) => {
                self.format_item(item);
                self.newline();
            }
        }
    }

    fn format_literal(&mut self, lit: &Literal, span: Span) {
        match lit {
            Literal::Int(n) => {
                let text = self.int_literal_source(*n, span);
                self.write(&text);
            }
            Literal::Float(f) => {
                let s = f.to_string();
                if s.contains('.') || s.contains('e') || s.contains('E') {
                    self.write(&s);
                } else {
                    self.write(&format!("{}.0", s));
                }
            }
            Literal::Bool(b) => self.write(if *b { "true" } else { "false" }),
            Literal::String(s) => {
                self.write("\"");
                for c in s.chars() {
                    match c {
                        '\n' => self.write("\\n"),
                        '\r' => self.write("\\r"),
                        '\t' => self.write("\\t"),
                        '\\' => self.write("\\\\"),
                        '"' => self.write("\\\""),
                        _ => self.output.push(c),
                    }
                }
                self.write("\"");
            }
            Literal::Char(c) => {
                self.write("'");
                match c {
                    '\n' => self.write("\\n"),
                    '\r' => self.write("\\r"),
                    '\t' => self.write("\\t"),
                    '\\' => self.write("\\\\"),
                    '\'' => self.write("\\'"),
                    _ => self.output.push(*c),
                }
                self.write("'");
            }
        }
    }

    /// An integer literal's own source text (`0xFF`, `1_000_000`), so its
    /// base and separators survive formatting instead of being replaced by
    /// `n`'s plain decimal digits. Falls back to the decimal form when no
    /// original source is available, or when the span's text doesn't
    /// re-parse to `n` (a mismatch that should never happen, but a
    /// formatter must never silently emit a different value than the one
    /// it read).
    fn int_literal_source(&self, n: i64, span: Span) -> String {
        if let Some(src) = self.source
            && span.end() <= src.len()
            && let Some(text) = src.get(span.start()..span.end())
            && crate::parse::parse_int_literal(text) == n
        {
            return text.to_string();
        }
        n.to_string()
    }

    fn format_pat(&mut self, pat: &Pat) {
        match pat {
            Pat::Ident(name, _) => self.write_name(name),
            Pat::Wildcard(_) => self.write("_"),
            Pat::Literal(lit, span) => self.format_literal(lit, *span),
            Pat::Tuple(pats, _) => {
                self.write("(");
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_pat(p);
                }
                self.write(")");
            }
            Pat::Struct { path, fields, rest, .. } => {
                self.write(&path.join("::"));
                self.write(" { ");
                for (i, (name, p)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(name);
                    self.write(": ");
                    self.format_pat(p);
                }
                if *rest {
                    self.write(if fields.is_empty() { ".." } else { ", .." });
                }
                self.write(" }");
            }
            Pat::Enum { path, fields, .. } => {
                self.write(&path.join("::"));
                if !fields.is_empty() {
                    self.write("(");
                    for (i, p) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.format_pat(p);
                    }
                    self.write(")");
                }
            }
            Pat::Range { start, end, inclusive, .. } => {
                self.format_pat(start);
                if *inclusive {
                    self.write("..=");
                } else {
                    self.write("..");
                }
                self.format_pat(end);
            }
            Pat::Or(pats, _) => {
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(" | ");
                    }
                    self.format_pat(p);
                }
            }
            Pat::Binding { name, pattern, .. } => {
                self.write(name);
                self.write("@");
                self.format_pat(pattern);
            }
            Pat::Reference { mutable, pattern, .. } => {
                self.write(if *mutable { "&mut " } else { "&" });
                self.format_pat(pattern);
            }
            Pat::Splice(splice, _) => self.format_expr(splice),
        }
    }

    fn format_ty(&mut self, ty: &Ty) {
        match ty {
            Ty::Path(path, _) => self.write(&path.join("::")),
            Ty::Generic { path, args, .. } => {
                self.write(&path.join("::"));
                self.write("<");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_ty(arg);
                }
                self.write(">");
            }
            Ty::Tuple(tys, _) => {
                self.write("(");
                for (i, t) in tys.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_ty(t);
                }
                self.write(")");
            }
            Ty::Slice(inner, _) => {
                self.write("[]");
                self.format_ty(inner);
            }
            Ty::Borrow { mutable, lifetime, ty: inner, .. } => {
                self.write("&");
                if let Some(lt) = lifetime {
                    self.write("'");
                    self.write(lt);
                    self.write(" ");
                }
                if *mutable {
                    self.write("mut ");
                }
                self.format_ty(inner);
            }
            Ty::RawPointer { mutable, ty: inner, .. } => {
                self.write(if *mutable { "*mut " } else { "*const " });
                self.format_ty(inner);
            }
            Ty::Dyn { trait_path, .. } => {
                self.write("dyn ");
                self.write(&trait_path.join("::"));
            }
            Ty::Fn { params, return_ty, extern_abi, is_unsafe, .. } => {
                if *is_unsafe {
                    self.write("unsafe ");
                }
                if let Some(abi) = extern_abi {
                    self.write("extern \"");
                    self.write(abi);
                    self.write("\" ");
                }
                self.write("fn(");
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_ty(param);
                }
                self.write(")");
                if let Some(ret) = return_ty {
                    self.write(" -> ");
                    self.format_ty(ret);
                }
            }
            Ty::Infer(_) => self.write("_"),
            Ty::Never(_) => self.write("!"),
            Ty::Const(expr, _) => self.format_expr(expr),
            Ty::DynDim(_) => self.write("Dyn"),
            Ty::Existential(name, _) => {
                self.write("?");
                self.write(name);
            }
            Ty::Expand(name, _) => {
                self.write(name);
                self.write("...");
            }
            Ty::Splice(expr, _) => {
                self.write("#(");
                self.format_expr(expr);
                self.write(")");
            }
        }
    }

    fn format_expr_with_precedence(&mut self, expr: &Expr, parent_prec: u8) {
        let prec = expr_precedence(expr);
        if prec < parent_prec {
            self.write("(");
            self.format_expr(expr);
            self.write(")");
        } else {
            self.format_expr(expr);
        }
    }

    fn format_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Literal(lit, span) => self.format_literal(lit, *span),
            Expr::Ident(name, _) => self.write_name(name),
            Expr::Block(block) => self.format_block(block),
            Expr::Unsafe(block, _) => {
                self.write("unsafe ");
                self.format_block(block);
            }
            Expr::If { condition, then_branch, else_branch, .. } => {
                self.format_if(condition, then_branch, else_branch.as_deref())
            }
            Expr::Loop { body, .. } => {
                self.write("loop ");
                self.format_block(body);
            }
            Expr::While { condition, body, .. } => {
                self.write("while ");
                self.format_expr(condition);
                self.write(" ");
                self.format_block(body);
            }
            Expr::Match { scrutinee, arms, .. } => self.format_match(scrutinee, arms),
            Expr::Tuple(items, _) => self.format_tuple(items),
            Expr::Call { callee, args, .. } => self.format_call(callee, args),
            Expr::MethodCall { receiver, method, args, .. } => self.format_method_call(receiver, method, args),
            Expr::AssociatedCall { ty, function, args, span } => self.format_associated_call(ty, function, args, *span),
            Expr::Binary { op, left, right, .. } => self.format_binary(op, left, right),
            Expr::Unary { op, expr, .. } => {
                self.write(unary_op_str(op));
                self.format_expr_with_precedence(expr, 11);
            }
            Expr::Assign { target, value, op, .. } => {
                let prec = 1;
                self.format_expr_with_precedence(target, prec + 1);
                // A compound assignment's value is `target op rhs`; print the `rhs`.
                let value = match (op, value.as_ref()) {
                    (Some(op), Expr::Binary { right, .. }) => {
                        self.write(&format!(" {}= ", bin_op_str(op)));
                        right
                    }
                    _ => {
                        self.write(" = ");
                        value
                    }
                };
                self.format_expr_with_precedence(value, prec);
            }
            Expr::Field { base, field, .. } => {
                self.format_expr_with_precedence(base, 12);
                self.write(".");
                self.write(field);
            }
            Expr::Index { base, index, .. } => self.format_index(base, index),
            Expr::Try { expr, .. } => {
                self.format_expr_with_precedence(expr, 12);
                self.write("?");
            }
            Expr::Cast { expr, ty, .. } => {
                self.format_expr_with_precedence(expr, 11);
                self.write(" as ");
                self.format_ty(ty);
            }
            Expr::Return(val, _) => self.format_return(val.as_deref()),
            Expr::Break(val, _) => self.format_break(val.as_deref()),
            Expr::Continue(_) => {
                self.write("continue");
            }
            Expr::Spawn { expr, .. } => {
                self.write("spawn ");
                self.format_expr(expr);
            }
            Expr::Closure { params, body, .. } => self.format_closure(params, body),
            Expr::Select { arms, default, .. } => self.format_select(arms, default.as_ref()),
            Expr::Comptime { expr, .. } => {
                self.write("comptime ");
                self.format_expr(expr);
            }
            Expr::Quote(body, _) => self.format_quote(body),
            Expr::Splice(expr, _) => {
                self.write("#(");
                self.format_expr(expr);
                self.write(")");
            }
            Expr::Yield(expr, _) => {
                self.write("yield ");
                self.format_expr(expr);
            }
            Expr::StructLiteral { ty, fields, .. } => self.format_struct_literal(ty, fields),
            Expr::Borrow { mutable, expr, .. } => self.format_borrow(*mutable, expr),
        }
    }

    fn format_if(&mut self, condition: &Expr, then_branch: &Block, else_branch: Option<&Expr>) {
        self.write("if ");
        self.format_expr(condition);
        self.write(" ");
        self.format_block(then_branch);
        if let Some(else_br) = else_branch {
            self.write(" else ");
            self.format_expr(else_br);
        }
    }

    fn format_match(&mut self, scrutinee: &Expr, arms: &[MatchArm]) {
        self.write("match ");
        self.format_expr(scrutinee);
        self.write(" {");
        self.newline();
        self.indent();
        for arm in arms {
            self.write_indent();
            self.format_arm(arm);
            if !matches!(arm.body, Expr::Block(_)) {
                self.write(",");
            }
            self.newline();
        }
        self.dedent();
        self.write_indent();
        self.write("}");
    }

    /// One arm without its separator; a spliced list of arms is its `#(..)`.
    fn format_arm(&mut self, arm: &MatchArm) {
        self.format_pat(&arm.pattern);
        if matches!(&arm.body, Expr::Ident(name, _) if name == SPLICED_LIST) {
            return;
        }
        if let Some(guard) = &arm.guard {
            self.write(" if ");
            self.format_expr(guard);
        }
        self.write(" => ");
        self.format_expr(&arm.body);
    }

    fn format_tuple(&mut self, items: &[Expr]) {
        self.write("(");
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.format_expr(item);
        }
        self.write(")");
    }

    fn format_call(&mut self, callee: &Expr, args: &[Expr]) {
        self.format_expr_with_precedence(callee, 12);
        self.write("(");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.format_expr(arg);
        }
        self.write(")");
    }

    fn format_method_call(&mut self, receiver: &Expr, method: &str, args: &[Expr]) {
        self.format_expr_with_precedence(receiver, 12);
        self.write(".");
        self.write(method);
        self.write("(");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.format_expr(arg);
        }
        self.write(")");
    }

    fn format_associated_call(&mut self, ty: &Ty, function: &str, args: &[Expr], span: Span) {
        self.format_ty(ty);
        self.write("::");
        if function == SPLICED_NAME
            && let [name, rest @ ..] = args
        {
            // `T::#(name)` and `T::#(name)()` differ only in whether the call's span outruns the splice.
            self.format_expr(name);
            if !rest.is_empty() || span.end() > expr_span(name).end() {
                self.write("(");
                for (i, arg) in rest.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_expr(arg);
                }
                self.write(")");
            }
            return;
        }
        self.write(function);
        if !args.is_empty() {
            self.write("(");
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.format_expr(arg);
            }
            self.write(")");
        } else {
            let has_parens = if let Some(src) = self.source {
                let end = span.end();
                if end > 0 && end <= src.len() { src[..end].trim_end().ends_with(')') } else { false }
            } else {
                function.chars().next().is_some_and(|c| c.is_lowercase())
            };

            if has_parens {
                self.write("()");
            }
        }
    }

    fn format_binary(&mut self, op: &BinaryOp, left: &Expr, right: &Expr) {
        let dummy_expr = Expr::Binary {
            op: *op,
            left: Box::new(left.clone()),
            right: Box::new(right.clone()),
            span: paco_span::Span::new(paco_span::FileId::new(0), 0, 0),
        };
        let prec = expr_precedence(&dummy_expr);
        self.format_expr_with_precedence(left, prec);
        self.write(" ");
        self.write(bin_op_str(op));
        self.write(" ");
        self.format_expr_with_precedence(right, prec + 1);
    }

    fn format_index(&mut self, base: &Expr, index: &[Expr]) {
        self.format_expr_with_precedence(base, 12);
        self.write("[");
        for (i, index_expr) in index.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.format_expr(index_expr);
        }
        self.write("]");
    }

    fn format_return(&mut self, val: Option<&Expr>) {
        self.write("return");
        if let Some(v) = val {
            self.write(" ");
            self.format_expr(v);
        }
    }

    fn format_break(&mut self, val: Option<&Expr>) {
        self.write("break");
        if let Some(v) = val {
            self.write(" ");
            self.format_expr(v);
        }
    }

    fn format_closure(&mut self, params: &[ClosureParam], body: &Expr) {
        self.write("|");
        for (index, param) in params.iter().enumerate() {
            if index > 0 {
                self.write(", ");
            }
            self.format_pat(&param.pattern);
            if let Some(ty) = &param.ty {
                self.write(": ");
                self.format_ty(ty);
            }
        }
        self.write("| ");
        self.format_expr(body);
    }

    fn format_select(&mut self, arms: &[SelectArm], default: Option<&Block>) {
        self.write("select {");
        self.newline();
        self.indent();
        for arm in arms {
            self.write_indent();
            self.format_expr(&arm.operation);
            self.write(" => ");
            self.format_block(&arm.body);
            self.newline();
        }
        if let Some(def) = default {
            self.write_indent();
            self.write("default => ");
            self.format_block(def);
            self.newline();
        }
        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_quote(&mut self, body: &QuoteBody) {
        self.write("quote {");
        self.format_quote_body(body);
        self.write("}");
    }

    fn format_quote_body(&mut self, body: &QuoteBody) {
        match body {
            QuoteBody::Item(item) => self.format_item(item),
            QuoteBody::Expr(expr) => self.format_expr(expr),
            QuoteBody::Arm(arm) => self.format_arm(arm),
            QuoteBody::Field(name, value) => self.format_field(name, value),
        }
    }

    fn format_struct_literal(&mut self, ty: &Ty, fields: &[(String, Expr)]) {
        self.format_ty(ty);
        self.write(" {");
        if fields.is_empty() {
            self.write("}");
        } else {
            self.write(" ");
            for (i, (name, val)) in fields.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.format_field(name, val);
            }
            self.write(" }");
        }
    }

    /// `name: value`, or a quote template's `#(name): value` or `#(fields)`.
    fn format_field(&mut self, name: &str, value: &Expr) {
        match (name, value) {
            (SPLICED_LIST, splice) => self.format_expr(splice),
            (SPLICED_NAME, Expr::Tuple(parts, _)) if parts.len() == 2 => {
                self.format_expr(&parts[0]);
                self.write(": ");
                self.format_expr(&parts[1]);
            }
            _ => {
                self.write(name);
                self.write(": ");
                self.format_expr(value);
            }
        }
    }

    fn format_borrow(&mut self, mutable: bool, expr: &Expr) {
        self.write("&");
        if mutable {
            self.write("mut ");
        }
        self.format_expr_with_precedence(expr, 11);
    }
}

fn expr_precedence(expr: &Expr) -> u8 {
    match expr {
        Expr::Assign { .. } => 1,
        Expr::Binary { op, .. } => match op {
            BinaryOp::Or => 2,
            BinaryOp::And => 3,
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => 4,
            BinaryOp::BitOr => 5,
            BinaryOp::BitXor => 6,
            BinaryOp::BitAnd => 7,
            BinaryOp::Shl | BinaryOp::Shr => 8,
            BinaryOp::Add | BinaryOp::Sub => 9,
            BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 10,
        },
        Expr::Unary { .. } | Expr::Borrow { .. } => 11,
        Expr::Cast { .. } => 10,
        _ => 12,
    }
}

fn bin_op_str(op: &BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
    }
}

fn unary_op_str(op: &UnaryOp) -> &'static str {
    match op {
        UnaryOp::Not => "!",
        UnaryOp::Neg => "-",
        UnaryOp::Deref => "*",
        UnaryOp::BitNot => "~",
    }
}
