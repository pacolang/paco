//! Recursive-descent parser for the initial executable Paco subset.

use std::num::{IntErrorKind, ParseIntError};

use paco_diag::{Applicability, Diagnostic, Edit, Reporter};
use paco_span::{SourceMap, Span};

use crate::{
    ast::{
        ArgName, AssocTypeDecl, Attribute, AttributeArg, BinaryOp, Block, ClosureParam, ConstDecl, EnumDecl,
        EnumVariant, Expr, ExternBlock, FOR_CURSOR_PREFIX, FOR_ITER_METHOD, FieldDecl, FnDecl, FnSignature,
        GenericParam, GenericParamKind, Item, LetStmt, Literal, MatchArm, MethodsBlock, Module, OFFSET_OF, Param, Pat,
        QuoteBody, RANGE_INCLUSIVE_TYPE, RANGE_TYPE, SPLICED_LIST, SPLICED_NAME, SPLICED_VARIANT, SelectArm, Stmt,
        StructDecl, TraitDecl, Ty, UnaryOp, UseDecl, UsePathKind, VariantFields,
    },
    escape::literal_chars,
    lex::{Token, TokenKind},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseError;

pub type ParseResult<T> = Result<T, ParseError>;

/// How many brackets, prefix operators, types and patterns can be open inside
/// one another. Every pass recurses over the tree, so its depth has a bound.
pub const MAX_NESTING: usize = 256;

/// How tall an expression's tree can be. A chain, `a + b + c` or `x.f().g()`,
/// nests nothing in the source but adds a level to the tree for each link.
pub const MAX_CHAIN: usize = 1024;

/// A file's module, its nodes numbered and its positions counted from their
/// definitions. Printing one of those takes a map from [`parse_into`].
pub fn parse_module(tokens: &[Token], reporter: &mut Reporter) -> ParseResult<Module> {
    let mut module = parse_unplaced(tokens, reporter)?;
    crate::place::place_module(&mut module);
    Ok(module)
}

/// `parse_module` that also tells `sources` where each definition starts.
pub fn parse_into(sources: &mut SourceMap, tokens: &[Token], reporter: &mut Reporter) -> ParseResult<Module> {
    let mut module = parse_unplaced(tokens, reporter)?;
    sources.place(crate::place::place_module(&mut module));
    Ok(module)
}

/// A file's module with every position counted from the start of the file and
/// no numbers, for a tool that works on the text.
pub fn parse_unplaced(tokens: &[Token], reporter: &mut Reporter) -> ParseResult<Module> {
    parse_written_module(tokens, reporter).map(|mut module| {
        crate::self_type::expand(&mut module);
        module
    })
}

/// The module as its source spells it, to print it again: `parse_unplaced`
/// replaces the `Self` of a method's body with the type it stands for.
pub fn parse_written_module(tokens: &[Token], reporter: &mut Reporter) -> ParseResult<Module> {
    parse_tokens(tokens, reporter, false)
}

/// `parse_unplaced` for a file that is being written: it reports the same first
/// error, then leaves out the statement, member or item that has it and goes
/// on, so an editor has answers about the rest of the file.
pub fn parse_module_recovering(tokens: &[Token], reporter: &mut Reporter) -> Module {
    let mut module = parse_tokens(tokens, reporter, true).unwrap_or_else(|_| {
        let span = tokens.last().map_or(Span::new_root(0, 0), |token| token.span);
        Module { name: None, items: Vec::new(), span }
    });
    crate::self_type::expand(&mut module);
    module
}

fn parse_tokens(tokens: &[Token], reporter: &mut Reporter, recover: bool) -> ParseResult<Module> {
    Parser {
        tokens,
        reporter,
        current: 0,
        allow_struct_literals: true,
        allow_existentials: false,
        allow_assoc_bindings: false,
        for_depth: 0,
        nesting: 0,
        chain: 0,
        quotes: 0,
        recover,
    }
    .parse_module()
    .map(|mut module| {
        crate::defaults::add_default_blocks(&mut module);
        module
    })
}

/// `{ loop {} }`, which every signature accepts, for a [`TokenKind::Body`].
fn unread_body(span: Span) -> Block {
    let forever = Expr::Loop { body: Block { stmts: Vec::new(), tail: None, span }, span };
    Block { stmts: Vec::new(), tail: Some(Box::new(forever)), span }
}

/// What the body of a struct, an enum or a `methods` block can have.
#[derive(Default)]
struct Members {
    methods: Vec<FnDecl>,
    consts: Vec<ConstDecl>,
    assoc_types: Vec<AssocTypeDecl>,
}

struct Parser<'a, 'reporter> {
    tokens: &'a [Token],
    reporter: &'reporter mut Reporter,
    current: usize,
    /// Off in the header of an `if`, `while`, `for` or `match`, where a
    /// literal's `{` would open the body; on again inside brackets.
    allow_struct_literals: bool,
    /// Inside a return or field type, where `?b` may name a dimension.
    allow_existentials: bool,
    /// Inside a bound, whose arguments may be `Item = Type`.
    allow_assoc_bindings: bool,
    /// How many `for` bodies this is in, which tells their cursors apart.
    for_depth: usize,
    /// How many levels are open here; see `MAX_NESTING`.
    nesting: usize,
    /// A bound on the height of the expressions parsed so far at this level;
    /// see `MAX_CHAIN`.
    chain: usize,
    /// How many `quote` templates enclose this point, less the splices that
    /// step back out of one.
    quotes: usize,
    /// Leave out what can't be parsed and go on, instead of stopping.
    recover: bool,
}

impl Parser<'_, '_> {
    fn parse_module(&mut self) -> ParseResult<Module> {
        let start = self.peek().span.start();
        let name = match self.module_decl() {
            Ok(name) => name,
            Err(_) if self.recover => None,
            Err(error) => return Err(error),
        };
        let mut items = Vec::new();

        while !self.check(TokenKind::Eof) {
            let first = self.current;
            if let Err(error) = self.item(&mut items) {
                if !self.recover {
                    return Err(error);
                }
                self.skip_item(first);
            }
        }

        let end = self.peek().span.end();
        Ok(Module { name, items, span: Span::new(self.peek().span.file_id(), start, end) })
    }

    /// Parses one item into `items`, or reports what stands in its place.
    fn item(&mut self, items: &mut Vec<Item>) -> ParseResult<()> {
        if self.check(TokenKind::Module) {
            self.error_here("PACO-E0110", "`module` declaration must be the first thing in the file");
            self.advance();
            return Ok(());
        }
        let attrs = self.parse_outer_attributes()?;
        let is_pub = self.matches(TokenKind::Pub);
        if self.check(TokenKind::Comptime)
            || self.check(TokenKind::Unsafe)
            || self.check(TokenKind::Iter)
            || self.check(TokenKind::Extern)
        {
            let (is_comptime, is_unsafe, is_iter, extern_abi) = self.function_modifiers()?;
            if self.matches(TokenKind::Fn) {
                let mut decl = self.function_decl(is_pub, is_unsafe, is_iter, extern_abi)?;
                decl.attrs = attrs;
                decl.is_comptime = is_comptime;
                items.push(Item::Fn(decl));
            } else if let Some(abi) = extern_abi {
                let mut block = self.extern_block(abi)?;
                block.attrs = attrs;
                items.push(Item::Extern(block));
            } else {
                self.error_here("PACO-E0110", "expected `fn` after `unsafe`");
                self.synchronize_item();
            }
        } else if self.matches(TokenKind::Fn) {
            let mut decl = self.function_decl(is_pub, false, false, None)?;
            decl.attrs = attrs;
            items.push(Item::Fn(decl));
        } else if self.matches(TokenKind::Struct) {
            let mut decl = self.struct_decl(is_pub)?;
            decl.attrs = attrs;
            items.push(Item::Struct(decl));
        } else if self.at_union() {
            self.advance();
            let mut decl = self.struct_decl(is_pub)?;
            decl.is_union = true;
            decl.attrs = attrs;
            items.push(Item::Struct(decl));
        } else if self.matches(TokenKind::Enum) {
            let mut decl = self.enum_decl(is_pub)?;
            decl.attrs = attrs;
            items.push(Item::Enum(decl));
        } else if self.matches(TokenKind::Methods) {
            let mut block = self.methods_block()?;
            block.attrs = attrs;
            items.push(Item::Methods(block));
        } else if self.matches(TokenKind::Use) {
            items.push(Item::Use(self.use_decl()?));
        } else if self.matches(TokenKind::Const) {
            items.push(Item::Const(self.const_decl(is_pub, attrs)?));
        } else if self.matches(TokenKind::Trait) {
            let mut decl = self.trait_decl(is_pub)?;
            decl.attrs = attrs;
            items.push(Item::Trait(decl));
        } else {
            self.error_here("PACO-E0110", "expected item declaration");
            self.synchronize_item();
        }
        Ok(())
    }

    /// Whether a `union` declaration starts here. The word is no keyword, so
    /// that a method like `Set::union` can have the name.
    fn at_union(&self) -> bool {
        self.peek().lexeme == "union"
            && self.tokens.get(self.current + 1).is_some_and(|next| next.kind == TokenKind::Identifier)
    }

    fn module_decl(&mut self) -> ParseResult<Option<crate::ast::ModuleDecl>> {
        if !self.matches(TokenKind::Module) {
            return Ok(None);
        }
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected module name")?;
        self.expect_semicolon();
        Ok(Some(crate::ast::ModuleDecl {
            name,
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        }))
    }

    fn function_decl(
        &mut self,
        is_pub: bool,
        is_unsafe: bool,
        is_iter: bool,
        extern_abi: Option<String>,
    ) -> ParseResult<FnDecl> {
        let start = self.previous().span.start();
        let (name, name_splice) = if self.matches(TokenKind::Hash) {
            (String::new(), Some(Box::new(self.splice_operand()?.0)))
        } else {
            (self.consume_name("expected function name")?, None)
        };
        let mut generics = self.generic_params()?;
        self.consume(TokenKind::LeftParen, "expected `(` after function name")?;
        let params = self.parameter_list()?;
        self.consume(TokenKind::RightParen, "expected `)` after parameters")?;
        let return_ty = if self.matches(TokenKind::Arrow) { Some(self.existential_ty()?) } else { None };
        self.where_clause(&mut generics, false)?;
        let is_unread = self.matches(TokenKind::Body);
        let body = if is_unread { unread_body(self.previous().span) } else { self.block()? };
        let span = Span::new(self.previous().span.file_id(), start, body.span.end().max(self.previous().span.end()));
        Ok(FnDecl {
            name,
            name_splice,
            generics,
            params,
            return_ty,
            body,
            is_pub,
            is_unsafe,
            is_iter,
            is_comptime: false,
            is_unread,
            extern_abi,
            attrs: Vec::new(),
            span,
        })
    }

    /// `[unsafe] [iter] [extern StringLiteral]`, valid immediately before
    /// `fn` wherever a `FunctionDecl` can appear as a struct/enum/methods-block
    /// member. Module-level `extern "ABI"` has an extra ambiguity (a
    /// bodiless `ExternBlock` also starts this way) handled separately in
    /// `parse_module`.
    /// `{ OuterAttribute }` — zero or more `#[...]` attributes immediately
    /// before an item/member. Parses eagerly: as long as the next token is
    /// `#`, one more attribute is expected (a malformed one still consumes
    /// through its own error rather than being silently skipped).
    fn parse_outer_attributes(&mut self) -> ParseResult<Vec<Attribute>> {
        let mut attrs = Vec::new();
        while self.check(TokenKind::Hash) {
            attrs.push(self.parse_one_attribute()?);
        }
        Ok(attrs)
    }

    /// `OuterAttribute = "#" "[" Identifier [ "(" [ AttributeArgList ] ")" ] "]"`.
    fn parse_one_attribute(&mut self) -> ParseResult<Attribute> {
        let start = self.consume(TokenKind::Hash, "expected `#`")?.span.start();
        self.consume(TokenKind::LeftBracket, "expected `[` after `#`")?;
        let name = self.consume_identifier("expected attribute name")?;
        let mut args = Vec::new();
        if self.matches(TokenKind::LeftParen) {
            args = self.parse_attribute_args()?;
        }
        let right = self.consume(TokenKind::RightBracket, "expected `]` after attribute")?;
        Ok(Attribute { name, args, span: Span::new(right.span.file_id(), start, right.span.end()) })
    }

    /// The arguments after an attribute's `(`, up to and including its `)`.
    fn parse_attribute_args(&mut self) -> ParseResult<Vec<AttributeArg>> {
        let mut args = Vec::new();
        while !self.check(TokenKind::RightParen) {
            args.push(self.parse_attribute_arg()?);
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        self.consume(TokenKind::RightParen, "expected `)` after attribute arguments")?;
        Ok(args)
    }

    /// `AttributeArg = Literal | Path | Identifier [ "(" AttributeArgList ")" ] | OuterAttribute`. A
    /// bare identifier and a single-segment path are the same production
    /// here (`AttributeArg::Path` with one segment) — nothing downstream
    /// needs to distinguish them.
    fn parse_attribute_arg(&mut self) -> ParseResult<AttributeArg> {
        if self.check(TokenKind::Hash) {
            return Ok(AttributeArg::Nested(self.nested(Self::parse_one_attribute)?));
        }
        if self.check(TokenKind::Identifier) {
            let start = self.peek().span.start();
            let mut path = vec![self.consume_identifier("expected identifier")?];
            if self.matches(TokenKind::Equal) {
                let key = path.remove(0);
                if matches!(
                    self.peek().kind,
                    TokenKind::String | TokenKind::Integer | TokenKind::Float | TokenKind::True | TokenKind::False
                ) {
                    let literal = self.literal_token()?;
                    let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
                    return Ok(AttributeArg::AssignLiteral(key, literal, span));
                }
                path.push(self.consume_identifier("expected a path or literal after `=`")?);
                while self.matches(TokenKind::ColonColon) {
                    path.push(self.consume_identifier("expected identifier after `::`")?);
                }
                let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
                return Ok(AttributeArg::Assign(key, path, span));
            }
            if self.matches(TokenKind::LeftParen) {
                let args = self.parse_attribute_args()?;
                let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
                return Ok(AttributeArg::Call(path.remove(0), args, span));
            }
            while self.matches(TokenKind::ColonColon) {
                path.push(self.consume_identifier("expected identifier after `::`")?);
            }
            let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
            return Ok(AttributeArg::Path(path, span));
        }
        let span = self.peek().span;
        let literal = self.literal_token()?;
        Ok(AttributeArg::Literal(literal, span))
    }

    fn literal_token(&mut self) -> ParseResult<Literal> {
        if self.matches(TokenKind::Integer) {
            return Ok(Literal::Int(self.previous_int_value()));
        }
        if self.matches(TokenKind::Float) {
            let value = parse_float_literal(&self.previous().lexeme).unwrap_or(0.0);
            return Ok(Literal::Float(value));
        }
        if self.matches(TokenKind::True) {
            return Ok(Literal::Bool(true));
        }
        if self.matches(TokenKind::False) {
            return Ok(Literal::Bool(false));
        }
        if self.matches(TokenKind::String) {
            return Ok(Literal::String(decode_string(&self.previous().lexeme)));
        }
        self.error_here("PACO-E0112", "expected a literal, path, or nested attribute");
        Err(ParseError)
    }

    /// `[ "comptime" | "iter" ] [ "unsafe" ] [ "extern" StringLiteral ]`
    /// (`grammar.ebnf`'s `FunctionDecl`). `comptime`/`iter` are mutually
    /// exclusive by construction: matching `comptime` consumes the token,
    /// so `iter` is never even checked — `comptime iter fn f() {}` then
    /// fails naturally at the `consume(TokenKind::Fn, ..)` call right
    /// after this function returns, since the unconsumed `iter` token
    /// sits where `fn` is expected.
    fn function_modifiers(&mut self) -> ParseResult<(bool, bool, bool, Option<String>)> {
        let is_comptime = self.matches(TokenKind::Comptime);
        let is_iter = !is_comptime && self.matches(TokenKind::Iter);
        let is_unsafe = self.matches(TokenKind::Unsafe);
        let extern_abi = if self.matches(TokenKind::Extern) {
            self.consume(TokenKind::String, "expected an ABI string literal after `extern`")?;
            Some(decode_string(&self.previous().lexeme))
        } else {
            None
        };
        Ok((is_comptime, is_unsafe, is_iter, extern_abi))
    }

    fn extern_block(&mut self, abi: String) -> ParseResult<ExternBlock> {
        let start = self.previous().span.start();
        self.consume(TokenKind::LeftBrace, "expected `{` after extern ABI")?;
        let mut functions = Vec::new();
        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) {
            let attrs = self.parse_outer_attributes()?;
            self.consume(TokenKind::Fn, "expected a function declaration in an extern block")?;
            let mut signature = self.extern_fn_decl()?;
            signature.attrs = attrs;
            functions.push(signature);
        }
        let right = self.consume(TokenKind::RightBrace, "expected `}` after extern block")?;
        Ok(ExternBlock {
            abi,
            functions,
            attrs: Vec::new(),
            span: Span::new(right.span.file_id(), start, right.span.end()),
        })
    }

    fn extern_fn_decl(&mut self) -> ParseResult<FnSignature> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected function name")?;
        let generics = self.generic_params()?;
        self.consume(TokenKind::LeftParen, "expected `(` after function name")?;
        let params = self.parameter_list()?;
        self.consume(TokenKind::RightParen, "expected `)` after parameters")?;
        let return_ty = if self.matches(TokenKind::Arrow) { Some(self.ty()?) } else { None };
        self.consume(TokenKind::Semicolon, "expected `;` after an extern function signature (no body allowed)")?;
        Ok(FnSignature {
            name,
            generics,
            params,
            return_ty,
            body: None,
            attrs: Vec::new(),
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn struct_decl(&mut self, is_pub: bool) -> ParseResult<StructDecl> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected struct name")?;
        let mut generics = self.generic_params()?;
        self.where_clause(&mut generics, false)?;
        self.consume(TokenKind::LeftBrace, "expected `{` before struct body")?;
        let mut fields = Vec::new();
        let mut members = Members::default();

        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) && !self.body_was_left_open() {
            let first = self.current;
            if let Err(error) = self.struct_member(&mut members, &mut fields) {
                if !self.recover {
                    return Err(error);
                }
                self.skip_member(first);
            }
        }

        let right = self.closing_brace("expected `}` after struct body")?;
        let Members { methods, consts, assoc_types } = members;
        Ok(StructDecl {
            name,
            generics,
            fields,
            methods,
            consts,
            assoc_types,
            is_pub,
            is_union: false,
            attrs: Vec::new(),
            span: Span::new(right.file_id(), start, right.end()),
        })
    }

    fn struct_member(&mut self, members: &mut Members, fields: &mut Vec<FieldDecl>) -> ParseResult<()> {
        let member_attrs = self.parse_outer_attributes()?;
        let member_is_pub = self.matches(TokenKind::Pub);
        if self.matches(TokenKind::Type) {
            members.assoc_types.push(self.assoc_type_decl(false)?);
            return Ok(());
        }
        if self.check(TokenKind::Comptime)
            || self.check(TokenKind::Unsafe)
            || self.check(TokenKind::Iter)
            || self.check(TokenKind::Extern)
        {
            let (is_comptime, is_unsafe, is_iter, extern_abi) = self.function_modifiers()?;
            self.consume(TokenKind::Fn, "expected `fn` after comptime/unsafe/iter/extern modifiers")?;
            let mut decl = self.function_decl(member_is_pub, is_unsafe, is_iter, extern_abi)?;
            decl.attrs = member_attrs;
            decl.is_comptime = is_comptime;
            members.methods.push(decl);
        } else if self.matches(TokenKind::Fn) {
            let mut decl = self.function_decl(member_is_pub, false, false, None)?;
            decl.attrs = member_attrs;
            members.methods.push(decl);
        } else if self.matches(TokenKind::Const) {
            members.consts.push(self.const_decl(member_is_pub, member_attrs)?);
        } else {
            let mut field = self.field_decl(member_is_pub)?;
            field.attrs = member_attrs;
            fields.push(field);
            if !self.matches(TokenKind::Comma) && !self.check(TokenKind::RightBrace) {
                self.missing_separator("PACO-E0112", ",", "expected `,` after a struct field");
            }
            return Ok(());
        }
        self.matches(TokenKind::Comma);
        Ok(())
    }

    fn enum_decl(&mut self, is_pub: bool) -> ParseResult<EnumDecl> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected enum name")?;
        let mut generics = self.generic_params()?;
        self.where_clause(&mut generics, false)?;
        self.consume(TokenKind::LeftBrace, "expected `{` before enum body")?;
        let mut variants = Vec::new();
        let mut members = Members::default();

        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) && !self.body_was_left_open() {
            let first = self.current;
            if let Err(error) = self.enum_member(&mut members, &mut variants) {
                if !self.recover {
                    return Err(error);
                }
                self.skip_member(first);
            }
        }

        let right = self.closing_brace("expected `}` after enum body")?;
        let Members { methods, consts, assoc_types } = members;
        Ok(EnumDecl {
            name,
            generics,
            variants,
            methods,
            consts,
            assoc_types,
            is_pub,
            attrs: Vec::new(),
            span: Span::new(right.file_id(), start, right.end()),
        })
    }

    fn enum_member(&mut self, members: &mut Members, variants: &mut Vec<EnumVariant>) -> ParseResult<()> {
        let member_attrs = self.parse_outer_attributes()?;
        let member_is_pub = self.matches(TokenKind::Pub);
        if self.matches(TokenKind::Type) {
            members.assoc_types.push(self.assoc_type_decl(false)?);
            return Ok(());
        }
        if self.check(TokenKind::Comptime)
            || self.check(TokenKind::Unsafe)
            || self.check(TokenKind::Iter)
            || self.check(TokenKind::Extern)
        {
            let (is_comptime, is_unsafe, is_iter, extern_abi) = self.function_modifiers()?;
            self.consume(TokenKind::Fn, "expected `fn` after comptime/unsafe/iter/extern modifiers")?;
            let mut decl = self.function_decl(member_is_pub, is_unsafe, is_iter, extern_abi)?;
            decl.attrs = member_attrs;
            decl.is_comptime = is_comptime;
            members.methods.push(decl);
        } else if self.matches(TokenKind::Fn) {
            let mut decl = self.function_decl(member_is_pub, false, false, None)?;
            decl.attrs = member_attrs;
            members.methods.push(decl);
        } else if self.matches(TokenKind::Const) {
            members.consts.push(self.const_decl(member_is_pub, member_attrs)?);
        } else {
            if member_is_pub {
                self.error_here("PACO-E0110", "`pub` is not allowed directly before an enum variant");
            }
            let mut variant = self.enum_variant()?;
            variant.attrs = member_attrs;
            variants.push(variant);
            if !self.matches(TokenKind::Comma) && !self.check(TokenKind::RightBrace) {
                self.missing_separator("PACO-E0112", ",", "expected `,` after an enum variant");
            }
            return Ok(());
        }
        self.matches(TokenKind::Comma);
        Ok(())
    }

    fn methods_block(&mut self) -> ParseResult<MethodsBlock> {
        let start = self.previous().span.start();
        let mut generics = self.generic_params()?;
        let target = self.ty()?;
        if let Ty::Path(path, span) = &target
            && path == &["Self"]
        {
            let message = "`methods Self` names no type: `Self` has a meaning only inside a type, a trait or a block";
            self.reporter.push(Diagnostic::error("PACO-E0310", *span, message));
        }
        let trait_ref = if self.matches(TokenKind::Colon) { Some(self.ty()?) } else { None };
        self.where_clause(&mut generics, false)?;
        self.consume(TokenKind::LeftBrace, "expected `{` before methods body")?;
        let mut members = Members::default();

        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) && !self.body_was_left_open() {
            let first = self.current;
            if let Err(error) = self.methods_member(&mut members, trait_ref.is_some()) {
                if !self.recover {
                    return Err(error);
                }
                self.skip_member(first);
            }
        }

        let right = self.closing_brace("expected `}` after methods body")?;
        let Members { methods, consts, assoc_types } = members;
        let mut block = MethodsBlock {
            generics,
            target,
            trait_ref,
            methods,
            consts,
            assoc_types,
            attrs: Vec::new(),
            span: Span::new(right.file_id(), start, right.end()),
        };
        block.qualify_methods();
        Ok(block)
    }

    fn methods_member(&mut self, members: &mut Members, of_trait: bool) -> ParseResult<()> {
        let member_attrs = self.parse_outer_attributes()?;
        let pub_span = self.peek().span;
        let mut member_is_pub = self.matches(TokenKind::Pub);
        if of_trait {
            if member_is_pub {
                self.reporter.push(Diagnostic::error(
                    "PACO-E0110",
                    pub_span,
                    "a member of a `methods T: Trait` block is as visible as the trait and takes no `pub`",
                ));
            }
            member_is_pub = true;
        }
        if self.matches(TokenKind::Type) {
            let assoc = self.assoc_type_decl(false)?;
            if !of_trait {
                self.reporter.push(Diagnostic::error(
                    "PACO-E0110",
                    assoc.span,
                    "an associated type is declared in the type's own body or in a `methods T: Trait` block",
                ));
            }
            members.assoc_types.push(assoc);
        } else if self.matches(TokenKind::Const) {
            if of_trait {
                self.reporter.push(Diagnostic::error(
                    "PACO-E0110",
                    self.previous().span,
                    "a `methods T: Trait` block defines the trait's methods and associated types only",
                ));
            }
            members.consts.push(self.const_decl(member_is_pub, member_attrs)?);
        } else {
            let (is_comptime, is_unsafe, is_iter, extern_abi) = self.function_modifiers()?;
            self.consume(TokenKind::Fn, "expected method declaration")?;
            let mut decl = self.function_decl(member_is_pub, is_unsafe, is_iter, extern_abi)?;
            decl.is_comptime = is_comptime;
            decl.attrs = member_attrs;
            members.methods.push(decl);
        }
        Ok(())
    }

    /// Rejects `use a::{b}` and `use a::*`.
    fn reject_selective_import(&mut self) -> ParseResult<()> {
        if !self.check(TokenKind::LeftBrace) && !self.check(TokenKind::Star) {
            return Ok(());
        }
        self.error_here("PACO-E0112", "imports bind whole modules: write `use a;` and call `a::b`");
        Err(ParseError)
    }

    fn module_path(&mut self) -> ParseResult<(Vec<String>, UsePathKind)> {
        self.reject_selective_import()?;
        let first = self.consume_identifier("expected module path")?;
        if self.check(TokenKind::ColonColon) {
            let mut path = vec![first];
            while self.matches(TokenKind::ColonColon) {
                self.reject_selective_import()?;
                path.push(self.consume_identifier("expected path segment after `::`")?);
            }
            return Ok((path, UsePathKind::Plain));
        }
        if self.check(TokenKind::Dot) || self.check(TokenKind::Slash) {
            let mut segments = vec![first];
            while self.matches(TokenKind::Dot) {
                segments.push(self.consume_identifier("expected path segment after `.`")?);
            }
            self.consume(TokenKind::Slash, "expected `/` after domain segments")?;
            segments.push(self.consume_identifier("expected path segment after `/`")?);
            while self.matches(TokenKind::Slash) {
                segments.push(self.consume_identifier("expected path segment after `/`")?);
            }
            return Ok((segments, UsePathKind::Domain));
        }
        Ok((vec![first], UsePathKind::Plain))
    }

    fn use_decl(&mut self) -> ParseResult<UseDecl> {
        let start = self.previous().span.start();
        let (path, kind) = self.module_path()?;
        let alias = if self.matches(TokenKind::As) {
            Some(self.consume_identifier("expected alias name after `as`")?)
        } else {
            None
        };
        let end = self.previous().span.end();
        self.expect_semicolon();
        Ok(UseDecl { path, alias, kind, span: Span::new(self.previous().span.file_id(), start, end) })
    }

    /// `const NAME: Type = Expr [;]`. Modeled on `let_stmt`, but the type
    /// annotation is mandatory (RFC 0008, constants) and a value is always required.
    fn const_decl(&mut self, is_pub: bool, attrs: Vec<Attribute>) -> ParseResult<ConstDecl> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected constant name")?;
        self.consume(TokenKind::Colon, "expected `:` after constant name (const requires a type annotation)")?;
        let ty = self.ty()?;
        self.consume(TokenKind::Equal, "expected `=` after constant type")?;
        let value = self.expr()?;
        self.expect_semicolon();
        Ok(ConstDecl {
            name,
            ty,
            value,
            is_pub,
            attrs,
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn trait_decl(&mut self, is_pub: bool) -> ParseResult<TraitDecl> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected trait name")?;
        let mut generics = self.generic_params()?;
        self.where_clause(&mut generics, false)?;
        self.consume(TokenKind::LeftBrace, "expected `{` before trait body")?;
        let mut methods = Vec::new();
        let mut consts = Vec::new();
        let mut assoc_types = Vec::new();

        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) {
            if self.matches(TokenKind::Fn) {
                methods.push(self.trait_fn_decl()?);
            } else if self.matches(TokenKind::Type) {
                assoc_types.push(self.assoc_type_decl(true)?);
            } else if self.matches(TokenKind::Const) {
                consts.push(self.const_decl(false, Vec::new())?);
            } else {
                self.error_here("PACO-E0110", "expected item declaration");
                self.synchronize_trait_member();
            }
        }

        let right = self.consume(TokenKind::RightBrace, "expected `}` after trait body")?;
        Ok(TraitDecl {
            name,
            generics,
            methods,
            consts,
            assoc_types,
            is_pub,
            attrs: Vec::new(),
            span: Span::new(right.span.file_id(), start, right.span.end()),
        })
    }

    fn trait_fn_decl(&mut self) -> ParseResult<FnSignature> {
        let start = self.previous().span.start();
        let name = self.consume_name("expected function name")?;
        let mut generics = self.generic_params()?;
        self.consume(TokenKind::LeftParen, "expected `(` after function name")?;
        let params = self.parameter_list()?;
        self.consume(TokenKind::RightParen, "expected `)` after parameters")?;
        let return_ty = if self.matches(TokenKind::Arrow) { Some(self.existential_ty()?) } else { None };
        self.where_clause(&mut generics, true)?;
        let body = if self.matches(TokenKind::Semicolon) { None } else { Some(self.block()?) };
        Ok(FnSignature {
            name,
            generics,
            params,
            return_ty,
            body,
            attrs: Vec::new(),
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn assoc_type_decl(&mut self, in_trait: bool) -> ParseResult<AssocTypeDecl> {
        let start = self.previous().span.start();
        let name = self.consume_identifier("expected associated type name")?;
        let bounds = if in_trait && self.matches(TokenKind::Colon) { self.bound_list()? } else { Vec::new() };
        let default = if self.matches(TokenKind::Equal) { Some(self.ty()?) } else { None };
        self.expect_semicolon();
        Ok(AssocTypeDecl {
            name,
            bounds,
            default,
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn existential_ty(&mut self) -> ParseResult<Ty> {
        let outer = std::mem::replace(&mut self.allow_existentials, true);
        let ty = self.ty();
        self.allow_existentials = outer;
        ty
    }

    fn field_decl(&mut self, is_pub: bool) -> ParseResult<FieldDecl> {
        let start = self.peek().span.start();
        let name = self.consume_identifier("expected field name")?;
        self.consume(TokenKind::Colon, "expected `:` after field name")?;
        let ty = self.existential_ty()?;
        Ok(FieldDecl {
            name,
            ty,
            is_pub,
            attrs: Vec::new(),
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn enum_variant(&mut self) -> ParseResult<EnumVariant> {
        let start = self.peek().span.start();
        let name = self.consume_identifier("expected enum variant name")?;
        let fields = if self.matches(TokenKind::LeftParen) {
            let mut tys = Vec::new();
            if !self.check(TokenKind::RightParen) {
                loop {
                    tys.push(self.ty()?);
                    if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                        break;
                    }
                }
            }
            self.consume(TokenKind::RightParen, "expected `)` after enum variant fields")?;
            VariantFields::Tuple(tys)
        } else if self.matches(TokenKind::LeftBrace) {
            let mut fields = Vec::new();
            if !self.check(TokenKind::RightBrace) {
                loop {
                    fields.push(self.field_decl(false)?);
                    if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightBrace) {
                        break;
                    }
                }
            }
            self.consume(TokenKind::RightBrace, "expected `}` after enum variant fields")?;
            VariantFields::Struct(fields)
        } else {
            VariantFields::Unit
        };
        let discriminant = if self.matches(TokenKind::Equal) { Some(self.expr()?) } else { None };
        Ok(EnumVariant {
            name,
            fields,
            discriminant,
            attrs: Vec::new(),
            span: Span::new(self.previous().span.file_id(), start, self.previous().span.end()),
        })
    }

    fn generic_params(&mut self) -> ParseResult<Vec<GenericParam>> {
        let mut params: Vec<GenericParam> = Vec::new();
        if !self.matches(TokenKind::Less) {
            return Ok(params);
        }
        loop {
            if self.check(TokenKind::Greater) {
                break;
            }
            let param = self.consume_generic_parameter()?;
            if let Some(pack) = params.iter().find(|existing| existing.is_pack()) {
                let message = if param.is_pack() {
                    "only one const parameter pack is allowed per generic parameter list"
                } else {
                    "a const parameter pack must be the last generic parameter"
                };
                self.reporter.push(Diagnostic::error("PACO-E0114", pack.span, message));
            }
            params.push(param);
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        self.consume(TokenKind::Greater, "expected `>` after generic parameters")?;
        Ok(params)
    }

    /// One bound in a `T: A + B` or `where` bound list: an optional leading
    /// `?` (the grammar's `?Sized`-style opt-out marker; accepted
    /// syntactically but rejected as not supported yet) followed by the
    /// trait type.
    fn consume_bound(&mut self) -> ParseResult<Ty> {
        if self.matches(TokenKind::Question) {
            self.error_here("PACO-E0114", "`?` bounds are not supported yet");
        }
        let outer = std::mem::replace(&mut self.allow_assoc_bindings, true);
        let bound = self.ty();
        self.allow_assoc_bindings = outer;
        bound
    }

    fn bound_list(&mut self) -> ParseResult<Vec<Ty>> {
        let mut bounds = vec![self.consume_bound()?];
        while self.matches(TokenKind::Plus) {
            bounds.push(self.consume_bound()?);
        }
        Ok(bounds)
    }

    /// `where T: A + B, U: C` after a generic parameter list and before the
    /// item's body/target — an alternative to inline `<T: A + B>` bounds,
    /// folded into the same `GenericParam.bounds` so every later pass sees
    /// one shape regardless of which syntax the source used. A `where`
    /// clause naming a parameter not declared in `generics` is an error.
    /// `where T::Item: A` has no parameter to fold into, and adds a
    /// `GenericParamKind::Projection`.
    fn where_clause(&mut self, generics: &mut Vec<GenericParam>, of_trait_method: bool) -> ParseResult<()> {
        if !self.matches(TokenKind::Where) {
            return Ok(());
        }
        loop {
            let name_span = self.peek().span;
            let name = self.consume_identifier("expected a generic parameter name after `where`")?;
            let assoc = match self.matches(TokenKind::ColonColon) {
                true => Some(self.consume_identifier("expected an associated type name after `::`")?),
                false => None,
            };
            let span = Span::new(name_span.file_id(), name_span.start(), self.previous().span.end());
            self.consume(TokenKind::Colon, "expected `:` after a `where` parameter name")?;
            let bounds = self.bound_list()?;
            let declared = name == "Self" || generics.iter().any(|param| param.name == name);
            match (generics.iter_mut().find(|param| param.name == name), assoc) {
                (_, Some(assoc)) if declared => generics.push(GenericParam {
                    name: format!("{name}::{assoc}"),
                    kind: GenericParamKind::Projection,
                    bounds,
                    span,
                }),
                (Some(param), None) => param.bounds.extend(bounds),
                // What the type that has a trait's method must also satisfy.
                (None, None) if name == "Self" && of_trait_method => {
                    generics.push(GenericParam { name, kind: GenericParamKind::Projection, bounds, span });
                }
                _ => self.reporter.push(Diagnostic::error(
                    "PACO-E0114",
                    name_span,
                    format!("`where` names `{name}`, which is not a declared generic parameter"),
                )),
            }
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        Ok(())
    }

    /// One generic argument: a type, the `Dyn` dimension marker, or a const
    /// expression (`768`, `M * 2`, `(N + 1) * 2`).
    fn generic_arg(&mut self) -> ParseResult<Ty> {
        let token = self.peek().clone();
        // `Item = T` fixes an associated type, in the bound itself and not in
        // a type nested in it.
        let allow_assoc_bindings = std::mem::replace(&mut self.allow_assoc_bindings, false);
        if allow_assoc_bindings
            && token.kind == TokenKind::Identifier
            && self.peek_next().is_some_and(|next| next.kind == TokenKind::Equal)
        {
            self.advance();
            self.advance();
            let ty = self.ty();
            self.allow_assoc_bindings = allow_assoc_bindings;
            let ty = ty?;
            let span = Span::new(token.span.file_id(), token.span.start(), ty_span(&ty).end());
            return Ok(Ty::AssocBinding(token.lexeme, Box::new(ty), span));
        }
        let arg = self.plain_generic_arg(token);
        self.allow_assoc_bindings = allow_assoc_bindings;
        arg
    }

    fn plain_generic_arg(&mut self, token: Token) -> ParseResult<Ty> {
        if token.kind == TokenKind::Identifier
            && token.lexeme == "Dyn"
            && !self.peek_next().is_some_and(|next| matches!(next.kind, TokenKind::ColonColon | TokenKind::Less))
        {
            self.advance();
            return Ok(Ty::DynDim(token.span));
        }
        if token.kind == TokenKind::Question && self.peek_next().is_some_and(|next| next.kind == TokenKind::Identifier)
        {
            if !self.allow_existentials {
                self.error_here(
                    "PACO-E0112",
                    "`?name` names a dimension the producer chooses; it is allowed only in a return type or a struct field type",
                );
            }
            self.advance();
            let name = self.advance().clone();
            return Ok(Ty::Existential(
                name.lexeme,
                Span::new(token.span.file_id(), token.span.start(), name.span.end()),
            ));
        }
        if token.kind == TokenKind::Identifier && self.peek_next().is_some_and(|next| next.kind == TokenKind::DotDotDot)
        {
            self.advance();
            let end = self.advance().span.end();
            return Ok(Ty::Expand(token.lexeme, Span::new(token.span.file_id(), token.span.start(), end)));
        }
        if self.starts_const_arg() {
            let expr = self.additive()?;
            let span = expr_span(&expr);
            return Ok(Ty::Const(Box::new(expr), span));
        }
        self.ty()
    }

    fn starts_const_arg(&self) -> bool {
        let is_operator = |kind: Option<TokenKind>| {
            matches!(
                kind,
                Some(TokenKind::Plus | TokenKind::Minus | TokenKind::Star | TokenKind::Slash | TokenKind::Percent)
            )
        };
        let next = self.peek_next().map(|token| token.kind);
        match self.peek().kind {
            TokenKind::Integer => true,
            TokenKind::Identifier => is_operator(next),
            // `(N + 1) * 2`, `((N) + 1)`, `((-1) + 2)`; `((i64, i64), i64)` is a type.
            TokenKind::LeftParen => {
                let mut inside = self.tokens[self.current..]
                    .iter()
                    .map(|token| token.kind)
                    .skip_while(|kind| *kind == TokenKind::LeftParen);
                match inside.next() {
                    Some(TokenKind::Integer | TokenKind::Minus) => true,
                    Some(TokenKind::Identifier) => is_operator(inside.find(|kind| *kind != TokenKind::RightParen)),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The `'a` of `&'a T`, without its quote.
    fn lifetime(&mut self) -> Option<String> {
        self.matches(TokenKind::Lifetime).then(|| self.previous().lexeme.trim_start_matches('\'').to_string())
    }

    fn parameter_list(&mut self) -> ParseResult<Vec<Param>> {
        let mut params = Vec::new();
        if self.check(TokenKind::RightParen) {
            return Ok(params);
        }

        loop {
            let start = self.peek().span.start();

            // A leading `&` can only begin a receiver here: an ordinary
            // parameter is always `name: Type`.
            let (name, ty) = if self.matches(TokenKind::Ampersand) {
                let lifetime = self.lifetime();
                let mutable = self.matches(TokenKind::Mut);
                let name = self.consume_identifier("expected `self` after `&` in receiver")?;
                if name != "self" {
                    self.error_here(
                        "PACO-E0112",
                        "only `self` may be borrowed in a parameter list; \
                         write `name: &Type` for an ordinary borrowed parameter",
                    );
                }
                let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
                (
                    name,
                    Ty::Borrow {
                        mutable,
                        lifetime,
                        ty: Box::new(Ty::Path(vec!["Self".to_string()], self.previous().span)),
                        span,
                    },
                )
            } else {
                let name = self.consume_identifier("expected parameter name")?;
                if name == "self" {
                    let ty = Ty::Path(vec!["Self".to_string()], self.previous().span);
                    (name, ty)
                } else {
                    self.consume(TokenKind::Colon, "expected `:` after parameter name")?;
                    let ty = self.ty()?;
                    (name, ty)
                }
            };
            let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
            params.push(Param { pattern: Pat::Ident(name, span), ty, span });
            if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                break;
            }
        }
        Ok(params)
    }

    fn ty(&mut self) -> ParseResult<Ty> {
        self.nested(Self::ty_at_this_level)
    }

    fn ty_at_this_level(&mut self) -> ParseResult<Ty> {
        let start = self.peek().span.start();
        // `type` (the comptime-only pseudo-type, `phase-9-comptime`
        // Decision 5) lexes as the `TokenKind::Type` keyword — the same
        // token `type Alias = ..` declarations start with — so it needs
        // its own case here rather than falling through to `path()`,
        // which only accepts `TokenKind::Identifier`.
        if self.matches(TokenKind::Type) {
            let span = self.previous().span;
            return Ok(Ty::Path(vec!["type".to_string()], span));
        }
        // `#(expr)` in a type position — only meaningful inside a `quote {
        // .. }` template (`phase-9-comptime` Decision 7).
        if self.matches(TokenKind::Hash) {
            let (inner, span) = self.splice_operand()?;
            return Ok(Ty::Splice(Box::new(inner), span));
        }
        if self.matches(TokenKind::LeftParen) {
            let left_paren = self.previous().span;
            let mut items = Vec::new();
            if !self.check(TokenKind::RightParen) {
                loop {
                    items.push(self.ty()?);
                    if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                        break;
                    }
                }
            }
            let right = self.consume(TokenKind::RightParen, "expected `)` after tuple type")?;
            let span = Span::new(left_paren.file_id(), start, right.span.end());
            // A single type with no trailing comma is a parenthesized type, not a
            // 1-tuple — there is no `(T,)` 1-tuple syntax to disambiguate it from,
            // since no `Idx`/`Type::Tuple` use case in this compiler needs one.
            return Ok(if items.len() == 1 {
                items.into_iter().next().expect("checked len == 1")
            } else {
                Ty::Tuple(items, span)
            });
        }
        if [TokenKind::Unsafe, TokenKind::Extern, TokenKind::Fn, TokenKind::Move]
            .into_iter()
            .any(|kind| self.check(kind))
        {
            return self.fn_ty(start);
        }
        if self.matches(TokenKind::Ampersand) {
            let ampersand = self.previous().span;
            let lifetime = self.lifetime();
            let mutable = self.matches(TokenKind::Mut);
            let ty = self.ty()?;
            let span = Span::new(ampersand.file_id(), start, ty_span(&ty).end());
            return Ok(Ty::Borrow { mutable, lifetime, ty: Box::new(ty), span });
        }
        if self.matches(TokenKind::LeftBracket) {
            let left_bracket = self.previous().span;
            if !self.matches(TokenKind::RightBracket) {
                return self.array_ty(left_bracket);
            }
            let ty = self.ty()?;
            let span = Span::new(left_bracket.file_id(), start, ty_span(&ty).end());
            return Ok(Ty::Slice(Box::new(ty), span));
        }
        if self.matches(TokenKind::Star) {
            let star = self.previous().span;
            let mutable = if self.matches(TokenKind::Mut) {
                true
            } else {
                self.consume(TokenKind::Const, "expected `const` or `mut` after `*` in a type")?;
                false
            };
            let ty = self.ty()?;
            let span = Span::new(star.file_id(), start, ty_span(&ty).end());
            return Ok(Ty::RawPointer { mutable, ty: Box::new(ty), span });
        }
        if self.matches(TokenKind::Dyn) {
            let trait_path = self.path()?;
            let outer = std::mem::replace(&mut self.allow_assoc_bindings, true);
            let args = if self.matches(TokenKind::Less) { self.generic_args_after_less() } else { Ok(Vec::new()) };
            self.allow_assoc_bindings = outer;
            let args = args?;
            let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
            return Ok(Ty::Dyn { trait_path, args, span });
        }
        let path = self.path()?;
        if self.matches(TokenKind::Less) {
            let args = self.generic_args_after_less()?;
            let end = self.previous().span;
            return Ok(Ty::Generic { path, args, span: Span::new(end.file_id(), start, end.end()) });
        }
        Ok(Ty::Path(path, self.previous().span))
    }

    fn generic_args_after_less(&mut self) -> ParseResult<Vec<Ty>> {
        let mut args = Vec::new();
        while !self.check(TokenKind::Greater) {
            args.push(self.generic_arg()?);
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        self.consume(TokenKind::Greater, "expected `>` after generic type arguments")?;
        Ok(args)
    }

    fn fn_ty(&mut self, start: usize) -> ParseResult<Ty> {
        let is_move = self.matches(TokenKind::Move);
        let is_unsafe = !is_move && self.matches(TokenKind::Unsafe);
        let extern_abi = if !is_move && self.matches(TokenKind::Extern) {
            self.consume(TokenKind::String, "expected an ABI string literal after `extern`")?;
            Some(decode_string(&self.previous().lexeme))
        } else {
            None
        };
        if is_unsafe && extern_abi.is_none() {
            self.consume(TokenKind::Extern, "expected `extern` after `unsafe` in a function type")?;
        }
        let fn_span = self.consume(TokenKind::Fn, "expected `fn` in a function type")?.span;
        self.consume(TokenKind::LeftParen, "expected `(` after `fn` in a function type")?;
        let mut params = Vec::new();
        while !self.check(TokenKind::RightParen) {
            params.push(self.ty()?);
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        let mut end = self.consume(TokenKind::RightParen, "expected `)` after function type parameters")?.span.end();
        let return_ty = if self.matches(TokenKind::Arrow) {
            let ty = self.ty()?;
            end = ty_span(&ty).end();
            Some(Box::new(ty))
        } else {
            None
        };
        Ok(Ty::Fn { params, return_ty, extern_abi, is_unsafe, is_move, span: Span::new(fn_span.file_id(), start, end) })
    }

    fn path(&mut self) -> ParseResult<Vec<String>> {
        let mut path = vec![self.consume_identifier("expected path segment")?];
        while self.matches(TokenKind::ColonColon) {
            path.push(self.consume_identifier("expected path segment after `::`")?);
        }
        Ok(path)
    }

    fn block(&mut self) -> ParseResult<Block> {
        self.bracketed(Self::block_statements)
    }

    fn block_statements(&mut self) -> ParseResult<Block> {
        let left_span = self.consume(TokenKind::LeftBrace, "expected `{` before block")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) {
            let first = self.current;
            if self.recover && self.starts_item() {
                break;
            }
            if let Err(error) = self.statement(&mut stmts, &mut tail) {
                if !self.recover {
                    return Err(error);
                }
                self.skip_statement(first);
            }
        }

        let right = self.closing_brace("expected `}` after block")?;
        Ok(Block { stmts, tail, span: Span::new(left_span.file_id(), left_span.start(), right.end()) })
    }

    fn statement(&mut self, stmts: &mut Vec<Stmt>, tail: &mut Option<Box<Expr>>) -> ParseResult<()> {
        if self.matches(TokenKind::Semicolon) {
            return Ok(());
        }
        if self.matches(TokenKind::Let) {
            stmts.push(Stmt::Let(self.let_stmt()?));
            return Ok(());
        }

        let expr = if self.starts_block_like() {
            let expr = self.primary()?;
            if !self.check(TokenKind::Dot) && !self.check(TokenKind::Question) {
                if self.matches(TokenKind::Semicolon) || !self.check(TokenKind::RightBrace) {
                    stmts.push(Stmt::Expr(expr));
                } else {
                    *tail = Some(Box::new(expr));
                }
                return Ok(());
            }
            self.postfix(expr)?
        } else {
            self.expr()?
        };
        if self.matches(TokenKind::Semicolon) {
            stmts.push(Stmt::Expr(expr));
        } else if self.check(TokenKind::RightBrace) {
            *tail = Some(Box::new(expr));
        } else {
            self.expect_semicolon();
            stmts.push(Stmt::Expr(expr));
        }
        Ok(())
    }

    fn let_stmt(&mut self) -> ParseResult<LetStmt> {
        let start = self.previous().span.start();
        let mutable = self.matches(TokenKind::Mut);
        let pattern = self.pattern()?;
        let ty = if self.matches(TokenKind::Colon) { Some(self.ty()?) } else { None };
        let value = if self.matches(TokenKind::Equal) {
            Some(self.expr()?)
        } else {
            self.error_here("PACO-E0112", "expected `=` and a value: a `let` gives its variable one");
            None
        };
        self.expect_semicolon();
        let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
        Ok(LetStmt { mutable, pattern, ty, value, span })
    }

    fn expr(&mut self) -> ParseResult<Expr> {
        // The expressions of a block or a list are side by side: the tallest counts.
        let outer = std::mem::take(&mut self.chain);
        let result = self.assignment();
        self.chain = outer.max(self.chain);
        result
    }

    fn assignment(&mut self) -> ParseResult<Expr> {
        let expr = self.logical_or()?;
        if self.matches(TokenKind::Equal) {
            let operator = self.previous().span;
            let value = self.nested(Self::assignment)?;
            let span = join_expr_span(&expr, &value, operator);
            return Ok(Expr::Assign { target: Box::new(expr), value: Box::new(value), op: None, span });
        }
        let compound = [
            (TokenKind::PlusEqual, BinaryOp::Add),
            (TokenKind::MinusEqual, BinaryOp::Sub),
            (TokenKind::StarEqual, BinaryOp::Mul),
            (TokenKind::SlashEqual, BinaryOp::Div),
            (TokenKind::PercentEqual, BinaryOp::Rem),
            (TokenKind::AmpersandEqual, BinaryOp::BitAnd),
            (TokenKind::PipeEqual, BinaryOp::BitOr),
            (TokenKind::CaretEqual, BinaryOp::BitXor),
            (TokenKind::LessLessEqual, BinaryOp::Shl),
            (TokenKind::GreaterGreaterEqual, BinaryOp::Shr),
        ];
        if let Some(&(_, op)) = compound.iter().find(|(kind, _)| self.check(*kind)) {
            let operator = self.advance().span;
            let rhs = self.nested(Self::assignment)?;
            let span = join_expr_span(&expr, &rhs, operator);
            let value = Expr::Binary { op, left: Box::new(expr.clone()), right: Box::new(rhs), span };
            return Ok(Expr::Assign { target: Box::new(expr), value: Box::new(value), op: Some(op), span });
        }
        Ok(expr)
    }

    fn logical_or(&mut self) -> ParseResult<Expr> {
        self.left_associative(Self::logical_and, &[(TokenKind::OrOr, BinaryOp::Or)])
    }

    fn logical_and(&mut self) -> ParseResult<Expr> {
        self.left_associative(Self::comparison, &[(TokenKind::AndAnd, BinaryOp::And)])
    }

    fn comparison(&mut self) -> ParseResult<Expr> {
        let mut expr = self.bit_or()?;
        let operators = [
            (TokenKind::EqualEqual, BinaryOp::Eq),
            (TokenKind::BangEqual, BinaryOp::Ne),
            (TokenKind::Less, BinaryOp::Lt),
            (TokenKind::LessEqual, BinaryOp::Le),
            (TokenKind::Greater, BinaryOp::Gt),
            (TokenKind::GreaterEqual, BinaryOp::Ge),
        ];
        for (kind, op) in operators {
            if self.matches(kind) {
                let right = self.bit_or()?;
                let span = join_expr_span(&expr, &right, self.previous().span);
                expr = Expr::Binary { op, left: Box::new(expr), right: Box::new(right), span };
                break;
            }
        }
        Ok(expr)
    }

    fn bit_or(&mut self) -> ParseResult<Expr> {
        self.left_associative(Self::bit_xor, &[(TokenKind::Pipe, BinaryOp::BitOr)])
    }

    fn bit_xor(&mut self) -> ParseResult<Expr> {
        self.left_associative(Self::bit_and, &[(TokenKind::Caret, BinaryOp::BitXor)])
    }

    fn bit_and(&mut self) -> ParseResult<Expr> {
        self.left_associative(Self::shift, &[(TokenKind::Ampersand, BinaryOp::BitAnd)])
    }

    /// `<<` and `>>` are two adjacent `<`/`>` tokens, so that nested generic
    /// arguments such as `Vec<Vec<i64>>` keep closing with single tokens.
    fn shift(&mut self) -> ParseResult<Expr> {
        let mut expr = self.range()?;
        loop {
            let adjacent = self
                .peek_next()
                .is_some_and(|next| next.kind == self.peek().kind && next.span.start() == self.peek().span.end());
            let op = match self.peek().kind {
                TokenKind::Less if adjacent => BinaryOp::Shl,
                TokenKind::Greater if adjacent => BinaryOp::Shr,
                _ => return Ok(expr),
            };
            self.advance();
            self.advance();
            self.link()?;
            let right = self.range()?;
            let span = join_expr_span(&expr, &right, self.previous().span);
            expr = Expr::Binary { op, left: Box::new(expr), right: Box::new(right), span };
        }
    }

    /// `RangeExpr = AdditiveExpr [ ( ".." | "..=" ) AdditiveExpr ] ;`, a
    /// value of the prelude's `Range` or `RangeInclusive`: `a..b` is
    /// `Range::new(a, b)` and `a..=b` is `RangeInclusive::new(a, b)`.
    fn range(&mut self) -> ParseResult<Expr> {
        let start = self.additive()?;
        let ty = if self.matches(TokenKind::DotDot) {
            RANGE_TYPE
        } else if self.matches(TokenKind::DotDotEqual) {
            RANGE_INCLUSIVE_TYPE
        } else {
            return Ok(start);
        };
        let end = self.additive()?;
        let span = join_expr_span(&start, &end, self.previous().span);
        Ok(Expr::AssociatedCall {
            ty: Ty::Path(vec![ty.to_string()], span),
            function: "new".to_string(),
            name_span: span,
            names: Vec::new(),
            args: vec![start, end],
            called: true,
            span,
        })
    }

    fn additive(&mut self) -> ParseResult<Expr> {
        self.left_associative(
            Self::multiplicative,
            &[(TokenKind::Plus, BinaryOp::Add), (TokenKind::Minus, BinaryOp::Sub)],
        )
    }

    fn multiplicative(&mut self) -> ParseResult<Expr> {
        self.left_associative(
            Self::cast,
            &[(TokenKind::Star, BinaryOp::Mul), (TokenKind::Slash, BinaryOp::Div), (TokenKind::Percent, BinaryOp::Rem)],
        )
    }

    /// `CastExpr = UnaryExpr { "as" Type } ;` — left-associative, binds
    /// tighter than arithmetic (`a * b as i64` is `a * (b as i64)`) but
    /// looser than unary prefix ops (`-x as i64` is `(-x) as i64`).
    fn cast(&mut self) -> ParseResult<Expr> {
        let mut expr = self.unary()?;
        while self.matches(TokenKind::As) {
            self.link()?;
            let ty = self.ty()?;
            let span = Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), ty_span(&ty).end());
            expr = Expr::Cast { expr: Box::new(expr), ty, span };
        }
        Ok(expr)
    }

    fn left_associative(
        &mut self,
        next: fn(&mut Self) -> ParseResult<Expr>,
        operators: &[(TokenKind, BinaryOp)],
    ) -> ParseResult<Expr> {
        let mut expr = next(self)?;
        while let Some((_, op)) = operators.iter().find(|(kind, _)| self.check(*kind)) {
            let op = *op;
            self.advance();
            self.link()?;
            let right = next(self)?;
            let span = join_expr_span(&expr, &right, self.previous().span);
            expr = Expr::Binary { op, left: Box::new(expr), right: Box::new(right), span };
        }
        Ok(expr)
    }

    fn unary(&mut self) -> ParseResult<Expr> {
        if self.matches(TokenKind::Ampersand) {
            let operator = self.previous().span;
            let mutable = self.matches(TokenKind::Mut);
            let expr = self.nested(Self::unary)?;
            let span = Span::new(operator.file_id(), operator.start(), expr_span(&expr).end());
            return Ok(Expr::Borrow { mutable, expr: Box::new(expr), span });
        }
        if self.matches(TokenKind::Bang) {
            let operator = self.previous().span;
            let expr = self.nested(Self::unary)?;
            let span = Span::new(operator.file_id(), operator.start(), expr_span(&expr).end());
            return Ok(Expr::Unary { op: UnaryOp::Not, expr: Box::new(expr), span });
        }
        if self.matches(TokenKind::Tilde) {
            let operator = self.previous().span;
            let expr = self.nested(Self::unary)?;
            let span = Span::new(operator.file_id(), operator.start(), expr_span(&expr).end());
            return Ok(Expr::Unary { op: UnaryOp::BitNot, expr: Box::new(expr), span });
        }
        if self.matches(TokenKind::Minus) {
            let operator = self.previous().span;
            let expr = self.nested(Self::unary)?;
            let span = Span::new(operator.file_id(), operator.start(), expr_span(&expr).end());
            return Ok(Expr::Unary { op: UnaryOp::Neg, expr: Box::new(expr), span });
        }
        if self.matches(TokenKind::Star) {
            let operator = self.previous().span;
            let expr = self.nested(Self::unary)?;
            let span = Span::new(operator.file_id(), operator.start(), expr_span(&expr).end());
            return Ok(Expr::Unary { op: UnaryOp::Deref, expr: Box::new(expr), span });
        }
        if self.matches(TokenKind::Spawn) {
            let start = self.previous().span;
            let expr = if self.check(TokenKind::LeftBrace) {
                Expr::Block(Box::new(self.block()?))
            } else {
                self.nested(Self::unary)?
            };
            let span = Span::new(start.file_id(), start.start(), expr_span(&expr).end());
            return Ok(Expr::Spawn { expr: Box::new(expr), span });
        }
        self.call()
    }

    fn call(&mut self) -> ParseResult<Expr> {
        let expr = self.primary()?;
        self.postfix(expr)
    }

    fn postfix(&mut self, mut expr: Expr) -> ParseResult<Expr> {
        loop {
            if self.matches(TokenKind::LeftParen) {
                let (args, names) = self.argument_list()?;
                let right = self.consume(TokenKind::RightParen, "expected `)` after arguments")?;
                let span = Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), right.span.end());
                expr = Expr::Call { callee: Box::new(expr), type_args: Vec::new(), args, names, span };
            } else if self.check(TokenKind::Dot) && self.peek_next().is_some_and(|t| t.kind == TokenKind::Hash) {
                // `base.#(name_expr)` — an identifier-position splice
                // (`phase-9-comptime` Decision 7), only meaningful inside
                // a `quote { .. }` template. Desugars at parse time to a
                // call of the `splice_field` builtin, rather than adding
                // a dynamic-name variant to `Expr::Field` itself (which
                // every other consumer of that variant would then need to
                // handle) — `quote { .. }`'s own evaluation (task 5.3)
                // recognizes this exact call shape and substitutes it
                // like any other splice. `check`+`peek_next` (not
                // `matches`), so a plain `.identifier` immediately after
                // falls through to the ordinary field/method-call branch
                // below unconsumed, rather than losing the `.` to a failed
                // lookahead the way `matches(..) && check(..)` would.
                self.advance();
                self.advance();
                let (name_expr, splice) = self.splice_operand()?;
                let span = Span::new(splice.file_id(), expr_span(&expr).start(), splice.end());
                expr = Expr::Call {
                    callee: Box::new(Expr::Ident("splice_field".to_string(), span)),
                    type_args: Vec::new(),
                    args: vec![expr, name_expr],
                    names: Vec::new(),
                    span,
                };
            } else if self.matches(TokenKind::Dot) {
                let method_or_field = self.consume_name("expected field or method name")?;
                let name_span = self.previous().span;
                let type_args = if self.starts_method_type_args() { self.generic_type_args()?.0 } else { Vec::new() };
                if self.matches(TokenKind::LeftParen) {
                    let (args, names) = self.argument_list()?;
                    let right = self.consume(TokenKind::RightParen, "expected `)` after arguments")?;
                    let span = Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), right.span.end());
                    let receiver = Box::new(expr);
                    let method = method_or_field;
                    expr = Expr::MethodCall { receiver, method, name_span, type_args, args, names, span };
                } else {
                    let span =
                        Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), self.previous().span.end());
                    expr = Expr::Field { base: Box::new(expr), field: method_or_field, span }
                };
            } else if self.matches(TokenKind::Question) {
                let span = Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), self.previous().span.end());
                expr = Expr::Try { expr: Box::new(expr), span };
            } else if self.matches(TokenKind::LeftBracket) {
                let mut index = vec![self.bracketed(Self::expr)?];
                while self.matches(TokenKind::Comma) {
                    index.push(self.bracketed(Self::expr)?);
                }
                let right = self.consume(TokenKind::RightBracket, "expected `]` after index expression")?;
                let span = Span::new(expr_span(&expr).file_id(), expr_span(&expr).start(), right.span.end());
                expr = Expr::Index { base: Box::new(expr), index, span };
            } else {
                break;
            }
            self.link()?;
        }
        Ok(expr)
    }

    /// `(args)` when a `(` comes next, and no arguments otherwise.
    fn optional_arguments(&mut self) -> ParseResult<(Vec<Expr>, Vec<ArgName>)> {
        if !self.matches(TokenKind::LeftParen) {
            return Ok((Vec::new(), Vec::new()));
        }
        let arguments = self.argument_list()?;
        self.consume(TokenKind::RightParen, "expected `)` after arguments")?;
        Ok(arguments)
    }

    fn argument_list(&mut self) -> ParseResult<(Vec<Expr>, Vec<ArgName>)> {
        let mut args = Vec::new();
        let mut names = Vec::new();
        if self.check(TokenKind::RightParen) {
            return Ok((args, names));
        }
        loop {
            if self.check(TokenKind::Identifier) && self.peek_next().is_some_and(|t| t.kind == TokenKind::Colon) {
                let token = self.advance();
                names.push(ArgName { index: args.len(), name: token.lexeme.clone(), span: token.span });
                self.advance();
            }
            args.push(self.bracketed(Self::expr)?);
            if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                break;
            }
        }
        Ok((args, names))
    }

    fn primary(&mut self) -> ParseResult<Expr> {
        if [TokenKind::Pipe, TokenKind::OrOr, TokenKind::Move].into_iter().any(|kind| self.check(kind)) {
            return self.closure();
        }
        if self.matches(TokenKind::Integer) {
            let span = self.previous().span;
            return Ok(Expr::Literal(Literal::Int(self.previous_int_value()), span));
        }
        if self.matches(TokenKind::Float) {
            let token = self.previous();
            let value = parse_float_literal(&token.lexeme).unwrap_or(0.0);
            return Ok(Expr::Literal(Literal::Float(value), token.span));
        }
        if self.matches(TokenKind::String) {
            let token = self.previous();
            return Ok(Expr::Literal(Literal::String(decode_string(&token.lexeme)), token.span));
        }
        if self.matches(TokenKind::Char) {
            let token = self.previous();
            return Ok(Expr::Literal(Literal::Char(decode_char(&token.lexeme)), token.span));
        }
        if self.matches(TokenKind::True) {
            return Ok(Expr::Literal(Literal::Bool(true), self.previous().span));
        }
        if self.matches(TokenKind::False) {
            return Ok(Expr::Literal(Literal::Bool(false), self.previous().span));
        }
        if self.matches(TokenKind::LeftBracket) {
            return self.array_expr();
        }
        if self.matches(TokenKind::Match) {
            return self.match_expr();
        }
        if self.matches(TokenKind::Select) {
            return self.select_expr();
        }
        if self.matches(TokenKind::Yield) {
            let start = self.previous().span;
            let value = self.nested(Self::expr)?;
            let span = Span::new(start.file_id(), start.start(), expr_span(&value).end());
            return Ok(Expr::Yield(Box::new(value), span));
        }
        if self.matches(TokenKind::Identifier) {
            return self.path_expr();
        }
        if self.matches(TokenKind::If) {
            return self.if_expr();
        }
        if self.matches(TokenKind::While) {
            return self.while_expr();
        }
        if self.matches(TokenKind::For) {
            return self.for_expr();
        }
        if self.matches(TokenKind::Loop) {
            let start = self.previous().span;
            let body = self.block()?;
            let span = Span::new(start.file_id(), start.start(), body.span.end());
            return Ok(Expr::Loop { body, span });
        }
        if self.matches(TokenKind::Unsafe) {
            let start = self.previous().span;
            let body = self.block()?;
            let span = Span::new(start.file_id(), start.start(), body.span.end());
            return Ok(Expr::Unsafe(Box::new(body), span));
        }
        if self.matches(TokenKind::Comptime) {
            let start = self.previous().span;
            let body = self.block()?;
            let span = Span::new(start.file_id(), start.start(), body.span.end());
            return Ok(Expr::Comptime { expr: Box::new(Expr::Block(Box::new(body))), span });
        }
        if self.matches(TokenKind::Quote) {
            return self.quote_expr();
        }
        // `#(expr)` in expression position — only meaningful inside a
        // `quote { .. }` template (`splice_operand` rejects it elsewhere).
        if self.matches(TokenKind::Hash) {
            let splice = self.splice_after_hash()?;
            return self.spliced_type_head(splice);
        }
        if self.matches(TokenKind::Return) {
            return self.return_expr();
        }
        if self.matches(TokenKind::Break) {
            let start = self.previous().span;
            let (value, span) = self.exit_value(start)?;
            return Ok(Expr::Break(value, span));
        }
        if self.matches(TokenKind::Continue) {
            let token = self.previous();
            return Ok(Expr::Continue(token.span));
        }
        if self.matches(TokenKind::LeftParen) {
            return self.paren_expr();
        }
        if self.check(TokenKind::LeftBrace) {
            return Ok(Expr::Block(Box::new(self.block()?)));
        }

        self.error_here("PACO-E0111", "expected expression");
        Err(ParseError)
    }

    /// `(expr)` after a consumed `#`, as an `Expr::Splice`.
    fn splice_after_hash(&mut self) -> ParseResult<Expr> {
        let (inner, span) = self.splice_operand()?;
        Ok(Expr::Splice(Box::new(inner), span))
    }

    /// `(expr)` after a consumed `#`, and the span of the whole splice. The
    /// expression is ordinary code of the function around the `quote`.
    fn splice_operand(&mut self) -> ParseResult<(Expr, Span)> {
        let start = self.previous().span;
        self.consume(TokenKind::LeftParen, "expected `(` after `#`")?;
        let quotes = self.quotes;
        self.quotes = quotes.saturating_sub(1);
        let inner = self.bracketed(Self::expr);
        self.quotes = quotes;
        let inner = inner?;
        let right = self.consume(TokenKind::RightParen, "expected `)` after splice expression")?;
        let span = Span::new(start.file_id(), start.start(), right.span.end());
        if quotes == 0 {
            self.reporter.push(Diagnostic::error("PACO-E0365", span, "a splice `#(..)` belongs inside a `quote`"));
        }
        Ok((inner, span))
    }

    /// A type splice heading a struct literal (`#(t) { .. }`) or an
    /// associated call (`#(t)::name(..)`, `#(t)::#(name)(..)`); any other
    /// splice is returned as it is.
    fn spliced_type_head(&mut self, splice: Expr) -> ParseResult<Expr> {
        let Expr::Splice(inner, span) = splice else { return Ok(splice) };
        let ty = Ty::Splice(inner, span);
        if self.allow_struct_literals && self.matches(TokenKind::LeftBrace) {
            return self.struct_literal(ty);
        }
        if !self.matches(TokenKind::ColonColon) {
            let Ty::Splice(inner, span) = ty else { unreachable!("built above") };
            return Ok(Expr::Splice(inner, span));
        }
        if self.matches(TokenKind::Hash) {
            return self.spliced_associated_call(ty);
        }
        let function = self.consume_identifier("expected associated item name")?;
        let name_span = self.previous().span;
        if self.allow_struct_literals && self.matches(TokenKind::LeftBrace) {
            let name = Expr::Literal(Literal::String(function), self.previous().span);
            return self.spliced_variant_literal(ty, name);
        }
        let called = self.check(TokenKind::LeftParen);
        let (args, names) = self.optional_arguments()?;
        let end = self.previous().span.end();
        Ok(Expr::AssociatedCall {
            ty,
            function,
            name_span,
            args,
            names,
            called,
            span: Span::new(span.file_id(), span.start(), end),
        })
    }

    /// `ty::#(name)` or `ty::#(name)(args)`, after the `#`: the name's
    /// splice becomes `args[0]` under the `SPLICED_NAME` function.
    fn spliced_associated_call(&mut self, ty: Ty) -> ParseResult<Expr> {
        let name = self.splice_after_hash()?;
        if self.allow_struct_literals && self.matches(TokenKind::LeftBrace) {
            return self.spliced_variant_literal(ty, name);
        }
        let mut end = expr_span(&name).end();
        let mut args = vec![name];
        let mut names = Vec::new();
        let called = self.check(TokenKind::LeftParen);
        if self.matches(TokenKind::LeftParen) {
            let (rest, rest_names) = self.argument_list()?;
            args.extend(rest);
            names.extend(rest_names.into_iter().map(|name| ArgName { index: name.index + 1, ..name }));
            end = self.consume(TokenKind::RightParen, "expected `)` after arguments")?.span.end();
        }
        let start = ty_span(&ty);
        Ok(Expr::AssociatedCall {
            ty,
            function: SPLICED_NAME.to_string(),
            name_span: start,
            args,
            names,
            called,
            span: Span::new(start.file_id(), start.start(), end),
        })
    }

    /// The literal `ty::name { .. }`, after the `{`, for a spliced `ty`.
    fn spliced_variant_literal(&mut self, ty: Ty, name: Expr) -> ParseResult<Expr> {
        let mut literal = self.struct_literal(ty)?;
        if let Expr::StructLiteral { fields, .. } = &mut literal {
            fields.insert(0, (SPLICED_VARIANT.to_string(), name));
        }
        Ok(literal)
    }

    fn path_expr(&mut self) -> ParseResult<Expr> {
        let token = self.previous().clone();
        let ty = self.expr_type_path(&token)?;
        let ty = if let Ty::Path(mut path, mut span) = ty {
            let mut generic = None;
            while self.check(TokenKind::ColonColon)
                && self.tokens.get(self.current + 1).is_some_and(|t| t.kind == TokenKind::Identifier)
            {
                let after = self.tokens.get(self.current + 2).map(|t| t.kind);
                if after != Some(TokenKind::ColonColon) && after != Some(TokenKind::Less) {
                    break;
                }
                let saved = self.current;
                self.advance();
                let segment = self.consume_identifier("expected path segment")?;
                if after == Some(TokenKind::Less) {
                    if !self.starts_generic_type_application() {
                        self.current = saved;
                        break;
                    }
                    path.push(segment);
                    let (args, end) = self.generic_type_args()?;
                    generic = Some(Ty::Generic {
                        path: std::mem::take(&mut path),
                        args,
                        span: Span::new(span.file_id(), span.start(), end),
                    });
                    break;
                }
                span = Span::new(span.file_id(), span.start(), self.previous().span.end());
                path.push(segment);
            }
            generic.unwrap_or(Ty::Path(path, span))
        } else {
            ty
        };
        if self.allow_struct_literals && self.matches(TokenKind::LeftBrace) {
            return self.struct_literal(ty);
        }
        if self.matches(TokenKind::ColonColon) {
            if self.matches(TokenKind::Hash) {
                return self.spliced_associated_call(ty);
            }
            let function = self.consume_identifier("expected associated item name")?;
            let name_span = self.previous().span;
            if self.allow_struct_literals && self.matches(TokenKind::LeftBrace) {
                let end = self.previous().span.end();
                let qualified = match ty {
                    Ty::Path(mut path, span) => {
                        path.push(function);
                        Ty::Path(path, Span::new(span.file_id(), span.start(), end))
                    }
                    Ty::Generic { mut path, args, span } => {
                        path.push(function);
                        Ty::Generic { path, args, span: Span::new(span.file_id(), span.start(), end) }
                    }
                    _ => unreachable!("an expression's type path is a path or a generic type"),
                };
                return self.struct_literal(qualified);
            }
            let called = self.check(TokenKind::LeftParen);
            let (args, names) = self.optional_arguments()?;
            let end = self.previous().span.end();
            let start = ty_span(&ty).start();
            return Ok(Expr::AssociatedCall {
                ty,
                function,
                name_span,
                args,
                names,
                called,
                span: Span::new(token.span.file_id(), start, end),
            });
        }
        if let Ty::Generic { path, args: type_args, span: generic_span } = ty {
            if path.len() == 1 && self.matches(TokenKind::LeftParen) {
                let (mut args, names) = self.argument_list()?;
                // The argument of `offset_of<T>(field)` names a field, not a
                // variable: it becomes a string, which no later pass resolves.
                if path[0] == OFFSET_OF
                    && let [Expr::Ident(field, span)] = args.as_slice()
                {
                    args = vec![Expr::Literal(Literal::String(field.clone()), *span)];
                }
                let right = self.consume(TokenKind::RightParen, "expected `)` after arguments")?;
                return Ok(Expr::Call {
                    callee: Box::new(Expr::Ident(path[0].clone(), token.span)),
                    type_args,
                    args,
                    names,
                    span: Span::new(token.span.file_id(), generic_span.start(), right.span.end()),
                });
            }
            self.error_here("PACO-E0111", "expected expression");
            return Err(ParseError);
        }
        if let Ty::Path(path, span) = ty
            && path.len() == 1
        {
            return Ok(Expr::Ident(path[0].clone(), span));
        }
        self.error_here("PACO-E0111", "expected expression");
        Err(ParseError)
    }

    // `quote { .. }` (`phase-9-comptime` Decision 7): the template's
    // body is an item when it starts with an item keyword, an
    // expression otherwise. Scoped to `methods { .. }` blocks for
    // now — the only item shape `#[derive]` expansion (this phase's
    // own deliverable) produces; extending this to other item kinds
    // is a small, mechanical follow-up once something needs one.
    fn quote_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        self.consume(TokenKind::LeftBrace, "expected `{` after `quote`")?;
        self.quotes += 1;
        let body = self.bracketed(Self::quote_body);
        self.quotes -= 1;
        let body = body?;
        let right = self.consume(TokenKind::RightBrace, "expected `}` after quote template")?;
        let span = Span::new(start.file_id(), start.start(), right.span.end());
        Ok(Expr::Quote(Box::new(body), span))
    }

    fn quote_body(&mut self) -> ParseResult<QuoteBody> {
        Ok(if self.matches(TokenKind::Methods) {
            QuoteBody::Item(Item::Methods(self.methods_block()?))
        } else if self.quote_holds_arm() {
            QuoteBody::Arm(self.match_arm()?)
        } else if self.quote_starts_field() {
            let (name, value) = self.struct_field()?;
            QuoteBody::Field(name, value)
        } else {
            QuoteBody::Expr(self.expr()?)
        })
    }

    /// Whether the quote template from here to its closing `}` holds a `=>`
    /// outside any brackets: an expression never does, a match arm always.
    fn quote_holds_arm(&self) -> bool {
        let mut depth = 0usize;
        for token in &self.tokens[self.current..] {
            match token.kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace if depth == 0 => return false,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => depth -= 1,
                TokenKind::FatArrow if depth == 0 => return true,
                TokenKind::Eof => return false,
                _ => {}
            }
        }
        false
    }

    /// Whether the quote template starts with `name:` or `#(..):`, a
    /// struct-literal field rather than an expression.
    fn quote_starts_field(&self) -> bool {
        let kind = |index: usize| self.tokens.get(index).map(|token| token.kind);
        match kind(self.current) {
            Some(TokenKind::Identifier) => kind(self.current + 1) == Some(TokenKind::Colon),
            Some(TokenKind::Hash) if kind(self.current + 1) == Some(TokenKind::LeftParen) => {
                let mut depth = 0usize;
                for (index, token) in self.tokens.iter().enumerate().skip(self.current + 1) {
                    match token.kind {
                        TokenKind::LeftParen => depth += 1,
                        TokenKind::RightParen if depth == 1 => return kind(index + 1) == Some(TokenKind::Colon),
                        TokenKind::RightParen => depth -= 1,
                        TokenKind::Eof => return false,
                        _ => {}
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn return_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        let (value, span) = self.exit_value(start)?;
        Ok(Expr::Return(value, span))
    }

    /// The value after the `return` or `break` at `start`, and the span of both.
    fn exit_value(&mut self, start: Span) -> ParseResult<(Option<Box<Expr>>, Span)> {
        let ends = [
            TokenKind::RightBrace,
            TokenKind::Semicolon,
            TokenKind::Comma,
            TokenKind::RightParen,
            TokenKind::RightBracket,
        ];
        let value =
            if ends.into_iter().any(|kind| self.check(kind)) { None } else { Some(Box::new(self.nested(Self::expr)?)) };
        let end = value.as_ref().map_or(start.end(), |expr| expr_span(expr).end());
        Ok((value, Span::new(start.file_id(), start.start(), end)))
    }

    /// `[T; N]`, after its `[`.
    fn array_ty(&mut self, left: Span) -> ParseResult<Ty> {
        let elem = self.ty()?;
        self.consume(TokenKind::Semicolon, "expected `;` and a length after an array's element type")?;
        let len = self.array_len()?;
        let right = self.consume(TokenKind::RightBracket, "expected `]` after an array's length")?;
        Ok(Ty::Array(vec![elem, len], Span::new(left.file_id(), left.start(), right.span.end())))
    }

    /// The length of an array type or literal, as a const generic argument.
    fn array_len(&mut self) -> ParseResult<Ty> {
        Ok(match self.additive()? {
            Expr::Ident(name, span) if name == "Dyn" => Ty::DynDim(span),
            Expr::Ident(name, span) => Ty::Path(vec![name], span),
            len => {
                let span = expr_span(&len);
                Ty::Const(Box::new(len), span)
            }
        })
    }

    /// `[a, b, c]` or `[value; N]`, after its `[`.
    fn array_expr(&mut self) -> ParseResult<Expr> {
        let left = self.previous().span;
        let mut items = Vec::new();
        while !self.check(TokenKind::RightBracket) {
            items.push(self.expr()?);
            if items.len() == 1 && self.matches(TokenKind::Semicolon) {
                let len = Box::new(self.array_len()?);
                let right = self.consume(TokenKind::RightBracket, "expected `]` after an array's length")?;
                let span = Span::new(left.file_id(), left.start(), right.span.end());
                return Ok(Expr::ArrayRepeat { value: Box::new(items.remove(0)), len, span });
            }
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        let right = self.consume(TokenKind::RightBracket, "expected `]` after the elements of an array")?;
        Ok(Expr::Array(items, Span::new(left.file_id(), left.start(), right.span.end())))
    }

    fn paren_expr(&mut self) -> ParseResult<Expr> {
        let left = self.previous().span;
        let mut items = Vec::new();
        while !self.check(TokenKind::RightParen) {
            items.push(self.bracketed(Self::expr)?);
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        let end = self.consume(TokenKind::RightParen, "expected `)` after expression")?.span.end();
        if items.len() == 1 {
            return Ok(items.pop().expect("one element"));
        }
        Ok(Expr::Tuple(items, Span::new(left.file_id(), left.start(), end)))
    }

    fn match_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        let scrutinee = self.expr_without_struct_literals()?;
        self.consume(TokenKind::LeftBrace, "expected `{` before match arms")?;
        let mut arms = Vec::new();
        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) {
            let arm = self.bracketed(Self::match_arm)?;
            if !self.matches(TokenKind::Comma) && !self.check(TokenKind::RightBrace) && !is_block_like(&arm.body) {
                self.missing_separator("PACO-E0112", ",", "expected `,` after a match arm");
            }
            arms.push(arm);
        }
        let right = self.consume(TokenKind::RightBrace, "expected `}` after match arms")?;
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span: Span::new(start.file_id(), start.start(), right.span.end()),
        })
    }

    fn match_arm(&mut self) -> ParseResult<MatchArm> {
        let start = self.peek().span.start();
        let pattern = self.pattern()?;
        // `#(arms)` with no `=>`: a list of arms spliced in (`SPLICED_LIST`).
        if let Pat::Splice(_, span) = &pattern
            && !self.check(TokenKind::If)
            && !self.check(TokenKind::FatArrow)
        {
            let span = *span;
            return Ok(MatchArm { pattern, guard: None, body: Expr::Ident(SPLICED_LIST.to_string(), span), span });
        }
        let guard = if self.matches(TokenKind::If) { Some(self.expr()?) } else { None };
        self.consume(TokenKind::FatArrow, "expected `=>` after match arm pattern")?;
        let body = self.arm_body()?;
        let end = expr_span(&body).end();
        Ok(MatchArm { pattern, guard, body, span: Span::new(self.previous().span.file_id(), start, end) })
    }

    /// What an arm gives. One that starts with a block ends with it, as a
    /// statement does: the pattern of the next arm may start with a `(`.
    fn arm_body(&mut self) -> ParseResult<Expr> {
        if !self.starts_block_like() {
            return self.expr();
        }
        let body = self.primary()?;
        if self.check(TokenKind::Dot) || self.check(TokenKind::Question) { self.postfix(body) } else { Ok(body) }
    }

    fn select_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        self.consume(TokenKind::LeftBrace, "expected `{` after `select`")?;
        let mut arms = Vec::new();
        let mut default = None;
        while !self.check(TokenKind::RightBrace) && !self.check(TokenKind::Eof) {
            if self.check(TokenKind::Identifier)
                && self.peek().lexeme == "default"
                && self.peek_next().is_some_and(|t| t.kind == TokenKind::FatArrow)
            {
                self.advance();
                self.advance();
                let body_expr = self.bracketed(Self::arm_body)?;
                let block_like = is_block_like(&body_expr);
                default = Some(self.expr_to_block(body_expr));
                if !self.matches(TokenKind::Comma) && !self.check(TokenKind::RightBrace) && !block_like {
                    self.missing_separator("PACO-E0112", ",", "expected `,` after a select arm");
                }
                continue;
            }
            let arm = self.bracketed(Self::select_arm)?;
            let block_like = arm.body.tail.as_deref().is_some_and(is_block_like);
            if !self.matches(TokenKind::Comma) && !self.check(TokenKind::RightBrace) && !block_like {
                self.missing_separator("PACO-E0112", ",", "expected `,` after a select arm");
            }
            arms.push(arm);
        }
        let right = self.consume(TokenKind::RightBrace, "expected `}` after select arms")?;
        Ok(Expr::Select { arms, default, span: Span::new(start.file_id(), start.start(), right.span.end()) })
    }

    fn select_arm(&mut self) -> ParseResult<SelectArm> {
        let start = self.peek().span.start();
        let binds = self.peek_next().is_some_and(|token| token.kind == TokenKind::Equal);
        let binding = if binds && (self.check(TokenKind::Identifier) || self.check(TokenKind::Underscore)) {
            let binding = self.pattern_atom()?;
            self.advance();
            Some(binding)
        } else {
            None
        };
        let operation = self.expr()?;
        self.consume(TokenKind::FatArrow, "expected `=>` in select arm")?;
        let body_expr = self.arm_body()?;
        let end = expr_span(&body_expr).end();
        let body = self.expr_to_block(body_expr);
        Ok(SelectArm { binding, operation, body, span: Span::new(self.previous().span.file_id(), start, end) })
    }

    fn expr_to_block(&self, expr: Expr) -> Block {
        let span = expr_span(&expr);
        Block { stmts: Vec::new(), tail: Some(Box::new(expr)), span }
    }

    fn closure(&mut self) -> ParseResult<Expr> {
        let start = self.peek().span;
        let is_move = self.matches(TokenKind::Move);
        let mut params = Vec::new();
        if !self.matches(TokenKind::OrOr) {
            self.consume(TokenKind::Pipe, "expected `|` to open closure parameters")?;
            while !self.check(TokenKind::Pipe) {
                let pattern = self.pattern_atom()?;
                let ty = if self.matches(TokenKind::Colon) { Some(self.ty()?) } else { None };
                let span = Span::new(start.file_id(), pat_span(&pattern).start(), self.previous().span.end());
                params.push(ClosureParam { pattern, ty, span });
                if !self.matches(TokenKind::Comma) {
                    break;
                }
            }
            self.consume(TokenKind::Pipe, "expected `|` after closure parameters")?;
        }
        let body = if self.check(TokenKind::LeftBrace) {
            Expr::Block(Box::new(self.block()?))
        } else {
            self.nested(Self::expr)?
        };
        let span = Span::new(start.file_id(), start.start(), expr_span(&body).end());
        Ok(Expr::Closure { is_move, params, body: Box::new(body), span })
    }

    fn pattern(&mut self) -> ParseResult<Pat> {
        let mut patterns = vec![self.binding_pattern()?];
        while self.matches(TokenKind::Pipe) {
            patterns.push(self.binding_pattern()?);
        }
        if patterns.len() == 1 {
            Ok(patterns.remove(0))
        } else {
            let start = pat_span(&patterns[0]).start();
            let end = pat_span(patterns.last().expect("an or-pattern has at least two alternatives")).end();
            Ok(Pat::Or(patterns, Span::new(self.previous().span.file_id(), start, end)))
        }
    }

    fn binding_pattern(&mut self) -> ParseResult<Pat> {
        if self.check(TokenKind::Identifier)
            && self.tokens.get(self.current + 1).is_some_and(|token| token.kind == TokenKind::At)
        {
            let token = self.advance().clone();
            self.consume(TokenKind::At, "expected `@` after binding name")?;
            let pattern = self.nested(Self::binding_pattern)?;
            let span = Span::new(token.span.file_id(), token.span.start(), pat_span(&pattern).end());
            return Ok(Pat::Binding { name: token.lexeme, pattern: Box::new(pattern), span });
        }
        self.range_pattern()
    }

    fn range_pattern(&mut self) -> ParseResult<Pat> {
        let start = self.pattern_atom()?;
        if self.matches(TokenKind::DotDot) || self.matches(TokenKind::DotDotEqual) {
            let inclusive = self.previous().kind == TokenKind::DotDotEqual;
            let end = self.pattern_atom()?;
            let span = Span::new(pat_span(&start).file_id(), pat_span(&start).start(), pat_span(&end).end());
            return Ok(Pat::Range { start: Box::new(start), end: Box::new(end), inclusive, span });
        }
        Ok(start)
    }

    fn pattern_atom(&mut self) -> ParseResult<Pat> {
        if self.matches(TokenKind::Hash) {
            let splice = self.splice_after_hash()?;
            let span = expr_span(&splice);
            return Ok(Pat::Splice(Box::new(splice), span));
        }
        if self.matches(TokenKind::Ampersand) {
            let operator = self.previous().span;
            let mutable = self.matches(TokenKind::Mut);
            let pattern = self.nested(Self::pattern_atom)?;
            let span = Span::new(operator.file_id(), operator.start(), pat_span(&pattern).end());
            return Ok(Pat::Reference { mutable, pattern: Box::new(pattern), span });
        }
        if self.matches(TokenKind::Underscore) {
            return Ok(Pat::Wildcard(self.previous().span));
        }
        if self.matches(TokenKind::Integer) {
            let span = self.previous().span;
            return Ok(Pat::Literal(Literal::Int(self.previous_int_value()), span));
        }
        if self.matches(TokenKind::Minus) {
            let minus = self.previous().span;
            let digits = self.consume(TokenKind::Integer, "expected an integer after `-` in a pattern")?.span;
            let span = Span::new(minus.file_id(), minus.start(), digits.end());
            return Ok(Pat::Literal(Literal::Int(-self.previous_int_value()), span));
        }
        if self.matches(TokenKind::String) {
            let token = self.previous();
            return Ok(Pat::Literal(Literal::String(decode_string(&token.lexeme)), token.span));
        }
        if self.matches(TokenKind::Char) {
            let token = self.previous();
            return Ok(Pat::Literal(Literal::Char(decode_char(&token.lexeme)), token.span));
        }
        if self.matches(TokenKind::True) {
            return Ok(Pat::Literal(Literal::Bool(true), self.previous().span));
        }
        if self.matches(TokenKind::False) {
            return Ok(Pat::Literal(Literal::Bool(false), self.previous().span));
        }
        if self.check(TokenKind::Identifier) {
            let start = self.peek().span.start();
            let path = self.path()?;
            let mut fields = Vec::new();
            if self.matches(TokenKind::LeftParen) {
                if !self.check(TokenKind::RightParen) {
                    loop {
                        fields.push(self.nested(Self::pattern)?);
                        if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                            break;
                        }
                    }
                }
                let right = self.consume(TokenKind::RightParen, "expected `)` after pattern fields")?;
                return Ok(Pat::Enum { path, fields, span: Span::new(right.span.file_id(), start, right.span.end()) });
            }
            if self.matches(TokenKind::LeftBrace) {
                return self.struct_pattern(path, start);
            }
            let span = Span::new(self.previous().span.file_id(), start, self.previous().span.end());
            if path.len() == 1 {
                return Ok(Pat::Ident(path[0].clone(), span));
            }
            return Ok(Pat::Enum { path, fields, span });
        }
        if self.matches(TokenKind::LeftParen) {
            let left = self.previous().span;
            let mut fields = Vec::new();
            if !self.check(TokenKind::RightParen) {
                loop {
                    fields.push(self.nested(Self::pattern)?);
                    if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightParen) {
                        break;
                    }
                }
            }
            let right = self.consume(TokenKind::RightParen, "expected `)` after tuple pattern")?;
            return Ok(Pat::Tuple(fields, Span::new(left.file_id(), left.start(), right.span.end())));
        }
        self.error_here("PACO-E0113", "expected pattern");
        Err(ParseError)
    }

    fn struct_pattern(&mut self, path: Vec<String>, start: usize) -> ParseResult<Pat> {
        let mut fields = Vec::new();
        let mut rest = false;
        while !self.check(TokenKind::RightBrace) {
            if self.matches(TokenKind::DotDot) {
                rest = true;
                break;
            }
            let name = self.consume(TokenKind::Identifier, "expected field name in struct pattern")?.clone();
            let pattern = if self.matches(TokenKind::Colon) {
                self.nested(Self::pattern)?
            } else {
                Pat::Ident(name.lexeme.clone(), name.span)
            };
            fields.push((name.lexeme, pattern));
            if !self.matches(TokenKind::Comma) {
                break;
            }
        }
        let right = self.consume(TokenKind::RightBrace, "expected `}` after struct pattern fields")?;
        Ok(Pat::Struct { path, fields, rest, span: Span::new(right.span.file_id(), start, right.span.end()) })
    }

    fn expr_type_path(&mut self, token: &Token) -> ParseResult<Ty> {
        let path = vec![token.lexeme.clone()];
        if self.starts_generic_type_application() {
            let (args, end) = self.generic_type_args()?;
            Ok(Ty::Generic { path, args, span: Span::new(token.span.file_id(), token.span.start(), end) })
        } else {
            Ok(Ty::Path(path, token.span))
        }
    }

    fn generic_type_args(&mut self) -> ParseResult<(Vec<Ty>, usize)> {
        self.consume(TokenKind::Less, "expected `<` before generic type arguments")?;
        let mut args = Vec::new();
        if !self.check(TokenKind::Greater) {
            loop {
                args.push(self.generic_arg()?);
                if !self.matches(TokenKind::Comma) || self.check(TokenKind::Greater) {
                    break;
                }
            }
        }
        let end = self.consume(TokenKind::Greater, "expected `>` after generic type arguments")?.span.end();
        Ok((args, end))
    }

    /// Whether the `<` after a type's or a function's name opens generic
    /// arguments.
    fn starts_generic_type_application(&self) -> bool {
        self.starts_type_args(&[TokenKind::LeftBrace, TokenKind::ColonColon, TokenKind::LeftParen])
    }

    /// Whether the `<` after `value.name` opens a method's type arguments.
    fn starts_method_type_args(&self) -> bool {
        self.starts_type_args(&[TokenKind::LeftParen])
    }

    /// Whether the `<` here opens generic arguments rather than comparing: it
    /// has a matching `>`, with one of `follows` after it and nothing between
    /// the two that a list of types and const expressions can't hold.
    fn starts_type_args(&self, follows: &[TokenKind]) -> bool {
        if !self.check(TokenKind::Less) {
            return false;
        }
        let mut depth = 0usize;
        let mut brackets = 0usize;
        for index in self.current..self.tokens.len() {
            match self.tokens[index].kind {
                TokenKind::Less => depth += 1,
                TokenKind::Greater => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return self.tokens.get(index + 1).is_some_and(|next| follows.contains(&next.kind));
                    }
                }
                TokenKind::LeftParen | TokenKind::LeftBracket => brackets += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::Semicolon if brackets == 0 => {
                    return false;
                }
                TokenKind::RightParen | TokenKind::RightBracket => brackets -= 1,
                TokenKind::LeftBrace
                | TokenKind::RightBrace
                | TokenKind::Equal
                | TokenKind::AndAnd
                | TokenKind::OrOr
                | TokenKind::EqualEqual
                | TokenKind::BangEqual
                | TokenKind::LessEqual
                | TokenKind::GreaterEqual
                | TokenKind::FatArrow
                | TokenKind::Eof => return false,
                _ => {}
            }
        }
        false
    }

    fn struct_literal(&mut self, ty: Ty) -> ParseResult<Expr> {
        let start = ty_span(&ty).start();
        let mut fields = Vec::new();
        if !self.check(TokenKind::RightBrace) {
            loop {
                fields.push(self.struct_field()?);
                if !self.matches(TokenKind::Comma) || self.check(TokenKind::RightBrace) {
                    break;
                }
            }
        }
        let right = self.consume(TokenKind::RightBrace, "expected `}` after struct literal")?;
        Ok(Expr::StructLiteral { ty, fields, span: Span::new(right.span.file_id(), start, right.span.end()) })
    }

    /// `name: value` or the shorthand `name` (the value is the variable of that
    /// name), or in a `quote` template `#(name): value` (under `SPLICED_NAME`)
    /// and a list splice `#(fields)` (under `SPLICED_LIST`).
    fn struct_field(&mut self) -> ParseResult<(String, Expr)> {
        self.nested(Self::field_and_value)
    }

    fn field_and_value(&mut self) -> ParseResult<(String, Expr)> {
        if self.matches(TokenKind::Hash) {
            let splice = self.splice_after_hash()?;
            if !self.matches(TokenKind::Colon) {
                return Ok((SPLICED_LIST.to_string(), splice));
            }
            let value = self.expr()?;
            let span = Span::new(expr_span(&splice).file_id(), expr_span(&splice).start(), expr_span(&value).end());
            return Ok((SPLICED_NAME.to_string(), Expr::Tuple(vec![splice, value], span)));
        }
        let name = self.consume_identifier("expected struct field name")?;
        if self.check(TokenKind::Comma) || self.check(TokenKind::RightBrace) {
            let value = Expr::Ident(name.clone(), self.previous().span);
            return Ok((name, value));
        }
        self.consume(TokenKind::Colon, "expected `:` after struct field name")?;
        Ok((name, self.expr()?))
    }

    fn if_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        if self.matches(TokenKind::Let) {
            return self.if_let_expr(start);
        }
        let condition = self.expr_without_struct_literals()?;
        let then_branch = self.block()?;
        let else_branch = self.else_branch()?;
        let end = else_branch.as_ref().map_or(then_branch.span.end(), |expr| expr_span(expr).end());
        Ok(Expr::If {
            condition: Box::new(condition),
            then_branch,
            else_branch,
            span: Span::new(start.file_id(), start.start(), end),
        })
    }

    fn if_let_expr(&mut self, start: Span) -> ParseResult<Expr> {
        let pattern = self.pattern()?;
        self.consume(TokenKind::Equal, "expected `=` after if let pattern")?;
        let scrutinee = self.expr_without_struct_literals()?;
        let then_branch = self.block()?;
        let else_branch = self.else_branch()?;
        let then_body = Expr::Block(Box::new(then_branch));
        let else_body = else_branch.map(|expr| *expr).unwrap_or_else(|| empty_block_expr(start));
        let pattern_span = pat_span(&pattern);
        let then_end = expr_span(&then_body).end();
        let else_span = expr_span(&else_body);
        let end = else_span.end().max(then_end);

        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms: vec![
                MatchArm {
                    pattern,
                    guard: None,
                    body: then_body,
                    span: Span::new(start.file_id(), pattern_span.start(), then_end),
                },
                MatchArm { pattern: Pat::Wildcard(else_span), guard: None, body: else_body, span: else_span },
            ],
            span: Span::new(start.file_id(), start.start(), end),
        })
    }

    fn while_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        if self.matches(TokenKind::Let) {
            return self.while_let_expr(start);
        }
        let condition = self.expr_without_struct_literals()?;
        let body = self.block()?;
        let span = Span::new(start.file_id(), start.start(), body.span.end());
        Ok(Expr::While { condition: Box::new(condition), body, span })
    }

    fn while_let_expr(&mut self, start: Span) -> ParseResult<Expr> {
        let pattern = self.pattern()?;
        self.consume(TokenKind::Equal, "expected `=` after while let pattern")?;
        let scrutinee = self.expr_without_struct_literals()?;
        let body = self.block()?;
        let body_expr = Expr::Block(Box::new(body));
        let pattern_span = pat_span(&pattern);
        let body_end = expr_span(&body_expr).end();
        let fallback_span = Span::new(start.file_id(), body_end, body_end);
        let match_expr = Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms: vec![
                MatchArm {
                    pattern,
                    guard: None,
                    body: body_expr,
                    span: Span::new(start.file_id(), pattern_span.start(), body_end),
                },
                MatchArm {
                    pattern: Pat::Wildcard(fallback_span),
                    guard: None,
                    body: Expr::Break(None, fallback_span),
                    span: fallback_span,
                },
            ],
            span: Span::new(start.file_id(), start.start(), body_end),
        };
        let loop_body = Block {
            stmts: vec![Stmt::Expr(match_expr)],
            tail: None,
            span: Span::new(start.file_id(), start.start(), body_end),
        };
        Ok(Expr::Loop { body: loop_body, span: Span::new(start.file_id(), start.start(), body_end) })
    }

    fn for_expr(&mut self) -> ParseResult<Expr> {
        let start = self.previous().span;
        let pattern = self.pattern()?;
        self.consume(TokenKind::In, "expected `in` after loop binding")?;
        let iterable = self.expr_without_struct_literals()?;
        self.for_depth += 1;
        let body = self.block();
        self.for_depth -= 1;
        let body = body?;
        // `a..b` in the loop head counts without calling `Range::next`;
        // `a..=b`, which must stop at its type's largest value, goes through
        // `RangeInclusive::next` like any other iterator.
        let counts = matches!(
            &iterable,
            Expr::AssociatedCall { ty: Ty::Path(path, _), function, .. }
                if function == "new" && matches!(path.as_slice(), [name] if name == RANGE_TYPE)
        );
        Ok(if counts {
            for_range_expr(start, self.for_depth, pattern, iterable, body)
        } else {
            for_iter_expr(start, self.for_depth, pattern, iterable, body)
        })
    }

    fn else_branch(&mut self) -> ParseResult<Option<Box<Expr>>> {
        if !self.matches(TokenKind::Else) {
            return Ok(None);
        }
        if self.matches(TokenKind::If) {
            self.link()?;
            Ok(Some(Box::new(self.if_expr()?)))
        } else {
            Ok(Some(Box::new(Expr::Block(Box::new(self.block()?)))))
        }
    }

    fn expr_without_struct_literals(&mut self) -> ParseResult<Expr> {
        self.with_struct_literals(false, Self::expr)
    }

    /// Parses what is between a pair of brackets, where a struct literal's `{`
    /// can't be taken for the body of the statement the brackets are in.
    fn bracketed<T>(&mut self, parse: impl FnOnce(&mut Self) -> ParseResult<T>) -> ParseResult<T> {
        self.with_struct_literals(true, parse)
    }

    fn with_struct_literals<T>(
        &mut self,
        allowed: bool,
        parse: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<T> {
        let outer = std::mem::replace(&mut self.allow_struct_literals, allowed);
        let result = self.nested(parse);
        self.allow_struct_literals = outer;
        result
    }

    /// Parses something one level deeper than what it is in.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> ParseResult<T>) -> ParseResult<T> {
        if self.nesting == MAX_NESTING {
            return self.too_deep();
        }
        let outer = std::mem::take(&mut self.chain);
        self.nesting += 1;
        let result = parse(self);
        self.nesting -= 1;
        self.chain = outer.max(self.chain + 1);
        result
    }

    /// Counts one more link of a chain.
    fn link(&mut self) -> ParseResult<()> {
        self.chain += 1;
        if self.chain > MAX_CHAIN { self.too_deep() } else { Ok(()) }
    }

    fn too_deep<T>(&mut self) -> ParseResult<T> {
        self.error_here("PACO-E0117", "nesting is too deep");
        Err(ParseError)
    }

    fn consume(&mut self, kind: TokenKind, message: &str) -> ParseResult<&Token> {
        if self.check(kind) {
            return Ok(self.advance());
        }
        self.error_here("PACO-E0112", message);
        Err(ParseError)
    }

    fn consume_identifier(&mut self, message: &str) -> ParseResult<String> {
        let token = self.consume(TokenKind::Identifier, message)?;
        Ok(token.lexeme.clone())
    }

    /// A function, method or field name (`grammar.ebnf`'s `Name`): an
    /// identifier, or `iter` or `spawn`, which mean a generator and a task only
    /// where an expression or `fn` starts, so after `fn` or `.` they can name a
    /// method such as `Bencher`'s `b.iter(..)` and `Scope`'s `s.spawn(..)`.
    fn consume_name(&mut self, message: &str) -> ParseResult<String> {
        if self.matches(TokenKind::Iter) || self.matches(TokenKind::Spawn) {
            return Ok(self.previous().lexeme.clone());
        }
        self.consume_identifier(message)
    }

    fn consume_generic_parameter(&mut self) -> ParseResult<GenericParam> {
        let start = self.peek().span;
        if self.matches(TokenKind::Const) {
            let name = self.consume_identifier("expected const parameter name after `const`")?;
            self.consume(TokenKind::Colon, "expected `:` and a type after a const parameter name")?;
            let ty = self.ty()?;
            let pack = self.matches(TokenKind::DotDotDot);
            let span = Span::new(start.file_id(), start.start(), self.previous().span.end());
            let kind = if pack { GenericParamKind::ConstPack(ty) } else { GenericParamKind::Const(ty) };
            return Ok(GenericParam { name, kind, bounds: Vec::new(), span });
        }
        if self.peek().kind == TokenKind::Identifier
            && self.peek().lexeme == "dim"
            && self.peek_next().is_some_and(|next| next.kind == TokenKind::Identifier)
        {
            self.advance();
            let name = self.consume_identifier("expected dimension parameter name after `dim`")?;
            let span = Span::new(start.file_id(), start.start(), self.previous().span.end());
            return Ok(GenericParam { name, kind: GenericParamKind::Dim, bounds: Vec::new(), span });
        }
        if self.matches(TokenKind::Lifetime) {
            let name = self.previous().lexeme.trim_start_matches('\'').to_string();
            return Ok(GenericParam {
                name,
                kind: GenericParamKind::Lifetime,
                bounds: Vec::new(),
                span: self.previous().span,
            });
        }
        if self.matches(TokenKind::Identifier) {
            let name = self.previous().lexeme.clone();
            let bounds = if self.matches(TokenKind::Colon) { self.bound_list()? } else { Vec::new() };
            let span = Span::new(start.file_id(), start.start(), self.previous().span.end());
            return Ok(GenericParam { name, kind: GenericParamKind::Type, bounds, span });
        }
        self.error_here("PACO-E0112", "expected generic parameter name");
        Err(ParseError)
    }

    fn matches(&mut self, kind: TokenKind) -> bool {
        if !self.check(kind) {
            return false;
        }
        self.advance();
        true
    }

    fn check(&self, kind: TokenKind) -> bool {
        self.peek().kind == kind
    }

    fn advance(&mut self) -> &Token {
        if !self.check(TokenKind::Eof) {
            self.current += 1;
        }
        self.previous()
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.current]
    }

    fn peek_next(&self) -> Option<&Token> {
        self.tokens.get(self.current + 1)
    }

    fn previous(&self) -> &Token {
        &self.tokens[self.current.saturating_sub(1)]
    }

    fn starts_block_like(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::If
                | TokenKind::Match
                | TokenKind::While
                | TokenKind::For
                | TokenKind::Loop
                | TokenKind::Unsafe
                | TokenKind::Comptime
                | TokenKind::Select
                | TokenKind::LeftBrace
        )
    }

    fn expect_semicolon(&mut self) {
        if !self.matches(TokenKind::Semicolon) {
            self.missing_separator("PACO-E0115", ";", "expected `;` after this statement");
        }
    }

    fn missing_separator(&mut self, code: &str, separator: &str, message: &str) {
        let end = self.previous().span;
        let at = Span::new(end.file_id(), end.end(), end.end());
        self.reporter.push(
            Diagnostic::error(code, at, message)
                .with_secondary(
                    self.peek().span,
                    if separator == ";" { "the next statement starts here" } else { "the next member starts here" },
                )
                .with_fix(
                    Applicability::Mechanical,
                    format!("insert `{separator}` here"),
                    vec![Edit::new(at, separator)],
                ),
        );
    }

    /// The value of the integer token just consumed. One past `u64::MAX` is
    /// reported here, where its digits are still at hand.
    fn previous_int_value(&mut self) -> i128 {
        let token = self.previous();
        let error = match parse_int_literal(&token.lexeme) {
            Ok(value) => return value,
            Err(error) => error,
        };
        // Any other failure is a malformed literal, which the lexer reported.
        if *error.kind() == IntErrorKind::PosOverflow {
            let message = format!("integer literal `{}` does not fit in any integer type", token.lexeme);
            let diagnostic = Diagnostic::error("PACO-E0329", token.span, message);
            self.reporter.push(diagnostic);
        }
        0
    }

    fn error_here(&mut self, code: &str, message: impl Into<String>) {
        self.reporter.push(Diagnostic::error(code, self.peek().span, message));
    }

    /// The `}` of a body. In a file that is being written it may be missing:
    /// the body then ends before what can't be part of it.
    fn closing_brace(&mut self, message: &str) -> ParseResult<Span> {
        if self.matches(TokenKind::RightBrace) {
            return Ok(self.previous().span);
        }
        self.error_here("PACO-E0112", message);
        if self.recover { Ok(self.previous().span) } else { Err(ParseError) }
    }

    /// Whether a type, a trait or an import starts here, in a file that is being
    /// written: the body before it has no `}` yet.
    fn body_was_left_open(&self) -> bool {
        let at = if self.check(TokenKind::Pub) { self.current + 1 } else { self.current };
        self.recover
            && self.tokens.get(at).is_some_and(|token| {
                matches!(
                    token.kind,
                    TokenKind::Struct | TokenKind::Enum | TokenKind::Trait | TokenKind::Methods | TokenKind::Use
                )
            })
    }

    /// Whether an item starts here, which a block can't hold.
    fn starts_item(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Fn
                | TokenKind::Pub
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Methods
                | TokenKind::Use
                | TokenKind::Const
                | TokenKind::Iter
                | TokenKind::Hash
        ) && self.quotes == 0
    }

    /// Goes to the end of the statement that starts at token `first` and that
    /// the parser gave up on: its `;`, the `}` of its block or the next `let`.
    fn skip_statement(&mut self, first: usize) {
        self.skip_from(first, |parser, open| {
            parser.starts_item() && !parser.check(TokenKind::Hash) && !parser.check(TokenKind::Iter)
                || parser.check(TokenKind::Let) && !matches!(parser.previous().kind, TokenKind::If | TokenKind::While)
                || open == 0 && parser.previous().kind == TokenKind::Semicolon
        });
    }

    /// Goes to the end of the member of a body that starts at token `first`.
    fn skip_member(&mut self, first: usize) {
        self.skip_from(first, |parser, open| {
            open == 0
                && (parser.starts_item()
                    || matches!(
                        parser.previous().kind,
                        TokenKind::Comma | TokenKind::Semicolon | TokenKind::RightBrace
                    ))
        });
    }

    /// Goes to the item after the one that starts at token `first`.
    fn skip_item(&mut self, first: usize) {
        self.skip_from(first, |parser, open| open == 0 && parser.starts_item());
        // A `}` with no `{` before it ends nothing.
        if self.check(TokenKind::RightBrace) {
            self.advance();
        }
    }

    /// Goes from token `first` to the first place, past where the parser gave
    /// up, where `ends` holds or the enclosing body closes. `ends` also gets
    /// how many braces are open since `first`.
    fn skip_from(&mut self, first: usize, ends: impl Fn(&Self, usize) -> bool) {
        let failed = self.current.max(first + 1);
        self.current = first;
        let mut open = 0;
        while !self.check(TokenKind::Eof) {
            if self.current >= failed && ends(self, open) {
                return;
            }
            match self.peek().kind {
                TokenKind::LeftBrace => open += 1,
                TokenKind::RightBrace if open == 0 => return,
                TokenKind::RightBrace => open -= 1,
                _ => {}
            }
            self.advance();
        }
    }

    fn synchronize_item(&mut self) {
        while !self.check(TokenKind::Eof)
            && !matches!(
                self.peek().kind,
                TokenKind::Fn
                    | TokenKind::Struct
                    | TokenKind::Enum
                    | TokenKind::Methods
                    | TokenKind::Use
                    | TokenKind::Trait
            )
        {
            self.advance();
        }
    }

    fn synchronize_trait_member(&mut self) {
        while !self.check(TokenKind::Eof)
            && !self.check(TokenKind::RightBrace)
            && !matches!(self.peek().kind, TokenKind::Fn | TokenKind::Type | TokenKind::Const)
        {
            self.advance();
        }
    }
}

pub fn is_block_like(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Block(_)
            | Expr::Unsafe(..)
            | Expr::If { .. }
            | Expr::Loop { .. }
            | Expr::While { .. }
            | Expr::Match { .. }
            | Expr::Select { .. }
            | Expr::Comptime { .. }
    )
}

pub fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Literal(_, span)
        | Expr::Ident(_, span)
        | Expr::Return(_, span)
        | Expr::Break(_, span)
        | Expr::Continue(span)
        | Expr::Unsafe(_, span)
        | Expr::Quote(_, span)
        | Expr::Splice(_, span)
        | Expr::Yield(_, span)
        | Expr::Tuple(_, span)
        | Expr::Array(_, span) => *span,
        Expr::Block(block) => block.span,
        Expr::If { span, .. }
        | Expr::Loop { span, .. }
        | Expr::While { span, .. }
        | Expr::Match { span, .. }
        | Expr::Call { span, .. }
        | Expr::MethodCall { span, .. }
        | Expr::AssociatedCall { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Field { span, .. }
        | Expr::Index { span, .. }
        | Expr::ArrayRepeat { span, .. }
        | Expr::Spawn { span, .. }
        | Expr::Closure { span, .. }
        | Expr::Select { span, .. }
        | Expr::Comptime { span, .. }
        | Expr::StructLiteral { span, .. }
        | Expr::Borrow { span, .. }
        | Expr::Try { span, .. }
        | Expr::Cast { span, .. } => *span,
    }
}

pub fn pat_span(pattern: &Pat) -> Span {
    match pattern {
        Pat::Ident(_, span)
        | Pat::Wildcard(span)
        | Pat::Literal(_, span)
        | Pat::Tuple(_, span)
        | Pat::Struct { span, .. }
        | Pat::Enum { span, .. }
        | Pat::Range { span, .. }
        | Pat::Or(_, span)
        | Pat::Binding { span, .. }
        | Pat::Reference { span, .. }
        | Pat::Splice(_, span) => *span,
    }
}

fn empty_block_expr(span: Span) -> Expr {
    Expr::Block(Box::new(Block { stmts: Vec::new(), tail: None, span }))
}

/// `for pat in a..b`: a counting loop over the fields of a `Range::new(a, b)`
/// cursor, so `b` is evaluated once and a literal `a` takes `b`'s type.
fn for_range_expr(start: Span, depth: usize, pattern: Pat, range: Expr, body: Block) -> Expr {
    let name_span = pat_span(&pattern);
    let cursor_name = format!("$paco_for_cursor_{depth}");
    let field = |field: &str| Expr::Field {
        base: Box::new(Expr::Ident(cursor_name.clone(), name_span)),
        field: field.to_string(),
        span: name_span,
    };
    let end = body.span.end();
    let condition = Expr::Binary {
        op: BinaryOp::Lt,
        left: Box::new(field("start")),
        right: Box::new(field("end")),
        span: Span::new(start.file_id(), name_span.start(), end),
    };
    let increment = for_increment_expr(field("start"), name_span, Span::new(start.file_id(), start.start(), end));
    let mut body = body;
    rewrite_continue_in_block(&mut body, &increment);
    let body = prepend_statement(
        body,
        Stmt::Let(LetStmt {
            mutable: false,
            pattern,
            ty: None,
            value: Some(field("start")),
            span: Span::new(start.file_id(), start.start(), end),
        }),
    );
    let then_branch = append_statement(body, Stmt::Expr(increment));
    let break_span = Span::new(start.file_id(), end, end);
    let if_expr = Expr::If {
        condition: Box::new(condition),
        then_branch,
        else_branch: Some(Box::new(Expr::Break(None, break_span))),
        span: Span::new(start.file_id(), start.start(), end),
    };
    let loop_body =
        Block { stmts: vec![Stmt::Expr(if_expr)], tail: None, span: Span::new(start.file_id(), start.start(), end) };
    let loop_expr = Expr::Loop { body: loop_body, span: Span::new(start.file_id(), start.start(), end) };
    Expr::Block(Box::new(Block {
        stmts: vec![
            Stmt::Let(LetStmt {
                mutable: true,
                pattern: Pat::Ident(cursor_name.clone(), name_span),
                ty: None,
                value: Some(range),
                span: Span::new(start.file_id(), start.start(), end),
            }),
            Stmt::Expr(loop_expr),
        ],
        tail: None,
        span: Span::new(start.file_id(), start.start(), end),
    }))
}

fn for_iter_expr(start: Span, depth: usize, pattern: Pat, iterable: Expr, body: Block) -> Expr {
    let name_span = pat_span(&pattern);
    let cursor_name = format!("{FOR_CURSOR_PREFIX}{depth}");
    let end = body.span.end();
    let full_span = Span::new(start.file_id(), start.start(), end);

    let next_call = Expr::MethodCall {
        receiver: Box::new(Expr::Ident(cursor_name.clone(), name_span)),
        method: "next".to_string(),
        name_span,
        type_args: Vec::new(),
        names: Vec::new(),
        args: Vec::new(),
        span: full_span,
    };
    let some_arm = MatchArm {
        pattern: Pat::Enum {
            path: vec!["Option".to_string(), "Some".to_string()],
            fields: vec![pattern],
            span: name_span,
        },
        guard: None,
        body: Expr::Block(Box::new(body)),
        span: full_span,
    };
    let none_arm = MatchArm {
        pattern: Pat::Enum {
            path: vec!["Option".to_string(), "None".to_string()],
            fields: Vec::new(),
            span: full_span,
        },
        guard: None,
        body: Expr::Break(None, full_span),
        span: full_span,
    };
    let match_expr = Expr::Match { scrutinee: Box::new(next_call), arms: vec![some_arm, none_arm], span: full_span };
    let loop_body = Block { stmts: vec![Stmt::Expr(match_expr)], tail: None, span: full_span };
    let loop_expr = Expr::Loop { body: loop_body, span: full_span };

    Expr::Block(Box::new(Block {
        stmts: vec![
            Stmt::Let(LetStmt {
                mutable: true,
                pattern: Pat::Ident(cursor_name, name_span),
                ty: None,
                value: Some(Expr::MethodCall {
                    name_span: expr_span(&iterable),
                    receiver: Box::new(iterable),
                    method: FOR_ITER_METHOD.to_string(),
                    type_args: Vec::new(),
                    names: Vec::new(),
                    args: Vec::new(),
                    span: full_span,
                }),
                span: full_span,
            }),
            Stmt::Expr(loop_expr),
        ],
        tail: None,
        span: full_span,
    }))
}

fn for_increment_expr(cursor: Expr, name_span: Span, span: Span) -> Expr {
    Expr::Assign {
        target: Box::new(cursor.clone()),
        value: Box::new(Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(cursor),
            right: Box::new(Expr::Literal(Literal::Int(1), name_span)),
            span,
        }),
        op: None,
        span,
    }
}

fn rewrite_continue_in_block(block: &mut Block, increment: &Expr) {
    for statement in &mut block.stmts {
        match statement {
            Stmt::Expr(expr) => rewrite_continue_in_expr(expr, increment),
            Stmt::Let(statement) => {
                if let Some(value) = &mut statement.value {
                    rewrite_continue_in_expr(value, increment);
                }
            }
            Stmt::Item(_) => {}
        }
    }
    if let Some(tail) = &mut block.tail {
        rewrite_continue_in_expr(tail, increment);
    }
}

fn rewrite_continue_in_expr(expr: &mut Expr, increment: &Expr) {
    match expr {
        Expr::Continue(span) => {
            *expr = Expr::Block(Box::new(Block {
                stmts: vec![Stmt::Expr(increment.clone()), Stmt::Expr(Expr::Continue(*span))],
                tail: None,
                span: *span,
            }));
        }
        Expr::Block(block) => rewrite_continue_in_block(block, increment),
        Expr::Unsafe(block, _) => rewrite_continue_in_block(block, increment),
        Expr::If { then_branch, else_branch, .. } => {
            rewrite_continue_in_block(then_branch, increment);
            if let Some(else_branch) = else_branch {
                rewrite_continue_in_expr(else_branch, increment);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                rewrite_continue_in_expr(&mut arm.body, increment);
            }
        }
        Expr::Assign { value, .. }
        | Expr::Return(Some(value), _)
        | Expr::Break(Some(value), _)
        | Expr::Yield(value, _)
        | Expr::ArrayRepeat { value, .. }
        | Expr::Borrow { expr: value, .. } => rewrite_continue_in_expr(value, increment),
        Expr::Call { args, .. }
        | Expr::MethodCall { args, .. }
        | Expr::AssociatedCall { args, .. }
        | Expr::Tuple(args, _)
        | Expr::Array(args, _) => {
            for arg in args {
                rewrite_continue_in_expr(arg, increment);
            }
        }
        Expr::StructLiteral { fields, .. } => {
            for (_, value) in fields {
                rewrite_continue_in_expr(value, increment);
            }
        }
        Expr::Binary { left, right, .. } => {
            rewrite_continue_in_expr(left, increment);
            rewrite_continue_in_expr(right, increment);
        }
        Expr::Index { base, index, .. } => {
            rewrite_continue_in_expr(base, increment);
            for index_expr in index {
                rewrite_continue_in_expr(index_expr, increment);
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Field { base: expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Cast { expr, .. } => {
            rewrite_continue_in_expr(expr, increment);
        }
        Expr::Loop { .. }
        | Expr::While { .. }
        | Expr::Literal(_, _)
        | Expr::Ident(_, _)
        | Expr::Return(None, _)
        | Expr::Break(None, _)
        | Expr::Spawn { .. }
        | Expr::Closure { .. }
        | Expr::Select { .. }
        | Expr::Comptime { .. }
        | Expr::Quote(..)
        | Expr::Splice(..) => {}
    }
}

fn prepend_statement(mut block: Block, statement: Stmt) -> Block {
    block.stmts.insert(0, statement);
    block
}

fn append_statement(mut block: Block, statement: Stmt) -> Block {
    if let Some(tail) = block.tail.take() {
        block.stmts.push(Stmt::Expr(*tail));
    }
    block.stmts.push(statement);
    block
}

fn join_expr_span(left: &Expr, right: &Expr, fallback: Span) -> Span {
    let left = expr_span(left);
    let right = expr_span(right);
    Span::new(left.file_id(), left.start().min(fallback.start()), right.end().max(fallback.end()))
}

pub fn ty_span(ty: &Ty) -> Span {
    match ty {
        Ty::Path(_, span)
        | Ty::Generic { span, .. }
        | Ty::Tuple(_, span)
        | Ty::Slice(_, span)
        | Ty::Array(_, span)
        | Ty::Dyn { span, .. }
        | Ty::Fn { span, .. }
        | Ty::Infer(span)
        | Ty::Never(span)
        | Ty::Const(_, span)
        | Ty::DynDim(span)
        | Ty::Expand(_, span)
        | Ty::AssocBinding(_, _, span)
        | Ty::Existential(_, span)
        | Ty::Borrow { span, .. }
        | Ty::RawPointer { span, .. }
        | Ty::Splice(_, span) => *span,
    }
}

fn decode_char(source: &str) -> char {
    literal_chars(source, '\'').next().unwrap_or('\0')
}

/// The value of a float literal's source text.
pub(crate) fn parse_float_literal(text: &str) -> Option<f64> {
    text.replace('_', "").parse().ok()
}

/// A lexed integer literal's value: strips `_` separators, then a
/// `0x`/`0o`/`0b` prefix selects that base; otherwise the digits are
/// decimal. Overflows past `u64::MAX`, the largest value of any integer type.
pub(crate) fn parse_int_literal(lexeme: &str) -> Result<i128, ParseIntError> {
    let digits = lexeme.replace('_', "");
    let (digits, radix) = match digits.as_bytes() {
        [b'0', b'x' | b'X', ..] => (&digits[2..], 16),
        [b'0', b'o' | b'O', ..] => (&digits[2..], 8),
        [b'0', b'b' | b'B', ..] => (&digits[2..], 2),
        _ => (digits.as_str(), 10),
    };
    u64::from_str_radix(digits, radix).map(i128::from)
}

fn decode_string(source: &str) -> String {
    literal_chars(source, '"').collect()
}
