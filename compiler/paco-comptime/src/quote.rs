use std::collections::HashMap;

use paco_span::Span;
use paco_syntax::ast::{
    self, Block, Expr, FnDecl, Item, Literal, MatchArm, MutVisit, Pat, QuoteBody, SPLICED_LIST, SPLICED_NAME, Stmt, Ty,
};
use paco_syntax::parse::expr_span;
use paco_types::{FloatWidth, IntWidth, Type};

/// A value a `quote` splice evaluated to.
#[derive(Clone, Debug)]
pub(crate) enum Splice {
    Type(Type),
    Code(Box<QuoteBody>),
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    /// A `Vec<Code>`, expanded in place in an argument list, a struct
    /// literal's fields or a `match`'s arms.
    List(Vec<QuoteBody>),
}

/// `template` with each splice point replaced by `values[its key span]`
/// (see `paco_mir::splice_sites` for the keys).
pub(crate) fn substitute(template: &QuoteBody, values: &HashMap<Span, Splice>) -> Result<QuoteBody, String> {
    let mut body = template.clone();
    let mut splicer = Splicer { values, error: None };
    match &mut body {
        QuoteBody::Item(item) => splicer.visit_item_mut(item),
        QuoteBody::Expr(expr) => splicer.visit_expr_mut(expr),
        QuoteBody::Arm(arm) => splicer.arm(arm),
        QuoteBody::Field(name, value) => splicer.field(name, value),
    }
    match splicer.error {
        Some(error) => Err(error),
        None => Ok(body),
    }
}

struct Splicer<'v> {
    values: &'v HashMap<Span, Splice>,
    error: Option<String>,
}
impl Splicer<'_> {
    fn value(&mut self, span: Span) -> Option<Splice> {
        let value = self.values.get(&span).cloned();
        if value.is_none() && self.error.is_none() {
            self.error = Some("a `quote` splice was not evaluated".to_string());
        }
        value
    }

    fn fail(&mut self, message: &str) {
        if self.error.is_none() {
            self.error = Some(message.to_string());
        }
    }

    /// The name an identifier-position `#(name)` evaluates to.
    fn name(&mut self, splice: &Expr) -> Option<String> {
        match self.value(expr_span(splice)) {
            Some(Splice::String(name)) => Some(name),
            Some(_) => {
                self.fail("an identifier-position splice must evaluate to a string");
                None
            }
            None => None,
        }
    }

    /// The pieces of the `Vec<Code>` the list splice `splice` evaluated to.
    fn list(&mut self, splice: &Expr, place: &str) -> Vec<QuoteBody> {
        match self.value(expr_span(splice)) {
            Some(Splice::List(pieces)) => pieces,
            Some(_) => {
                self.fail(&format!("a splice among {place} must evaluate to a `Vec<Code>`"));
                Vec::new()
            }
            None => Vec::new(),
        }
    }

    /// `args`, each `Vec<Code>` splice among them replaced by its expressions.
    fn args(&mut self, args: &mut Vec<Expr>) {
        let mut expanded = Vec::with_capacity(args.len());
        for mut arg in std::mem::take(args) {
            if let Expr::Splice(_, span) = &arg
                && matches!(self.values.get(span), Some(Splice::List(_)))
            {
                for piece in self.list(&arg, "arguments") {
                    match piece {
                        QuoteBody::Expr(expr) => expanded.push(expr),
                        _ => self.fail("a `Vec<Code>` spliced among arguments must hold expressions"),
                    }
                }
                continue;
            }
            self.visit_expr_mut(&mut arg);
            expanded.push(arg);
        }
        *args = expanded;
    }

    /// A struct literal's `fields`, each `#(fields)` replaced by its fields.
    fn fields(&mut self, fields: &mut Vec<(String, Expr)>) {
        let mut expanded = Vec::with_capacity(fields.len());
        for (mut name, mut value) in std::mem::take(fields) {
            if name == SPLICED_LIST {
                for piece in self.list(&value, "struct-literal fields") {
                    match piece {
                        QuoteBody::Field(name, value) => expanded.push((name, value)),
                        _ => self
                            .fail("a `Vec<Code>` spliced among struct-literal fields must hold `name: value` fields"),
                    }
                }
                continue;
            }
            self.field(&mut name, &mut value);
            expanded.push((name, value));
        }
        *fields = expanded;
    }

    /// One struct-literal field, its name taken from its `#(name)` if it has one.
    fn field(&mut self, name: &mut String, value: &mut Expr) {
        if name == SPLICED_NAME
            && let Expr::Tuple(parts, _) = value
            && let (Some(inner), Some(splice)) = (parts.pop(), parts.pop())
        {
            if let Some(spliced) = self.name(&splice) {
                *name = spliced;
            }
            *value = inner;
        }
        self.visit_expr_mut(value);
    }

    /// A `match`'s `arms`, each `#(arms)` replaced by its arms.
    fn arms(&mut self, arms: &mut Vec<MatchArm>) {
        let mut expanded = Vec::with_capacity(arms.len());
        for mut arm in std::mem::take(arms) {
            if let Pat::Splice(splice, _) = &arm.pattern
                && matches!(&arm.body, Expr::Ident(name, _) if name == SPLICED_LIST)
            {
                for piece in self.list(splice, "`match` arms") {
                    match piece {
                        QuoteBody::Arm(arm) => expanded.push(arm),
                        _ => self.fail("a `Vec<Code>` spliced among `match` arms must hold arms"),
                    }
                }
                continue;
            }
            self.arm(&mut arm);
            expanded.push(arm);
        }
        *arms = expanded;
    }

    fn arm(&mut self, arm: &mut MatchArm) {
        self.pat(&mut arm.pattern);
        if let Some(guard) = &mut arm.guard {
            self.visit_expr_mut(guard);
        }
        self.visit_expr_mut(&mut arm.body);
    }

    fn pat(&mut self, pattern: &mut Pat) {
        match pattern {
            Pat::Splice(splice, _) => match self.value(expr_span(splice)) {
                Some(Splice::Code(code)) => match *code {
                    QuoteBody::Expr(expr) => match expr_to_pat(&expr) {
                        Some(converted) => *pattern = converted,
                        None => self.fail(&format!(
                            "`{}` cannot be spliced into a pattern",
                            paco_syntax::fmt::format_expr(&expr)
                        )),
                    },
                    _ => self.fail("a pattern splice must evaluate to an expression `Code`"),
                },
                Some(_) => self.fail("a pattern splice must evaluate to a `Code`"),
                None => {}
            },
            Pat::Tuple(items, _) | Pat::Enum { fields: items, .. } | Pat::Or(items, _) => {
                items.iter_mut().for_each(|item| self.pat(item));
            }
            Pat::Struct { fields, .. } => fields.iter_mut().for_each(|(_, item)| self.pat(item)),
            Pat::Range { start, end, .. } => {
                self.pat(start);
                self.pat(end);
            }
            Pat::Binding { pattern, .. } | Pat::Reference { pattern, .. } => self.pat(pattern),
            Pat::Ident(..) | Pat::Wildcard(_) | Pat::Literal(..) => {}
        }
    }

    fn ty(&mut self, ty: &mut Ty) {
        match ty {
            Ty::Splice(_, span) => {
                let span = *span;
                match self.value(span) {
                    Some(Splice::Type(value)) => *ty = type_to_ty(&value, span),
                    Some(_) => self.error = Some("a type-position splice must evaluate to a type value".to_string()),
                    None => {}
                }
            }
            Ty::Generic { args, .. } | Ty::Tuple(args, _) => args.iter_mut().for_each(|arg| self.ty(arg)),
            Ty::Slice(inner, _) | Ty::Borrow { ty: inner, .. } | Ty::RawPointer { ty: inner, .. } => self.ty(inner),
            Ty::Fn { params, return_ty, .. } => {
                params.iter_mut().for_each(|param| self.ty(param));
                if let Some(return_ty) = return_ty {
                    self.ty(return_ty);
                }
            }
            Ty::Path(..)
            | Ty::Dyn { .. }
            | Ty::Infer(_)
            | Ty::Never(_)
            | Ty::Const(..)
            | Ty::DynDim(_)
            | Ty::Expand(..)
            | Ty::Existential(..) => {}
        }
    }

    fn function(&mut self, function: &mut FnDecl) {
        if let Some(name) = function.name_splice.take() {
            match self.value(expr_span(&name)) {
                Some(Splice::String(name)) => function.name = name,
                Some(_) => self.error = Some("a function-name splice must evaluate to a string".to_string()),
                None => {}
            }
        }
        function.params.iter_mut().for_each(|param| self.ty(&mut param.ty));
        if let Some(return_ty) = &mut function.return_ty {
            self.ty(return_ty);
        }
        self.block(&mut function.body);
    }

    fn block(&mut self, block: &mut Block) {
        for statement in &mut block.stmts {
            match statement {
                Stmt::Let(let_stmt) => {
                    if let Some(ty) = &mut let_stmt.ty {
                        self.ty(ty);
                    }
                    if let Some(value) = &mut let_stmt.value {
                        self.visit_expr_mut(value);
                    }
                }
                Stmt::Expr(expr) => self.visit_expr_mut(expr),
                Stmt::Item(item) => self.visit_item_mut(item),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.visit_expr_mut(tail);
        }
    }
}
impl MutVisit for Splicer<'_> {
    fn visit_item_mut(&mut self, item: &mut Item) {
        match item {
            Item::Methods(block) => {
                self.ty(&mut block.target);
                block.methods.iter_mut().for_each(|method| self.function(method));
            }
            Item::Fn(function) => self.function(function),
            Item::Struct(decl) => decl.methods.iter_mut().for_each(|method| self.function(method)),
            Item::Enum(decl) => decl.methods.iter_mut().for_each(|method| self.function(method)),
            _ => {}
        }
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if self.error.is_some() {
            return;
        }
        match expr {
            Expr::Quote(..) => return,
            Expr::Splice(_, span) => {
                let span = *span;
                match self.value(span).map(|value| splice_expr(value, span)) {
                    Some(Ok(replacement)) => *expr = replacement,
                    Some(Err(error)) => self.error = Some(error),
                    None => {}
                }
                return;
            }
            Expr::Call { callee, args, span, .. }
                if matches!(callee.as_ref(), Expr::Ident(name, _) if name == "splice_field") && args.len() == 2 =>
            {
                let span = *span;
                let mut base = args[0].clone();
                self.visit_expr_mut(&mut base);
                match self.value(span) {
                    Some(Splice::String(field)) => *expr = Expr::Field { base: Box::new(base), field, span },
                    Some(_) => self.error = Some("an identifier-position splice must evaluate to a string".to_string()),
                    None => {}
                }
                return;
            }
            Expr::AssociatedCall { ty, function, args, .. } => {
                self.ty(ty);
                if function == SPLICED_NAME && !args.is_empty() {
                    let name = args.remove(0);
                    if let Some(name) = self.name(&name) {
                        *function = name;
                    }
                }
                self.args(args);
                return;
            }
            Expr::Call { callee, type_args, args, .. } => {
                type_args.iter_mut().for_each(|ty| self.ty(ty));
                self.visit_expr_mut(callee);
                self.args(args);
                return;
            }
            Expr::MethodCall { receiver, args, .. } => {
                self.visit_expr_mut(receiver);
                self.args(args);
                return;
            }
            Expr::StructLiteral { ty, fields, .. } => {
                self.ty(ty);
                self.fields(fields);
                return;
            }
            Expr::Match { scrutinee, arms, .. } => {
                self.visit_expr_mut(scrutinee);
                self.arms(arms);
                return;
            }
            Expr::Cast { ty, .. } => self.ty(ty),
            Expr::Closure { params, .. } => {
                params.iter_mut().filter_map(|param| param.ty.as_mut()).for_each(|ty| self.ty(ty));
            }
            _ => {}
        }
        match expr {
            Expr::Block(block) | Expr::Unsafe(block, _) => self.block(block),
            Expr::Loop { body, .. } => self.block(body),
            Expr::While { condition, body, .. } => {
                self.visit_expr_mut(condition);
                self.block(body);
            }
            Expr::If { condition, then_branch, else_branch, .. } => {
                self.visit_expr_mut(condition);
                self.block(then_branch);
                if let Some(else_branch) = else_branch {
                    self.visit_expr_mut(else_branch);
                }
            }
            Expr::Select { arms, default, .. } => {
                for arm in arms {
                    self.visit_expr_mut(&mut arm.operation);
                    self.block(&mut arm.body);
                }
                if let Some(default) = default {
                    self.block(default);
                }
            }
            _ => ast::walk_expr_mut(self, expr),
        }
    }
}

fn splice_expr(value: Splice, span: Span) -> Result<Expr, String> {
    Ok(match value {
        Splice::String(value) => Expr::Literal(Literal::String(value), span),
        Splice::Int(value) => Expr::Literal(Literal::Int(value), span),
        Splice::Float(value) => Expr::Literal(Literal::Float(value), span),
        Splice::Bool(value) => Expr::Literal(Literal::Bool(value), span),
        Splice::Char(value) => Expr::Literal(Literal::Char(value), span),
        Splice::Code(code) => match *code {
            QuoteBody::Expr(expr) => expr,
            QuoteBody::Item(_) => {
                return Err("cannot splice an item-shaped `Code` into an expression position".to_string());
            }
            QuoteBody::Arm(_) | QuoteBody::Field(..) => {
                return Err("cannot splice a match arm or a field `Code` into an expression position".to_string());
            }
        },
        Splice::List(_) => {
            return Err("a `Vec<Code>` splices only into arguments, struct-literal fields or `match` arms".to_string());
        }
        Splice::Type(ty) => return Err(format!("cannot splice the type `{}` into an expression position", ty.name())),
    })
}

pub(crate) fn render(code: &QuoteBody) -> String {
    paco_syntax::fmt::format_quote_body(code)
}

/// `Code::ident`: the expression naming `name`, which must lex as one
/// identifier.
pub(crate) fn ident(name: &str) -> Result<QuoteBody, String> {
    let mut sources = paco_span::SourceMap::new();
    let file = sources.add_file("<Code::ident>", name);
    let mut reporter = paco_diag::Reporter::new();
    let tokens = paco_syntax::lex::lex(sources.source(file).unwrap_or(""), file, &mut reporter);
    match tokens.as_slice() {
        [token, rest @ ..]
            if token.kind == paco_syntax::lex::TokenKind::Identifier
                && token.lexeme == name
                && rest.iter().all(|token| token.kind == paco_syntax::lex::TokenKind::Eof)
                && !reporter.has_errors() =>
        {
            Ok(QuoteBody::Expr(Expr::Ident(name.to_string(), token.span)))
        }
        _ => Err(format!("Code::ident expects an identifier, found {name:?}")),
    }
}

/// The pattern an expression `Code` spells: a name binds it, `T::V(..)`
/// matches that variant, and a tuple or a literal matches itself.
fn expr_to_pat(expr: &Expr) -> Option<Pat> {
    Some(match expr {
        Expr::Ident(name, span) => Pat::Ident(name.clone(), *span),
        Expr::Literal(literal, span) => Pat::Literal(literal.clone(), *span),
        Expr::Tuple(items, span) => Pat::Tuple(items.iter().map(expr_to_pat).collect::<Option<_>>()?, *span),
        Expr::AssociatedCall { ty: Ty::Path(path, _) | Ty::Generic { path, .. }, function, args, span } => {
            let mut path = path.clone();
            path.push(function.clone());
            Pat::Enum { path, fields: args.iter().map(expr_to_pat).collect::<Option<_>>()?, span: *span }
        }
        _ => return None,
    })
}

/// `Code::join`: `methods` blocks for one type merge; expressions are
/// rendered, joined with `separator` as raw code and parsed again.
pub(crate) fn join(pieces: Vec<QuoteBody>, separator: &str) -> Result<QuoteBody, String> {
    if let Some(QuoteBody::Item(Item::Methods(first))) = pieces.first() {
        let mut merged = first.clone();
        for piece in &pieces[1..] {
            let QuoteBody::Item(Item::Methods(block)) = piece else {
                return Err("Code::join cannot mix `methods` blocks with other `Code`".to_string());
            };
            if ty_name(&block.target) != ty_name(&merged.target) {
                return Err("Code::join can only merge `methods` blocks for the same type".to_string());
            }
            merged.methods.extend(block.methods.iter().cloned());
            merged.consts.extend(block.consts.iter().cloned());
        }
        return Ok(QuoteBody::Item(Item::Methods(merged)));
    }
    let mut rendered = Vec::with_capacity(pieces.len());
    for piece in &pieces {
        match piece {
            QuoteBody::Expr(expr) => rendered.push(paco_syntax::fmt::format_expr(expr)),
            _ => return Err("Code::join only supports expression-shaped `Code`".to_string()),
        }
    }
    let joined = rendered.join(separator);
    let wrapped = format!("fn __code_join__() {{ {joined} }}");
    let mut sources = paco_span::SourceMap::new();
    let file = sources.add_file("<Code::join>", &wrapped);
    let mut reporter = paco_diag::Reporter::new();
    let tokens = paco_syntax::lex::lex(sources.source(file).unwrap_or(""), file, &mut reporter);
    let module = paco_syntax::parse::parse_module(&tokens, &mut reporter).ok().filter(|_| !reporter.has_errors());
    let Some(mut module) = module else {
        return Err(format!("Code::join produced invalid Paco syntax: {joined:?}"));
    };
    let Some(Item::Fn(function)) = module.items.pop() else {
        return Err("Code::join failed to parse its joined fragments".to_string());
    };
    let Some(tail) = function.body.tail else {
        return Err("Code::join produced an empty expression".to_string());
    };
    Ok(QuoteBody::Expr(*tail))
}

fn ty_name(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Path(path, _) | Ty::Generic { path, .. } => Some(path.join("::")),
        _ => None,
    }
}

pub(crate) fn type_to_ty(ty: &Type, span: Span) -> Ty {
    let path = |name: &str| Ty::Path(vec![name.to_string()], span);
    match ty {
        Type::Struct(name, args) | Type::Enum(name, args) => {
            let path: Vec<String> = name.split("::").map(str::to_string).collect();
            if args.is_empty() {
                Ty::Path(path, span)
            } else {
                Ty::Generic { path, args: args.iter().map(|arg| type_to_ty(arg, span)).collect(), span }
            }
        }
        Type::Borrow { mutable, ty } => {
            Ty::Borrow { mutable: *mutable, lifetime: None, ty: Box::new(type_to_ty(ty, span)), span }
        }
        Type::RawPointer { mutable, ty } => {
            Ty::RawPointer { mutable: *mutable, ty: Box::new(type_to_ty(ty, span)), span }
        }
        Type::Slice(ty) => Ty::Slice(Box::new(type_to_ty(ty, span)), span),
        Type::Tuple(items) => Ty::Tuple(items.iter().map(|item| type_to_ty(item, span)).collect(), span),
        Type::Fn(params, ret, extern_abi, is_unsafe) => Ty::Fn {
            params: params.iter().map(|param| type_to_ty(param, span)).collect(),
            return_ty: Some(Box::new(type_to_ty(ret, span))),
            extern_abi: extern_abi.clone(),
            is_unsafe: *is_unsafe,
            span,
        },
        Type::Unit => Ty::Tuple(Vec::new(), span),
        Type::Never => Ty::Never(span),
        Type::Generic(name) => path(name),
        Type::TypeValue(_) => path("type"),
        Type::Unknown | Type::Error => Ty::Infer(span),
        other => path(&other.name()),
    }
}

/// The type a struct field's declared `ty` names, for `fields_of`.
pub(crate) fn resolve_ty(ty: &Ty, enums: &crate::EnumVariants) -> Type {
    match ty {
        Ty::Path(path, _) if path.len() == 1 => match path[0].as_str() {
            "i8" => Type::Int(IntWidth::I8),
            "i16" => Type::Int(IntWidth::I16),
            "i32" => Type::Int(IntWidth::I32),
            "i64" => Type::Int(IntWidth::I64),
            "u8" | "byte" => Type::Int(IntWidth::U8),
            "u16" => Type::Int(IntWidth::U16),
            "u32" => Type::Int(IntWidth::U32),
            "u64" => Type::Int(IntWidth::U64),
            name if FloatWidth::from_name(name).is_some() => Type::Float(FloatWidth::from_name(name).expect("checked")),
            "bool" => Type::Bool,
            "char" => Type::Char,
            "string" => Type::String,
            name if enums.contains_key(name) => Type::Enum(name.to_string(), Vec::new()),
            name => Type::Struct(name.to_string(), Vec::new()),
        },
        Ty::Borrow { mutable, ty, .. } => Type::Borrow { mutable: *mutable, ty: Box::new(resolve_ty(ty, enums)) },
        Ty::RawPointer { mutable, ty, .. } => {
            Type::RawPointer { mutable: *mutable, ty: Box::new(resolve_ty(ty, enums)) }
        }
        Ty::Slice(ty, _) => Type::Slice(Box::new(resolve_ty(ty, enums))),
        _ => Type::Unknown,
    }
}
