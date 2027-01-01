//! Which type satisfies which trait, and what a call through a trait
//! resolves to (spec §6).
//!
//! A trait is satisfied in one of four ways, by its kind: a property the
//! compiler computes (`Copy`, `Numeric`, `Float`), the signatures of the
//! type's inherent methods, or a qualified block `methods T: Trait<Args>`,
//! which is the only way for a trait with type parameters and for one with no
//! required method. Nothing is satisfied by default.

use std::collections::{HashMap, HashSet};

use paco_diag::{Diagnostic, Reporter};
use paco_span::{Node, NodeId, Span};
use paco_syntax::ast::{self, Expr, FnDecl, Item, MethodsBlock, Module, Ty};

use super::{
    Dim, FunctionContext, FunctionSig, ParamKind, Program, TraitInfo, Type, instantiate_ty, is_copy_type, is_open_var,
    param_kinds, substitute_generics, target_type_name, ty_span,
};

/// The traits `satisfies` decides without a declaration, so a bound naming
/// one is valid in a module checked without the prelude.
const BUILTIN_TRAITS: &[&str] = &[
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "Neg",
    "Eq",
    "Ord",
    "Clone",
    "Copy",
    "Display",
    "Numeric",
    "Float",
    "Differentiable",
    "Hash",
    "Pullback",
    "From",
    "Into",
    "Drop",
    "Index",
    "IndexMut",
    "Iter",
    "Call",
    "Default",
];

/// The traits that are a property of the type, not a set of methods.
const PROPERTIES: &[&str] = &["Copy", "Numeric", "Float"];

/// Where the reference and native tables look for `Differentiable`.
const DIFFERENTIABLE: &[&str] = &["Differentiable", "autodiff::Differentiable"];

/// Why a lending iterator does not satisfy `Iter`.
const LENDING_NOTE: &str = "its items borrow the iterator itself, so one is gone once `next` runs again: \
                            drive it with `for` or by calling `next`";

/// A trait's identity: its plain name for a prelude trait, `self::Name` for
/// one the module being checked declares, `module::Name` for any other.
pub type TraitId = String;

/// One `T: Trait<Args, Name = Type>` bound, with its types resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bound {
    pub(crate) id: TraitId,
    pub(crate) args: Vec<Type>,
    /// The associated types the bound fixes.
    pub(crate) assoc: Vec<(String, Type)>,
}

pub(crate) type Bounds = Vec<(String, Vec<Bound>)>;

/// Adds to those that `out` has for `name` each of `bounds` it did not have.
fn add_bounds(out: &mut Bounds, name: String, bounds: Vec<Bound>) {
    match out.iter_mut().find(|(param, _)| *param == name) {
        Some((_, own)) => {
            for bound in bounds {
                if !own.contains(&bound) {
                    own.push(bound);
                }
            }
        }
        None => out.push((name, bounds)),
    }
}

impl Bound {
    pub(crate) fn plain(name: &str) -> Self {
        Self { id: name.to_string(), args: Vec::new(), assoc: Vec::new() }
    }

    /// The bound as it is written in source.
    pub(crate) fn text(&self) -> String {
        let fixed = self.assoc.iter().map(|(name, ty)| format!("{name} = {}", ty.name()));
        let args: Vec<String> = self.args.iter().map(Type::name).chain(fixed).collect();
        let name = trait_name(&self.id);
        if args.is_empty() { name.to_string() } else { format!("{name}<{}>", args.join(", ")) }
    }

    pub(crate) fn substituted(&self, substitutions: &HashMap<String, Type>) -> Self {
        Self {
            id: self.id.clone(),
            args: self.args.iter().map(|arg| substitute_once(arg, substitutions)).collect(),
            assoc: self.assoc.iter().map(|(name, ty)| (name.clone(), substitute_once(ty, substitutions))).collect(),
        }
    }
}

/// The plain name of the trait `id`.
pub fn trait_name(id: &str) -> &str {
    id.rsplit("::").next().unwrap_or(id)
}

/// How many associated types deep a bound is followed.
const MAX_NESTED_BOUNDS: usize = 32;

/// What is known of a trait before any type is resolved.
#[derive(Clone, Debug, Default)]
pub(crate) struct TraitHead {
    generics: Vec<String>,
    kinds: Vec<ParamKind>,
    assoc: Vec<String>,
    /// What the trait requires of its associated types, as written, and the
    /// module that wrote it (`import_qualifier`).
    assoc_bounds: Vec<(String, Vec<Ty>)>,
    qualifier: Option<String>,
    /// Declared by the prelude or by `stdlib::autodiff`: one the compiler
    /// itself looks for by name.
    known: bool,
}

/// A qualified block, `methods<T> Target: Trait<Args> { .. }`.
#[derive(Clone, Debug)]
pub(crate) struct ImplInfo {
    pub(crate) trait_id: TraitId,
    /// Whether the trait is one the compiler itself looks for by name.
    known: bool,
    pub(crate) target: Type,
    pub(crate) args: Vec<Type>,
    pub(crate) assoc: Vec<(String, Type)>,
    /// The key of each method in `Program::methods` or `associated`, by the
    /// name the trait gives it.
    methods: HashMap<String, String>,
    bounds: Bounds,
    pub(crate) span: Span,
    block: Option<NodeId>,
}

impl ImplInfo {
    /// Each method, by the name the trait gives it, with its key.
    pub(crate) fn methods(&self) -> impl Iterator<Item = (&String, &String)> {
        self.methods.iter()
    }

    /// `methods T: Trait<Args>`, as diagnostics name the block.
    fn text(&self) -> String {
        format!("methods {}: {}", self.target.name(), self.bound().text())
    }

    fn bound(&self) -> Bound {
        Bound { id: self.trait_id.clone(), args: self.args.clone(), assoc: Vec::new() }
    }
}

/// How a call, an operator, an index or a `?` reaches a trait's method.
#[derive(Clone, Debug, PartialEq)]
pub struct TraitCall {
    pub trait_id: TraitId,
    pub args: Vec<Type>,
    /// The method's name in the trait.
    pub method: String,
    /// The method of the qualified block a concrete type's call resolves to.
    /// `None` when the type is a parameter: each instance looks it up.
    pub target: Option<String>,
    /// `Trait<Args>::method(value, ..)`: the first argument is the receiver.
    pub receiver_is_argument: bool,
    /// What `Self` is in the trait's own body of the method, when it has one:
    /// the call reaches it unless the type or its block defines the method.
    pub inherits: Option<Type>,
}

/// The owner a default method of `trait_id` has where a method is looked up by
/// its type's name. Its module qualifies it, as it would a type.
pub(crate) fn default_owner(trait_id: &str) -> String {
    trait_id.rsplit_once("::").map_or("Self".to_string(), |(module, _)| format!("{module}::Self"))
}

/// Whether `owner` is what [`default_owner`] gives.
pub(crate) fn is_default_owner(owner: &str) -> bool {
    trait_name(owner) == "Self"
}

/// A qualified block as code generation sees it.
pub struct ImplBlock<'a> {
    pub trait_id: TraitId,
    /// Whether the trait is the prelude's or `stdlib::autodiff`'s.
    pub known: bool,
    pub target: Type,
    pub args: Vec<Type>,
    pub block: &'a MethodsBlock,
}

impl ImplBlock<'_> {
    /// Whether this is no type's block but the trait's own default methods.
    pub fn is_default(&self) -> bool {
        paco_syntax::defaults::is_default_block(self.block)
    }
}

/// `target`'s associated type `name` for `trait_id`.
#[derive(Clone, Debug)]
pub struct AssocEntry {
    pub trait_id: TraitId,
    pub target: Type,
    pub args: Vec<Type>,
    pub name: String,
    pub ty: Type,
    /// What `ty` can name of the type parameters of the block, or of `target`.
    pub projections: Vec<Projection>,
}

/// `param::name`, the associated type a bound gives a type parameter.
#[derive(Clone, Debug)]
pub struct Projection {
    pub param: String,
    pub trait_id: TraitId,
    pub args: Vec<Type>,
    pub name: String,
}

/// Why a private method of a `pub` type does not count towards a trait.
const NOT_PUB: &str = "is not `pub`, and the type is";

/// What a method's name on a type resolves to.
pub(crate) enum Member {
    /// The method's key: the name itself for an inherent method.
    Found(String, Option<TraitCall>),
    Missing,
    /// Several blocks define it, and the arguments do not pick one.
    Ambiguous(Definers),
}

/// Who defines an ambiguous method.
pub(crate) enum Definers {
    /// Qualified blocks, by the trait of each.
    Traits(Vec<String>),
    /// Imported modules that add an inherent method to another module's type.
    Modules(Vec<String>),
}

/// Why a type does not satisfy a trait, when there is more to say.
pub(crate) type Unmet = Option<String>;

fn unmet(note: impl Into<String>) -> Result<(), Unmet> {
    Err(Some(note.into()))
}

/// Whether two nominal types' names name one type.
type SameName<'n> = &'n dyn Fn(&str, &str) -> bool;

/// [`match_types`], with names compared as the module being checked does.
pub(crate) fn match_template(template: &Type, ty: &Type, bound: &mut HashMap<String, Type>, program: &Program) -> bool {
    match_types(template, ty, bound, &|a, b| same_name(a, b, program))
}

/// `ty` with `bound` applied to its parameters at once: a parameter in what
/// they stand for belongs to another item, even when it has the same name.
pub(crate) fn substitute_once(ty: &Type, bound: &HashMap<String, Type>) -> Type {
    let mark = |name: &String| format!("\0{name}");
    let marks = bound.keys().map(|name| (name.clone(), Type::Generic(mark(name)))).collect();
    let values = bound.iter().map(|(name, ty)| (mark(name), ty.clone())).collect();
    substitute_generics(&substitute_generics(ty, &marks), &values)
}

/// Type equality, where the bare name an imported module gives its own type
/// equals its qualified one.
pub(crate) fn same_type(a: &Type, b: &Type, program: &Program) -> bool {
    equal_types(a, b, &|a, b| same_name(a, b, program))
}

/// Binds the parameters of `template` so that it equals `ty`. Unlike
/// `unify_type`, a parameter in `ty` is rigid: it belongs to the item being
/// checked, even when the template has one of the same name.
pub fn match_types(template: &Type, ty: &Type, bound: &mut HashMap<String, Type>, names: SameName<'_>) -> bool {
    let all = |a: &[Type], b: &[Type], bound: &mut HashMap<String, Type>| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| match_types(a, b, bound, names))
    };
    if matches!(ty, Type::Unknown | Type::Error) || matches!(template, Type::Unknown | Type::Error) {
        return true;
    }
    match (template, ty) {
        // A parameter stands for a type of a known size.
        (Type::Generic(_), Type::Dyn(_)) => false,
        (Type::Generic(name), _) if !super::is_atom(name) => match bound.get(name) {
            Some(existing) => equal_types(existing, ty, names),
            None => {
                bound.insert(name.clone(), ty.clone());
                true
            }
        },
        (Type::Struct(a, a_args), Type::Struct(b, b_args)) | (Type::Enum(a, a_args), Type::Enum(b, b_args)) => {
            names(a, b) && all(a_args, b_args, bound)
        }
        (Type::Tuple(a), Type::Tuple(b)) | (Type::Array(a), Type::Array(b)) => all(a, b, bound),
        (Type::Pack(a), Type::Pack(b)) => match a.split_last() {
            Some((Type::Spread(rest), fixed)) if b.len() >= fixed.len() => {
                let tail = super::pack_type(b[fixed.len()..].to_vec());
                all(fixed, &b[..fixed.len()], bound) && match_types(&Type::Generic(rest.clone()), &tail, bound, names)
            }
            _ => all(a, b, bound),
        },
        (Type::Slice(a), Type::Slice(b)) => match_types(a, b, bound, names),
        (Type::Borrow { mutable: a, ty: a_ty }, Type::Borrow { mutable: b, ty: b_ty })
        | (Type::RawPointer { mutable: a, ty: a_ty }, Type::RawPointer { mutable: b, ty: b_ty }) => {
            a == b && match_types(a_ty, b_ty, bound, names)
        }
        (Type::Fn(a, a_ret, a_abi, a_unsafe, a_move), Type::Fn(b, b_ret, b_abi, b_unsafe, b_move)) => {
            (a_abi, a_unsafe, a_move) == (b_abi, b_unsafe, b_move)
                && all(a, b, bound)
                && match_types(a_ret, b_ret, bound, names)
        }
        (Type::Dim(Dim::Const(template)), _) => super::dims::solve(template, ty, bound),
        _ => template == ty,
    }
}

fn equal_types(a: &Type, b: &Type, names: SameName<'_>) -> bool {
    let all = |a: &[Type], b: &[Type]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal_types(a, b, names));
    match (a, b) {
        (Type::Unknown | Type::Error, _) | (_, Type::Unknown | Type::Error) => true,
        (Type::Struct(a, a_args), Type::Struct(b, b_args)) | (Type::Enum(a, a_args), Type::Enum(b, b_args)) => {
            names(a, b) && all(a_args, b_args)
        }
        (Type::Tuple(a), Type::Tuple(b)) | (Type::Array(a), Type::Array(b)) | (Type::Pack(a), Type::Pack(b)) => {
            all(a, b)
        }
        (Type::Slice(a), Type::Slice(b)) => equal_types(a, b, names),
        (Type::Borrow { mutable: a, ty: a_ty }, Type::Borrow { mutable: b, ty: b_ty })
        | (Type::RawPointer { mutable: a, ty: a_ty }, Type::RawPointer { mutable: b, ty: b_ty }) => {
            a == b && equal_types(a_ty, b_ty, names)
        }
        (Type::Fn(a, a_ret, a_abi, a_unsafe, a_move), Type::Fn(b, b_ret, b_abi, b_unsafe, b_move)) => {
            (a_abi, a_unsafe, a_move) == (b_abi, b_unsafe, b_move) && all(a, b) && equal_types(a_ret, b_ret, names)
        }
        _ => a == b,
    }
}

fn same_name(a: &str, b: &str, program: &Program) -> bool {
    let bare_of = |bare: &str, qualified: &str| {
        !bare.contains("::")
            && !program.own_types.contains(bare)
            && qualified.rsplit_once("::").is_some_and(|(_, name)| name == bare)
    };
    a == b || bare_of(a, b) || bare_of(b, a)
}

/// Whether two block headers can name one instance: both sides' parameters
/// are variables, `left`'s and `right`'s own.
fn overlap(left: &[&Type], right: &[&Type], program: &Program) -> bool {
    fn renamed(ty: &Type, side: &str) -> Type {
        fn names(ty: &Type, out: &mut HashSet<String>) {
            match ty {
                Type::Generic(name) | Type::Spread(name) => {
                    out.insert(name.clone());
                }
                Type::Dim(Dim::Const(expr)) => out.extend(expr.names().into_iter().map(str::to_string)),
                Type::Struct(_, args)
                | Type::Enum(_, args)
                | Type::Tuple(args)
                | Type::Array(args)
                | Type::Pack(args) => {
                    args.iter().for_each(|arg| names(arg, out));
                }
                Type::Slice(ty) | Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } => names(ty, out),
                Type::Fn(params, ret, ..) => params.iter().chain([ret.as_ref()]).for_each(|ty| names(ty, out)),
                _ => {}
            }
        }
        let mut found = HashSet::new();
        names(ty, &mut found);
        let fresh = found.into_iter().map(|name| (name.clone(), Type::Generic(format!("{side}{name}")))).collect();
        substitute_generics(ty, &fresh)
    }
    fn resolved(ty: &Type, bound: &HashMap<String, Type>) -> Type {
        let mut ty = ty.clone();
        while let Type::Generic(name) = &ty {
            match bound.get(name) {
                Some(next) => ty = next.clone(),
                None => break,
            }
        }
        ty
    }
    fn occurs(name: &str, ty: &Type, bound: &HashMap<String, Type>) -> bool {
        match resolved(ty, bound) {
            Type::Generic(other) => other == name,
            Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) | Type::Pack(args) => {
                args.iter().any(|arg| occurs(name, arg, bound))
            }
            Type::Slice(ty) | Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } => occurs(name, &ty, bound),
            Type::Fn(params, ret, ..) => params.iter().chain([ret.as_ref()]).any(|ty| occurs(name, ty, bound)),
            _ => false,
        }
    }
    fn unify(a: &Type, b: &Type, bound: &mut HashMap<String, Type>, program: &Program) -> bool {
        let (a, b) = (resolved(a, bound), resolved(b, bound));
        let all = |a: &[Type], b: &[Type], bound: &mut HashMap<String, Type>| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| unify(a, b, bound, program))
        };
        match (&a, &b) {
            (Type::Generic(x), Type::Generic(y)) if x == y => true,
            (Type::Generic(name), other) | (other, Type::Generic(name)) => {
                if occurs(name, other, bound) {
                    return false;
                }
                bound.insert(name.clone(), other.clone());
                true
            }
            (Type::Struct(x, xs), Type::Struct(y, ys)) | (Type::Enum(x, xs), Type::Enum(y, ys)) => {
                same_name(x, y, program) && all(xs, ys, bound)
            }
            (Type::Tuple(xs), Type::Tuple(ys)) | (Type::Array(xs), Type::Array(ys)) => all(xs, ys, bound),
            (Type::Pack(xs), Type::Pack(ys)) => {
                // A pack that ends in `R...` takes any number of dimensions.
                let open = |pack: &[Type]| matches!(pack.last(), Some(Type::Spread(_)));
                let fixed = xs.len().min(ys.len()).saturating_sub(usize::from(open(xs) || open(ys)));
                (open(xs) || open(ys) || xs.len() == ys.len()) && all(&xs[..fixed], &ys[..fixed], bound)
            }
            (Type::Slice(x), Type::Slice(y)) => unify(x, y, bound, program),
            (Type::Borrow { mutable: m, ty: x }, Type::Borrow { mutable: n, ty: y })
            | (Type::RawPointer { mutable: m, ty: x }, Type::RawPointer { mutable: n, ty: y }) => {
                m == n && unify(x, y, bound, program)
            }
            (Type::Fn(xs, x, x_abi, _, x_move), Type::Fn(ys, y, y_abi, _, y_move)) => {
                (x_abi, x_move) == (y_abi, y_move) && all(xs, ys, bound) && unify(x, y, bound, program)
            }
            (Type::Dim(Dim::Const(x)), Type::Dim(Dim::Const(y))) => {
                x == y || x.as_lit().is_none() || y.as_lit().is_none()
            }
            _ => a == b,
        }
    }
    let mut bound = HashMap::new();
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| unify(&renamed(a, "<"), &renamed(b, ">"), &mut bound, program))
}

impl Program {
    /// Records every trait's name, parameters and associated types, which
    /// resolving a bound needs before any signature is.
    pub(crate) fn collect_trait_heads(&mut self, module: &Module, imports: &[(String, &Module)]) {
        self.is_prelude = !imports.iter().any(|(qualifier, _)| qualifier.is_empty());
        for (qualifier, declared) in imports.iter().map(|(q, m)| (Some(q.as_str()), *m)).chain([(None, module)]) {
            for item in &declared.items {
                let Item::Trait(decl) = item else { continue };
                if let Some(qualifier) = qualifier
                    && !decl.is_pub
                {
                    self.private_traits.insert(format!("{qualifier}::{}", decl.name));
                    continue;
                }
                let id = match qualifier {
                    Some("") => decl.name.clone(),
                    Some(qualifier) => canonical_id(&format!("{qualifier}::{}", decl.name)),
                    None if self.is_prelude => decl.name.clone(),
                    None => format!("self::{}", decl.name),
                };
                let head = TraitHead {
                    generics: ast::generic_names(&decl.generics),
                    kinds: param_kinds(&decl.generics),
                    assoc: decl.assoc_types.iter().map(|assoc| assoc.name.clone()).collect(),
                    assoc_bounds: decl
                        .assoc_types
                        .iter()
                        .filter(|assoc| !assoc.bounds.is_empty())
                        .map(|assoc| (assoc.name.clone(), assoc.bounds.clone()))
                        .collect(),
                    qualifier: qualifier.filter(|name| !name.is_empty()).map(str::to_string),
                    known: !id.contains("::") || is_autodiff(declared),
                };
                self.trait_heads.insert(id, head);
            }
        }
    }

    /// The trait `path` names, or `None` when no trait has that name.
    pub(crate) fn trait_id(&self, path: &[String]) -> Option<TraitId> {
        let known = |id: String| self.trait_heads.contains_key(&id).then_some(id);
        if let [name] = path {
            let qualifier = self.import_qualifier.borrow().clone();
            if let Some(qualifier) = &qualifier
                && self.private_traits.contains(&format!("{qualifier}::{name}"))
            {
                return None;
            }
            return match qualifier {
                Some(qualifier) => known(canonical_id(&format!("{qualifier}::{name}"))),
                None => known(format!("self::{name}")),
            }
            .or_else(|| known(name.clone()))
            .or_else(|| {
                // An imported trait is also in scope by its plain name.
                let suffix = format!("::{name}");
                let mut found: Vec<&String> =
                    self.trait_heads.keys().filter(|id| id.ends_with(&suffix) && !id.starts_with("self::")).collect();
                found.sort();
                found.first().map(|id| (*id).clone())
            })
            .or_else(|| BUILTIN_TRAITS.contains(&name.as_str()).then(|| name.clone()));
        }
        known(canonical_id(&path.join("::"))).or_else(|| {
            let last = path.last()?;
            BUILTIN_TRAITS.contains(&last.as_str()).then(|| last.clone())
        })
    }

    /// The bounds of `params`, with their arguments resolved, and those that
    /// their traits put on associated types: `T: Shape` adds what `Shape`
    /// requires of `T::Unit`. A bound that names no trait is left out:
    /// `check_generic_bounds_declared` reports it.
    pub(crate) fn resolve_bounds<'p>(
        &self,
        params: impl IntoIterator<Item = &'p ast::GenericParam>,
        env: &HashMap<String, Type>,
    ) -> Bounds {
        // A name can appear twice: a default method's `where Self: Bound` adds
        // to the bound its block has for `Self`.
        let mut out = Bounds::new();
        for param in params.into_iter().filter(|param| !param.bounds.is_empty()) {
            add_bounds(&mut out, param.name.clone(), self.resolve_bound_list(&param.bounds, env));
        }
        let of_traits: Bounds = out
            .iter()
            .flat_map(|(param, bounds)| bounds.iter().map(move |bound| (param, bound)))
            .flat_map(|(param, bound)| self.assoc_bounds(&Type::Generic(param.clone()), bound))
            .map(|(assoc, bounds)| (assoc.name(), bounds))
            .collect();
        for (name, bounds) in of_traits {
            add_bounds(&mut out, name, bounds);
        }
        out
    }

    fn resolve_bound_list(&self, bounds: &[Ty], env: &HashMap<String, Type>) -> Vec<Bound> {
        let mut quiet = Reporter::new();
        let bounds = bounds.iter().filter_map(|bound| {
            let (path, args): (_, &[Ty]) = match bound {
                Ty::Path(path, _) => (path, &[]),
                Ty::Generic { path, args, .. } => (path, args),
                _ => return None,
            };
            Some(self.resolve_bound(self.trait_id(path)?, args, env, &mut quiet))
        });
        bounds.collect()
    }

    /// What the trait of `bound` requires of its associated types, each as
    /// `ty`'s projection and in the terms of `ty` and the bound's arguments.
    fn assoc_bounds(&self, ty: &Type, bound: &Bound) -> Vec<(Type, Vec<Bound>)> {
        let Some(head) = self.trait_heads.get(&bound.id).filter(|head| !head.assoc_bounds.is_empty()) else {
            return Vec::new();
        };
        let projection = |assoc: &String| Type::Generic(format!("{}::{assoc}", ty.name()));
        let mut env: HashMap<String, Type> = head.generics.iter().cloned().zip(bound.args.iter().cloned()).collect();
        env.insert("Self".to_string(), ty.clone());
        env.extend(head.assoc.iter().map(|assoc| (format!("Self::{assoc}"), projection(assoc))));
        // The names in the bounds are those of the trait's module.
        let outer = self.import_qualifier.replace(head.qualifier.clone());
        let bounds = head
            .assoc_bounds
            .iter()
            .map(|(assoc, bounds)| (projection(assoc), self.resolve_bound_list(bounds, &env)))
            .collect();
        self.import_qualifier.replace(outer);
        bounds
    }

    /// The first associated type of `ty` that lacks what the trait of `bound`
    /// requires of it, with its type and the bound it lacks.
    fn unmet_assoc_bound(
        &self,
        ty: &Type,
        bound: &Bound,
        assoc_type: &dyn Fn(&str) -> Option<Type>,
        scope: &HashMap<String, Vec<Bound>>,
    ) -> Option<(String, Type, Bound)> {
        let head = self.trait_heads.get(&bound.id).filter(|head| !head.assoc_bounds.is_empty())?;
        // `type Next: Node` on a type that is its own `Next`: whether it holds is
        // the question already being answered, so nothing here says it doesn't.
        let question = (ty.clone(), bound.clone());
        if self.proving.borrow().contains(&question) {
            return None;
        }
        self.proving.borrow_mut().push(question);
        let lacking = self.first_lacking(head, ty, bound, assoc_type, scope);
        self.proving.borrow_mut().pop();
        lacking
    }

    fn first_lacking(
        &self,
        head: &TraitHead,
        ty: &Type,
        bound: &Bound,
        assoc_type: &dyn Fn(&str) -> Option<Type>,
        scope: &HashMap<String, Vec<Bound>>,
    ) -> Option<(String, Type, Bound)> {
        let own = Type::Generic("Self".to_string());
        let known = head.assoc.iter().filter_map(|assoc| Some((format!("Self::{assoc}"), assoc_type(assoc)?)));
        let mut substitutions: HashMap<String, Type> = known.collect();
        substitutions.insert("Self".to_string(), ty.clone());
        self.assoc_bounds(&own, bound).into_iter().find_map(|(projection, bounds)| {
            let name = projection.name();
            let found = substitutions.get(&name)?;
            let bounds = bounds.iter().map(|bound| bound.substituted(&substitutions));
            // Each `Next` may be a larger type than the last, without an end.
            let endless = self.proving.borrow().len() > MAX_NESTED_BOUNDS;
            let lacking = bounds.into_iter().find(|bound| endless || self.holds(found, bound, scope, true).is_err())?;
            Some((name.trim_start_matches("Self::").to_string(), found.clone(), lacking))
        })
    }

    fn resolve_bound(&self, id: TraitId, args: &[Ty], env: &HashMap<String, Type>, reporter: &mut Reporter) -> Bound {
        let mut assoc = Vec::new();
        let mut positional = Vec::new();
        for arg in args {
            match arg {
                // `Self::Item` in a bound is the bounded type's.
                Ty::AssocBinding(name, ty, _) => assoc.push((name.clone(), self.ty_from_ast(ty, env, reporter))),
                other => positional.push(other),
            }
        }
        let args = self.trait_args(&id, positional, env, reporter);
        Bound { id, args, assoc }
    }

    /// The arguments written for the parameters of the trait `id`.
    fn trait_args<'t>(
        &self,
        id: &str,
        args: impl IntoIterator<Item = &'t Ty>,
        env: &HashMap<String, Type>,
        reporter: &mut Reporter,
    ) -> Vec<Type> {
        let kinds = self.trait_heads.get(id).map_or(&[][..], |head| &head.kinds);
        let kinds = kinds.iter().copied().chain(std::iter::repeat(ParamKind::Type));
        let args = args.into_iter().zip(kinds);
        args.map(|(arg, kind)| self.generic_arg_from_ast(trait_name(id), kind, arg, env, false, reporter)).collect()
    }

    /// Reports each bound in `params` that names no trait, gives one the wrong
    /// arguments, or fixes an associated type it does not have.
    pub(crate) fn check_bounds_declared<'t>(
        &self,
        bounds: impl IntoIterator<Item = &'t Vec<Ty>>,
        env: &HashMap<String, Type>,
        reporter: &mut Reporter,
    ) {
        for bounds in bounds {
            for bound in bounds {
                let (path, args, span): (_, &[Ty], _) = match bound {
                    Ty::Path(path, span) => (path, &[], *span),
                    Ty::Generic { path, args, span } => (path, args, *span),
                    _ => continue,
                };
                let name = path.last().map_or("", String::as_str);
                let Some(id) = self.trait_id(path) else {
                    reporter.push(Diagnostic::error("PACO-E0349", span, format!("`{name}` is not a trait")));
                    continue;
                };
                let Some(head) = self.trait_heads.get(&id) else { continue };
                let positional = args.iter().filter(|arg| !matches!(arg, Ty::AssocBinding(..))).count();
                self.check_generic_arity(name, head.generics.len(), positional, span, reporter);
                self.resolve_bound(id, args, env, reporter);
                for arg in args {
                    if let Ty::AssocBinding(assoc, _, span) = arg
                        && !head.assoc.contains(assoc)
                    {
                        reporter.push(Diagnostic::error(
                            "PACO-E0349",
                            *span,
                            format!("`{name}` has no associated type `{assoc}`"),
                        ));
                    }
                }
            }
        }
    }

    pub(crate) fn trait_info(&self, id: &str) -> Option<&TraitInfo> {
        self.trait_infos.get(id)
    }

    /// `P::Name` for each associated type the bounds of a parameter give it:
    /// what the bound fixes it to, or what the type bound to the parameter
    /// has. A projection of a type this can't see is left out.
    pub(crate) fn projections(
        &self,
        bounds: &[(String, Vec<Bound>)],
        substitutions: &HashMap<String, Type>,
        context: Option<&FunctionContext<'_>>,
    ) -> Vec<(String, Type)> {
        let mut out = Vec::new();
        for (param, bounds) in bounds {
            for bound in bounds {
                let Some(head) = self.trait_heads.get(&bound.id) else { continue };
                for assoc in &head.assoc {
                    let name = format!("{param}::{assoc}");
                    let fixed = bound.assoc.iter().find(|(fixed, _)| fixed == assoc).map(|(_, ty)| ty.clone());
                    let ty = match (fixed, substitutions.get(param)) {
                        (Some(fixed), _) => Some(substitute_once(&fixed, substitutions)),
                        (None, None) => Some(Type::Generic(name.clone())),
                        (None, Some(ty)) => self.assoc_type(ty, &bound.substituted(substitutions), assoc, context),
                    };
                    if let Some(ty) = ty {
                        out.push((name, ty));
                    }
                }
            }
        }
        out
    }

    /// The projections `bounds` leaves to each instance: those no bound fixes.
    pub(crate) fn open_projections(&self, bounds: &[(String, Vec<Bound>)]) -> Vec<Projection> {
        let open = bounds.iter().flat_map(|(param, bounds)| bounds.iter().map(move |bound| (param, bound)));
        let open = open.flat_map(|(param, bound)| {
            let fixed = |name: &str| bound.assoc.iter().any(|(fixed, _)| fixed == name);
            self.bound_projections(param, bound).into_iter().filter(move |projection| !fixed(&projection.name))
        });
        open.collect()
    }

    /// Every `P::Name` that `bounds` lets a declaration write.
    pub(crate) fn named_projections(&self, bounds: &[(String, Vec<Bound>)]) -> Vec<Projection> {
        let all = bounds.iter().flat_map(|(param, bounds)| bounds.iter().map(move |bound| (param, bound)));
        all.flat_map(|(param, bound)| self.bound_projections(param, bound)).collect()
    }

    fn bound_projections(&self, param: &str, bound: &Bound) -> Vec<Projection> {
        let assoc = self.trait_heads.get(&bound.id).into_iter().flat_map(|head| &head.assoc);
        let of_bound = assoc.map(|name| Projection {
            param: param.to_string(),
            trait_id: bound.id.clone(),
            args: bound.args.clone(),
            name: name.clone(),
        });
        of_bound.collect()
    }

    /// Every `P::Name` that the fields of the struct or enum `name` can write.
    fn type_projections(&self, name: &str) -> Vec<Projection> {
        self.type_bounds.get(name).map_or_else(Vec::new, |bounds| self.named_projections(bounds))
    }

    /// Those of each struct and enum this module declares.
    pub(crate) fn own_type_projections(&self) -> Vec<(String, Vec<Projection>)> {
        let own = self.type_bounds.keys().filter(|name| self.own_types.contains(*name));
        let projections = own.map(|name| (name.clone(), self.type_projections(name)));
        projections.filter(|(_, projections)| !projections.is_empty()).collect()
    }

    /// `module`'s own qualified blocks.
    pub(crate) fn own_impls<'a>(&self, module: &'a Module) -> Vec<ImplBlock<'a>> {
        let blocks = module.items.iter().filter_map(|item| {
            let Item::Methods(block) = item else { return None };
            let info = self.impls.iter().chain(&self.defaults).find(|info| info.block == block.node())?;
            Some(ImplBlock {
                trait_id: info.trait_id.clone(),
                known: info.known,
                target: info.target.clone(),
                args: info.args.clone(),
                block,
            })
        });
        blocks.collect()
    }

    /// The methods this module gives its own types outside qualified blocks,
    /// each with the type it is declared on.
    pub(crate) fn own_methods(&self) -> Vec<(Type, String)> {
        let own = self.templates.iter().filter(|((owner, method), _)| {
            (self.is_prelude || self.own_types.contains(owner))
                && ast::base_method_name(method) == method
                && self.uncounted.get(&(owner.clone(), method.clone())).is_none_or(|reason| *reason == NOT_PUB)
        });
        own.map(|((_, method), target)| (target.clone(), method.clone())).collect()
    }

    /// The associated types every type in scope has for each trait in scope,
    /// where this module declares one of the two.
    pub(crate) fn assoc_entries(&self) -> Vec<AssocEntry> {
        let mut entries = Vec::new();
        for info in &self.impls {
            let Some(head) = self.trait_heads.get(&info.trait_id) else { continue };
            for name in &head.assoc {
                if let Some(ty) = self.impl_assoc(info, &info.target, name, &HashMap::new()) {
                    entries.push(AssocEntry {
                        trait_id: info.trait_id.clone(),
                        target: info.target.clone(),
                        args: info.args.clone(),
                        name: name.clone(),
                        ty,
                        projections: self.named_projections(&info.bounds),
                    });
                }
            }
        }
        let structs = self.structs.iter().map(|(name, info)| (name, &info.generics, false));
        let enums = self.enums.iter().map(|(name, info)| (name, &info.generics, true));
        for (type_name, generics, is_enum) in structs.chain(enums) {
            let args = generics.iter().cloned().map(Type::Generic).collect();
            let ty = if is_enum { Type::Enum(type_name.clone(), args) } else { Type::Struct(type_name.clone(), args) };
            for (id, head) in &self.trait_heads {
                let is_own = self.own_types.contains(type_name) || id.starts_with("self::") || self.is_prelude;
                if !is_own || !head.generics.is_empty() || self.impl_for(&ty, id, &[]).is_some() {
                    continue;
                }
                let bound = Bound { id: id.clone(), args: Vec::new(), assoc: Vec::new() };
                for name in &head.assoc {
                    if let Some(assoc) = self.assoc_type_in(&ty, &bound, name, None) {
                        entries.push(AssocEntry {
                            trait_id: id.clone(),
                            target: ty.clone(),
                            args: Vec::new(),
                            name: name.clone(),
                            ty: assoc,
                            projections: self.type_projections(type_name),
                        });
                    }
                }
            }
        }
        entries
    }

    /// Adds to `substitutions` each `P::Name` whose parameter a call has fixed,
    /// and the parameters a bound's `Name = Type` fixes with it. Returns the
    /// projections an earlier argument gave another type.
    pub(crate) fn solve_projections(
        &self,
        bounds: &[(String, Vec<Bound>)],
        substitutions: &mut HashMap<String, Type>,
        context: &FunctionContext<'_>,
    ) -> Vec<(String, Type, Type)> {
        let mut conflicts: Vec<(String, Type, Type)> = Vec::new();
        for (param, bounds) in bounds {
            let ty = match substitutions.get(param) {
                Some(Type::Generic(own))
                    if own.contains('#') || (own == param && !context.bounds.contains_key(param)) =>
                {
                    continue;
                }
                Some(ty) => ty.clone(),
                None => continue,
            };
            for declared in bounds {
                let Some(head) = self.trait_heads.get(&declared.id) else { continue };
                for assoc in &head.assoc {
                    let bound = declared.substituted(substitutions);
                    let Some(actual) = self.assoc_type(&ty, &bound, assoc, Some(context)) else { continue };
                    if let Some((_, fixed)) = declared.assoc.iter().find(|(name, _)| name == assoc) {
                        super::unify_type(fixed, &actual, substitutions);
                        super::take_unproved();
                    }
                    let name = format!("{param}::{assoc}");
                    match substitutions.get(&name) {
                        Some(found) if super::is_bound(&name, found) && !same_type(found, &actual, self) => {
                            if !conflicts.iter().any(|(other, ..)| *other == name) {
                                conflicts.push((name, actual, found.clone()));
                            }
                        }
                        _ => {
                            substitutions.insert(name, actual);
                        }
                    }
                }
            }
        }
        conflicts
    }

    /// The trait bounds `ty` when it is written where a type may be, as in
    /// `Trait<Args>::method(value)`; `None` when it names a type.
    pub(crate) fn trait_path(
        &self,
        ty: &Ty,
        generics: &HashMap<String, Type>,
        reporter: &mut Reporter,
    ) -> Option<Bound> {
        let (path, args, span): (_, &[Ty], _) = match ty {
            Ty::Path(path, span) => (path, &[], *span),
            Ty::Generic { path, args, span } => (path, args, *span),
            _ => return None,
        };
        let key = self.resolve_type_key(path);
        if generics.contains_key(&path[0]) || self.structs.contains_key(&key) || self.enums.contains_key(&key) {
            return None;
        }
        let id = self.trait_id(path)?;
        let expected = self.trait_heads.get(&id).map_or(0, |head| head.generics.len());
        self.check_generic_arity(trait_name(&id), expected, args.len(), span, reporter);
        let args = self.trait_args(&id, args, generics, reporter);
        Some(Bound { id, args, assoc: Vec::new() })
    }

    /// Each bound of the parameter `name` whose trait declares `method`, with
    /// the method's signature for `name`.
    pub(crate) fn bound_members(
        &self,
        name: &str,
        bounds: &[Bound],
        method: &str,
        has_receiver: bool,
        context: &FunctionContext<'_>,
    ) -> Vec<(Bound, FunctionSig)> {
        let found = bounds.iter().filter_map(|bound| {
            let signature = self.bound_signature(name, bound, method, context)?;
            (signature.receiver.is_some() == has_receiver).then(|| (bound.clone(), signature))
        });
        found.collect()
    }

    pub(crate) fn bound_signature(
        &self,
        name: &str,
        bound: &Bound,
        method: &str,
        context: &FunctionContext<'_>,
    ) -> Option<FunctionSig> {
        let ty = Type::Generic(name.to_string());
        let assoc = |assoc: &str| self.assoc_type(&ty, bound, assoc, Some(context));
        self.wanted(self.trait_info(&bound.id)?, method, &ty, &bound.args, &assoc)
    }

    /// The key of `method` in the qualified block that makes `ty` satisfy
    /// `bound`, if one does.
    pub(crate) fn impl_method(&self, ty: &Type, bound: &Bound, method: &str) -> Option<String> {
        self.impl_for(ty, &bound.id, &bound.args)?.0.methods.get(method).cloned()
    }

    /// Records a qualified block of `module`, unless it overlaps one already
    /// recorded.
    pub(crate) fn collect_impl(&mut self, block: &MethodsBlock, own: bool, reporter: &mut Reporter) {
        let Some(info) = self.impl_header(block, own, reporter) else { return };
        self.collect_impl_methods(block, &info, reporter);
        if paco_syntax::defaults::is_default_block(block) {
            self.defaults.push(info);
        } else {
            self.impls.push(info);
        }
    }

    /// Records the signature of each method of `block`, whose header is `info`.
    pub(crate) fn collect_impl_methods(&mut self, block: &MethodsBlock, info: &ImplInfo, reporter: &mut Reporter) {
        let ImplInfo { target, assoc, .. } = info;
        let type_name = if paco_syntax::defaults::is_default_block(block) {
            default_owner(&info.trait_id)
        } else {
            target_type_name(target).expect("`impl_header` accepted the target")
        };
        for method in &block.methods {
            let key = format!("{type_name}::{}", method.name);
            let bounds = self.record_bounds(key, &block.generics, method, Some(target), assoc);
            let signature = self.function_sig(method, Some(target.clone()), &block.generics, &bounds, assoc, reporter);
            self.templates.insert((type_name.clone(), method.name.clone()), target.clone());
            self.record_block_params(&type_name, method, &block.generics);
            if ast::base_method_name(&method.name) == method.name {
                let reason = "is of a qualified block, not the type's own";
                self.uncounted.insert((type_name.clone(), method.name.clone()), reason);
            }
            self.insert_attached_signature(&type_name, method, signature, reporter);
        }
        if !paco_syntax::defaults::is_default_block(block) {
            // Once every signature is known: one of them may be what says an
            // associated type that the block leaves out.
            for method in &block.methods {
                self.require_of_self(format!("{type_name}::{}", method.name), info, method);
            }
        }
    }

    /// A call of a trait's method is held to its `where Self: Bound`, whether
    /// or not the block that defines it repeats it.
    fn require_of_self(&mut self, key: String, info: &ImplInfo, method: &FnDecl) {
        let name = ast::base_method_name(&method.name);
        let Some(declared) = self.trait_info(&info.trait_id) else { return };
        let Some(bounds) = declared.method_bounds.get(name) else { return };
        let assoc = |assoc: &str| self.impl_assoc(info, &info.target, assoc, &HashMap::new());
        let mut env = declared.environment(&info.target, &info.args, &assoc);
        // The block may give the method's type parameters other names.
        if let Some(wanted) = declared.method_sigs.get(name) {
            let is_param = |name: &&String| *name != "Self" && !name.contains("::");
            let own = ast::generic_names(&method.generics);
            let pairs: HashMap<&String, &String> =
                wanted.generics.iter().filter(is_param).zip(own.iter().filter(is_param)).collect();
            env.extend(pairs.iter().map(|(&wanted, &own)| (wanted.clone(), Type::Generic(own.clone()))));
            // Their associated types (`T::Item`) follow the new names too.
            let mut named = Vec::new();
            for bound in bounds.iter().flat_map(|(_, bounds)| bounds) {
                let types = bound.args.iter().chain(bound.assoc.iter().map(|(_, ty)| ty));
                types.for_each(|ty| crate::foreign_generics(ty, &HashMap::new(), &mut named));
            }
            env.extend(named.into_iter().filter_map(|projection| {
                let (param, rest) = projection.split_once("::")?;
                let own = pairs.get(&param.to_string())?;
                let renamed = Type::Generic(format!("{own}::{rest}"));
                Some((projection.clone(), renamed))
            }));
        }
        let of_self: Vec<Bound> = bounds
            .iter()
            .filter(|(param, _)| param == "Self")
            .flat_map(|(_, bounds)| bounds.iter().map(|bound| bound.substituted(&env)))
            .collect();
        if !of_self.is_empty() {
            add_bounds(self.bounds.entry(key).or_default(), "Self".to_string(), of_self);
        }
    }

    /// What the header of a qualified block says, or `None` when it is not
    /// valid or overlaps a block already recorded.
    pub(crate) fn impl_header(&self, block: &MethodsBlock, own: bool, reporter: &mut Reporter) -> Option<ImplInfo> {
        let trait_ref = block.trait_ref.as_ref()?;
        let mut env = self.params_env(&block.generics);
        let target = self.ty_from_ast(&block.target, &env, reporter);
        let is_default = paco_syntax::defaults::is_default_block(block);
        if target_type_name(&target).is_none() && !is_default {
            if own && matches!(target, Type::Borrow { .. }) {
                let message = format!("`methods {}` cannot implement a trait", target.name());
                reporter.push(
                    Diagnostic::error("PACO-E0368", ty_span(&block.target), message)
                        .with_note("a block names a type, not a borrow of it: a `&T` already has the methods of `T`"),
                );
            } else if target != Type::Error {
                reporter.push(Diagnostic::error(
                    "PACO-E0310",
                    ty_span(&block.target),
                    "methods block target must be a known nominal type",
                ));
            }
            return None;
        }
        self.declare_self(&mut env, &block.generics, target.clone(), &block.assoc_types);
        let (path, args, span): (_, &[Ty], _) = match trait_ref {
            Ty::Path(path, span) => (path, &[], *span),
            Ty::Generic { path, args, span } => (path, args, *span),
            other => {
                reporter.push(Diagnostic::error("PACO-E0349", ty_span(other), "expected a trait after `:`"));
                return None;
            }
        };
        let Some(trait_id) = self.trait_id(path) else {
            // Another module's private trait is nothing this one can use.
            if own {
                reporter.push(Diagnostic::error("PACO-E0349", span, format!("`{}` is not a trait", path.join("::"))));
            }
            return None;
        };
        let args = self.trait_args(&trait_id, args, &env, reporter);
        let head = self.trait_heads.get(&trait_id).cloned().unwrap_or_default();
        let known = head.known || is_native(&trait_id);
        if own {
            self.check_generic_arity(trait_name(&trait_id), head.generics.len(), args.len(), span, reporter);
        }
        if args.len() != head.generics.len() || args.contains(&Type::Error) {
            return None;
        }
        let bounds = self.resolve_bounds(&block.generics, &env);
        let mut assoc = Vec::new();
        for decl in &block.assoc_types {
            if let Some(ty) = &decl.default {
                let ty = self.ty_from_ast(ty, &env, reporter);
                assoc.push((decl.name.clone(), ty));
            }
        }
        let methods = block
            .methods
            .iter()
            .map(|method| (ast::base_method_name(&method.name).to_string(), method.name.clone()))
            .collect();
        let info =
            ImplInfo { trait_id, known, target, args, assoc, methods, bounds, span: block.span, block: block.node() };
        let clash = self
            .impls
            .iter()
            .filter(|_| !is_default)
            .find(|other| other.trait_id == info.trait_id && overlap(&other.header(), &info.header(), self));
        if let Some(clash) = clash {
            if own {
                reporter.push(
                    Diagnostic::error(
                        "PACO-E0368",
                        info.span,
                        format!("`{}` overlaps `{}`", info.text(), clash.text()),
                    )
                    .with_secondary(clash.span, "the other block")
                    .with_note("both would apply to one type, and neither is preferred"),
                );
            }
            return None;
        }
        Some(info)
    }

    /// Whether `block` was recorded; one that overlaps another is not, and its
    /// methods are not checked.
    pub(crate) fn is_collected(&self, block: &MethodsBlock) -> bool {
        self.impls.iter().chain(&self.defaults).any(|info| info.block == block.node())
    }

    /// Checks the qualified blocks `module` writes: where they are, that the
    /// type did not satisfy the trait already, and what they define.
    pub(crate) fn check_impls(&self, module: &Module, reporter: &mut Reporter) {
        for item in &module.items {
            let Item::Methods(block) = item else { continue };
            let Some(info) = self.impls.iter().find(|info| info.block == block.node()) else { continue };
            if !self.check_impl_home(info, reporter) {
                continue;
            }
            let name = trait_name(&info.trait_id);
            let ty = info.target.name();
            let context = self.block_context(&info.bounds);
            let bound = info.bound();
            let already = if PROPERTIES.contains(&info.trait_id.as_str()) {
                Some(format!("`{name}` is a property the compiler computes from the type, not a set of methods"))
            } else if info.trait_id == "Iter" && self.is_lending_block(info) {
                Some(LENDING_NOTE.to_string())
            } else if self.holds(&info.target, &bound, &context, false).is_ok() {
                Some(format!("`{ty}` satisfies `{name}` without the block"))
            } else {
                None
            };
            if let Some(note) = already {
                reporter.push(
                    Diagnostic::error("PACO-E0368", info.span, format!("`{}` cannot be written", info.text()))
                        .with_note(note),
                );
                continue;
            }
            self.check_impl_members(block, info, reporter);
        }
    }

    /// Whether this module declares the type or the trait of `info`, and an
    /// error when it declares neither.
    pub(crate) fn check_impl_home(&self, info: &ImplInfo, reporter: &mut Reporter) -> bool {
        let is_own_type = match &info.target {
            Type::Struct(name, _) | Type::Enum(name, _) => self.own_types.contains(name),
            _ => self.is_prelude,
        };
        let is_own = is_own_type || info.trait_id.starts_with("self::") || self.is_prelude;
        if !is_own {
            let (ty, name) = (info.target.name(), trait_name(&info.trait_id));
            reporter.push(
                Diagnostic::error(
                    "PACO-E0367",
                    info.span,
                    format!("neither `{ty}` nor `{name}` is declared in this module"),
                )
                .with_note("a `methods T: Trait` block belongs in the module of the type or of the trait, so two modules can't disagree"),
            );
        }
        is_own
    }

    pub(crate) fn check_impl_members(&self, block: &MethodsBlock, info: &ImplInfo, reporter: &mut Reporter) {
        let Some(declared) = self.trait_info(&info.trait_id) else { return };
        let name = trait_name(&info.trait_id);
        let mut fail = |span: Span, message: String| reporter.push(Diagnostic::error("PACO-E0340", span, message));
        let header = format!("`{}`", info.text());
        for assoc in &block.assoc_types {
            if !declared.assoc_types.contains(&assoc.name) {
                fail(assoc.span, format!("{header}: `{name}` has no associated type `{}`", assoc.name));
            }
        }
        for method in &block.methods {
            let method_name = ast::base_method_name(&method.name);
            if !declared.methods.contains(method_name) {
                fail(method.span, format!("{header}: `{name}` has no method `{method_name}`"));
            }
        }
        let missing: Vec<String> = declared
            .method_order
            .iter()
            .filter(|method| declared.required.contains(*method) && !info.methods.contains_key(*method))
            .map(|method| format!("`fn {method}`"))
            .collect();
        if !missing.is_empty() {
            fail(block.span, format!("{header} does not define {}", missing.join(", ")));
            return;
        }
        let mut missing: Vec<&String> = declared
            .assoc_types
            .iter()
            .filter(|assoc| self.impl_assoc(info, &info.target, assoc, &HashMap::new()).is_none())
            .collect();
        missing.sort();
        if let Some(assoc) = missing.first() {
            fail(block.span, format!("{header} does not define `type {assoc}`"));
            return;
        }
        let assoc = |assoc: &str| self.impl_assoc(info, &info.target, assoc, &HashMap::new());
        let scope = self.block_context(&info.bounds);
        if let Some((assoc, found, lacking)) = self.unmet_assoc_bound(&info.target, &info.bound(), &assoc, &scope) {
            let span = block.assoc_types.iter().find(|decl| decl.name == assoc).map_or(block.span, |decl| decl.span);
            let (found, lacking) = (found.name(), lacking.text());
            fail(span, format!("{header}: `{name}` requires `{assoc}: {lacking}`, and `{found}` does not satisfy it"));
        }
        for method in &block.methods {
            let method_name = ast::base_method_name(&method.name);
            let Some(own) = self.signature_of(&info.target, &method.name) else { continue };
            let Some(wanted) = self.wanted(declared, method_name, &info.target, &info.args, &assoc) else { continue };
            if !self.signatures_agree(own, &HashMap::new(), &wanted) {
                fail(
                    method.span,
                    format!(
                        "{header}: `{method_name}` is `{}`, but `{name}` declares `{}`",
                        signature_text(own),
                        signature_text(&wanted)
                    ),
                );
            }
        }
    }

    /// What the trait of `info` asks of each method of `block`, by its name.
    pub(crate) fn wanted_texts(&self, block: &MethodsBlock, info: &ImplInfo) -> Vec<(String, String)> {
        let Some(declared) = self.trait_info(&info.trait_id) else { return Vec::new() };
        let assoc = |assoc: &str| self.impl_assoc(info, &info.target, assoc, &HashMap::new());
        let methods = block.methods.iter().filter_map(|method| {
            let name = ast::base_method_name(&method.name);
            let wanted = self.wanted(declared, name, &info.target, &info.args, &assoc)?;
            Some((name.to_string(), signature_text(&wanted)))
        });
        methods.collect()
    }

    /// Whether the `next` of an `Iter` block lends from the iterator.
    fn is_lending_block(&self, info: &ImplInfo) -> bool {
        matches!(&info.target, Type::Struct(name, _) | Type::Enum(name, _) if !self.detached.contains(name))
    }

    /// The scope a block's header is read in: only its parameters' bounds.
    fn block_context(&self, bounds: &Bounds) -> HashMap<String, Vec<Bound>> {
        bounds.iter().cloned().collect()
    }

    fn signature_of(&self, ty: &Type, method: &str) -> Option<&FunctionSig> {
        let key = (target_type_name(ty)?, method.to_string());
        self.methods.get(&key).or_else(|| self.associated.get(&key))
    }

    /// The signature `trait` declares for `method`, as `ty` must have it.
    fn wanted(
        &self,
        declared: &TraitInfo,
        method: &str,
        ty: &Type,
        args: &[Type],
        assoc: &dyn Fn(&str) -> Option<Type>,
    ) -> Option<FunctionSig> {
        let signature = declared.method_sigs.get(method)?;
        Some(substituted_signature(signature, &declared.environment(ty, args, assoc)))
    }

    /// Whether `own`, on the instance `bound` gives its owner, is `wanted`.
    fn signatures_agree(&self, own: &FunctionSig, bound: &HashMap<String, Type>, wanted: &FunctionSig) -> bool {
        if own.generics.len() != wanted.generics.len()
            || own.receiver != wanted.receiver
            || own.requires_unsafe != wanted.requires_unsafe
            || own.requires_comptime
        {
            return false;
        }
        let mut substitutions = bound.clone();
        for (own, wanted) in own.generics.iter().zip(&wanted.generics) {
            substitutions.insert(own.clone(), Type::Generic(wanted.clone()));
        }
        let own = substituted_signature(own, &substitutions);
        own.params.len() == wanted.params.len()
            && own.params.iter().zip(&wanted.params).all(|(own, wanted)| same_type(own, wanted, self))
            && same_type(&own.return_ty, &wanted.return_ty, self)
    }

    /// The parameters of the block or type that declares `method`, as `ty`
    /// binds them; `None` when the method is not on this instance.
    fn owner_bindings(&self, type_name: &str, ty: &Type, method: &str) -> Option<HashMap<String, Type>> {
        let mut bound = HashMap::new();
        let key = (type_name.to_string(), method.to_string());
        // A built-in method (`Rc::clone`) has no block, only the type of its receiver.
        let receiver = || self.methods.get(&key).and_then(|signature| signature.body_params.first());
        let template = self.templates.get(&key).or_else(receiver);
        template.is_none_or(|template| match_template(template, ty, &mut bound, self)).then_some(bound)
    }

    /// Whether `ty`, parts of which may not be known yet, can be the instance
    /// that the block declaring the method is for, as `methods Box<string>` is.
    pub(crate) fn is_on_instance(&self, method: &(String, String), ty: &Type) -> bool {
        let Some(template) = self.templates.get(method) else { return true };
        // A block for every instance takes `Box<dyn Shape>` too, whose methods
        // that need the size of the value are reported on their own.
        let args = super::nominal_generic_args(template);
        let any = |(index, arg): (usize, &Type)| matches!(arg, Type::Generic(_)) && !args[..index].contains(arg);
        if args.iter().enumerate().all(any) {
            return true;
        }
        let mut open = Vec::new();
        super::unbound_generics(ty, &HashMap::new(), self, &mut open);
        let open =
            open.into_iter().filter(|name| is_open_var(name) || name.contains('#')).map(|name| (name, Type::Unknown));
        let ty = super::named::subsume_dyn(template, substitute_generics(ty, &open.collect()), self);
        match_template(template, &ty, &mut HashMap::new(), self)
    }

    /// The qualified blocks for `trait_id` that apply to `ty`, with the
    /// bindings of each block's parameters.
    fn impls_for<'p>(&'p self, ty: &Type, trait_id: &str) -> Vec<(&'p ImplInfo, HashMap<String, Type>)> {
        let mut found = Vec::new();
        for info in self.impls.iter().filter(|info| info.trait_id == trait_id) {
            let mut bound = HashMap::new();
            if match_template(&info.target, ty, &mut bound, self) {
                found.push((info, bound));
            }
        }
        found
    }

    /// The block that makes `ty` satisfy `Trait<args>`.
    pub(crate) fn impl_for(
        &self,
        ty: &Type,
        trait_id: &str,
        args: &[Type],
    ) -> Option<(&ImplInfo, HashMap<String, Type>)> {
        self.impls_for(ty, trait_id).into_iter().find_map(|(info, mut bound)| {
            let matches = info.args.len() == args.len()
                && info.args.iter().zip(args).all(|(template, arg)| match_template(template, arg, &mut bound, self));
            matches.then_some((info, bound))
        })
    }

    fn impl_assoc(&self, info: &ImplInfo, ty: &Type, name: &str, bound: &HashMap<String, Type>) -> Option<Type> {
        if let Some((_, assoc)) = info.assoc.iter().find(|(assoc, _)| assoc == name) {
            return Some(substitute_once(assoc, bound));
        }
        let declared = self.trait_info(&info.trait_id)?;
        let method = declared.infers(name)?;
        let own = self.signature_of(ty, info.methods.get(method)?)?;
        self.inferred_assoc(declared, method, name, ty, &info.args, own, bound)
    }

    /// The associated type `name` that makes the trait's signature of
    /// `method` the one `own` has.
    #[allow(clippy::too_many_arguments)]
    fn inferred_assoc(
        &self,
        declared: &TraitInfo,
        method: &str,
        name: &str,
        ty: &Type,
        args: &[Type],
        own: &FunctionSig,
        bound: &HashMap<String, Type>,
    ) -> Option<Type> {
        let template = self.wanted(declared, method, ty, args, &|_| None)?;
        let own = substituted_signature(own, bound);
        let key = format!("Self::{name}");
        let mut found = HashMap::new();
        let pairs = template.params.iter().zip(&own.params).chain([(&template.return_ty, &own.return_ty)]);
        pairs.for_each(|(template, own)| find_binding(template, own, &key, &mut found));
        found.remove(&key)
    }

    /// `ty`'s associated type `name` for the trait `bound` names.
    pub(crate) fn assoc_type(
        &self,
        ty: &Type,
        bound: &Bound,
        name: &str,
        context: Option<&FunctionContext<'_>>,
    ) -> Option<Type> {
        let scope = context.map(|context| &context.bounds);
        self.assoc_type_in(ty, bound, name, scope)
    }

    fn assoc_type_in(
        &self,
        ty: &Type,
        bound: &Bound,
        name: &str,
        scope: Option<&HashMap<String, Vec<Bound>>>,
    ) -> Option<Type> {
        match ty {
            Type::Error | Type::Unknown => return Some(Type::Error),
            Type::Generic(param) => {
                let bounds = scope.and_then(|scope| scope.get(param));
                let fixed = bounds
                    .into_iter()
                    .flatten()
                    .filter(|own| own.id == bound.id)
                    .find_map(|own| own.assoc.iter().find(|(assoc, _)| assoc == name).map(|(_, ty)| ty.clone()));
                return Some(fixed.unwrap_or_else(|| Type::Generic(format!("{param}::{name}"))));
            }
            Type::Borrow { mutable: true, ty } if bound.id == "Iter" => {
                return self.assoc_type_in(ty, bound, name, scope);
            }
            Type::Float(_) if is_differentiable(&bound.id) => return Some(ty.clone()),
            Type::Tuple(items) if is_differentiable(&bound.id) => {
                let items = items.iter().map(|item| self.assoc_type_in(item, bound, name, scope));
                return items.collect::<Option<_>>().map(Type::Tuple);
            }
            _ => {}
        }
        if let Some((info, mut bindings)) = self.impl_for(ty, &bound.id, &bound.args) {
            self.bind_projections(&info.bounds, &mut bindings, scope);
            return self.impl_assoc(info, ty, name, &bindings);
        }
        if let Some(declared) = self.declared_assoc(ty, name) {
            return Some(instantiate_ty(declared, ty, self, &mut Reporter::new()));
        }
        let declared = self.trait_info(&bound.id)?;
        let method = declared.infers(name)?;
        let type_name = target_type_name(ty)?;
        let mut bindings = self.owner_bindings(&type_name, ty, method)?;
        if let Some(bounds) = self.bounds.get(&format!("{type_name}::{method}")) {
            self.bind_projections(bounds, &mut bindings, scope);
        }
        self.inferred_assoc(declared, method, name, ty, &bound.args, self.signature_of(ty, method)?, &bindings)
    }

    /// Adds to `bindings`, what a declaration's parameters stand for, the
    /// `P::Name` its `bounds` let it name.
    pub(crate) fn bind_projections(
        &self,
        bounds: &[(String, Vec<Bound>)],
        bindings: &mut HashMap<String, Type>,
        scope: Option<&HashMap<String, Vec<Bound>>>,
    ) {
        for (param, bounds) in bounds {
            let Some(ty) = bindings.get(param).cloned() else { continue };
            for bound in bounds {
                let assoc = self.trait_heads.get(&bound.id).into_iter().flat_map(|head| &head.assoc);
                for name in assoc {
                    if let Some(found) = self.assoc_type_in(&ty, &bound.substituted(bindings), name, scope) {
                        bindings.insert(format!("{param}::{name}"), found);
                    }
                }
            }
        }
    }

    /// `ty`'s associated type `name` for the trait called `trait_name`: what
    /// the type's block for it gives, or else its own declaration.
    pub(crate) fn named_assoc(&self, ty: &Type, trait_name: &str, name: &str) -> Option<Type> {
        if let Some((info, bindings)) = self.named_impl(ty, trait_name) {
            return self.impl_assoc(info, ty, name, &bindings);
        }
        self.declared_assoc(ty, name).map(|declared| instantiate_ty(declared, ty, self, &mut Reporter::new()))
    }

    /// `ty`'s block for the prelude's or `stdlib::autodiff`'s trait `name`.
    pub(crate) fn named_impl(&self, ty: &Type, name: &str) -> Option<(&ImplInfo, HashMap<String, Type>)> {
        self.impls.iter().filter(|info| info.known && trait_name(&info.trait_id) == name).find_map(|info| {
            let mut bound = HashMap::new();
            match_template(&info.target, ty, &mut bound, self).then_some((info, bound))
        })
    }

    /// The `type Name = ..` member of `ty`'s own declaration.
    fn declared_assoc(&self, ty: &Type, name: &str) -> Option<&Ty> {
        let (Type::Struct(type_name, _) | Type::Enum(type_name, _)) = ty else { return None };
        let members = self
            .structs
            .get(type_name)
            .map(|info| &info.assoc)
            .or_else(|| self.enums.get(type_name).map(|info| &info.assoc))?;
        members.iter().find(|(assoc, _)| assoc == name).map(|(_, ty)| ty)
    }

    /// Whether `ty` satisfies the trait `id`, or why not, where its parameters
    /// have the bounds `scope` gives them.
    pub(crate) fn unmet_among(&self, ty: &Type, id: &str, scope: &Bounds) -> Result<(), Unmet> {
        let mut bounds: HashMap<String, Vec<Bound>> = HashMap::new();
        for (param, more) in scope {
            bounds.entry(param.clone()).or_default().extend(more.iter().cloned());
        }
        self.holds(ty, &Bound::plain(id), &bounds, true)
    }

    /// Whether the trait `id` has a method its types must define called `name`.
    pub(crate) fn requires_method(&self, id: &str, name: &str) -> bool {
        self.trait_info(id).is_some_and(|info| info.required.contains(name))
    }

    /// Whether `ty` satisfies `bound`, or why not.
    pub(crate) fn unmet(&self, ty: &Type, bound: &Bound, context: Option<&FunctionContext<'_>>) -> Result<(), Unmet> {
        let empty = HashMap::new();
        // Without a scope the parameters in `ty` are some other item's, whose
        // own check already decided what they satisfy.
        let scope = context.map_or(&empty, |context| &context.bounds);
        if context.is_none() && mentions_param(ty) {
            return Ok(());
        }
        self.holds(ty, bound, scope, true)
    }

    fn holds(
        &self,
        ty: &Type,
        bound: &Bound,
        scope: &HashMap<String, Vec<Bound>>,
        with_impls: bool,
    ) -> Result<(), Unmet> {
        if matches!(ty, Type::Error | Type::Unknown | Type::Never)
            || matches!(ty, Type::Generic(name) if is_open_var(name))
        {
            return Ok(());
        }
        self.satisfied(ty, bound, scope, with_impls)?;
        for (name, wanted) in &bound.assoc {
            match self.assoc_type_in(ty, bound, name, Some(scope)) {
                Some(found) if same_type(&found, wanted, self) => {}
                Some(found) => {
                    return unmet(format!("its `{name}` is `{}`, not `{}`", found.name(), wanted.name()));
                }
                None => return unmet(format!("it has no `type {name}`")),
            }
        }
        Ok(())
    }

    /// `holds` without the associated types the bound fixes: one arm for each
    /// way a trait can be satisfied, and none that answers yes by default.
    fn satisfied(
        &self,
        ty: &Type,
        bound: &Bound,
        scope: &HashMap<String, Vec<Bound>>,
        with_impls: bool,
    ) -> Result<(), Unmet> {
        let id = bound.id.as_str();
        let decided = |yes: bool| if yes { Ok(()) } else { Err(None) };
        let bounded = |name: &str, wanted: &dyn Fn(&Bound) -> bool| {
            scope.get(name).is_some_and(|bounds| bounds.iter().any(wanted))
        };
        if id == "Copy" {
            let copies = |name: &str| bounded(name, &|own| ast::COPY_BOUNDS.contains(&own.id.as_str()));
            return decided(is_copy_type(ty, &self.copy_types, &copies));
        }
        if let Type::Generic(name) = ty {
            return decided(bounded(name, &|own| {
                own.id == id
                    && own.args.len() == bound.args.len()
                    && own.args.iter().zip(&bound.args).all(|(own, wanted)| same_type(own, wanted, self))
            }));
        }
        match id {
            "Numeric" => return decided(matches!(ty, Type::Int(_) | Type::Float(_))),
            "Float" => return decided(matches!(ty, Type::Float(width) if width.has_arithmetic())),
            _ => {}
        }
        if let Type::Borrow { mutable, ty: referent } = ty {
            if id == "Clone" && !mutable {
                return Ok(());
            }
            return if reference_satisfies(id, *mutable) {
                self.satisfied(referent, bound, scope, with_impls)
            } else if id == "Iter" || is_native(id) {
                Err(None)
            } else {
                unmet(format!("a reference never satisfies `{}`; the type it points at may", trait_name(id)))
            };
        }
        if native_satisfies(id, ty) {
            return Ok(());
        }
        if let Type::Tuple(items) = ty
            && is_differentiable(id)
            && !items.is_empty()
        {
            return items.iter().try_for_each(|item| self.satisfied(item, bound, scope, with_impls));
        }
        if let Type::Tuple(items) = ty
            && matches!(id, "Eq" | "Ord" | "Hash" | "Clone" | "Display")
        {
            return items.iter().try_for_each(|item| {
                self.holds(item, bound, scope, with_impls).map_err(|note| {
                    let reason = note.map_or_else(String::new, |note| format!(": {note}"));
                    Some(format!("its element `{}` does not{reason}", item.name()))
                })
            });
        }
        if let Type::Fn(_, _, abi, _, is_move) = ty
            && id == "Clone"
        {
            return decided(abi.is_some() || *is_move);
        }
        if id == "Iter" && self.is_lending(ty) {
            return unmet(LENDING_NOTE);
        }
        if with_impls && let Some((info, bindings)) = self.impl_for(ty, id, &bound.args) {
            return self.bounds_hold(&info.bounds, &bindings, scope);
        }
        let Some(declared) = self.trait_info(id) else { return Err(None) };
        if !declared.generics.is_empty() || declared.required.is_empty() {
            let note = format!("only a `methods {}: {} {{ .. }}` block satisfies it", ty.name(), bound.text());
            return Err(with_impls.then_some(note));
        }
        let Some(type_name) = target_type_name(ty) else { return Err(None) };
        self.has_methods(ty, &type_name, bound, declared, scope)
    }

    /// Rule 1 of spec §6: each method the trait requires is an inherent
    /// method of `ty` with the trait's own signature.
    fn has_methods(
        &self,
        ty: &Type,
        type_name: &str,
        bound: &Bound,
        declared: &TraitInfo,
        scope: &HashMap<String, Vec<Bound>>,
    ) -> Result<(), Unmet> {
        let name = trait_name(&bound.id);
        let mut methods: Vec<&String> = Vec::new();
        for method in &declared.method_order {
            let key = (type_name.to_string(), method.clone());
            if !declared.required.contains(method) && !self.overrides(ty, method) {
                continue;
            }
            methods.push(method);
            if !self.methods.contains_key(&key) && !self.associated.contains_key(&key) {
                if !matches!(ty, Type::Struct(..) | Type::Enum(..)) {
                    return Err(None);
                }
                return unmet(format!("it has no method `{method}`"));
            }
            if let Some(reason) = self.uncounted.get(&key) {
                return unmet(format!("its method `{method}` {reason}"));
            }
        }
        for assoc in &declared.assoc_types {
            if self.assoc_type_in(ty, bound, assoc, Some(scope)).is_none() {
                return unmet(format!("it has no `type {assoc}`"));
            }
        }
        let assoc = |assoc: &str| self.assoc_type_in(ty, bound, assoc, Some(scope));
        if let Some((name, found, lacking)) = self.unmet_assoc_bound(ty, bound, &assoc, scope) {
            return unmet(format!("its `type {name}` is `{}`, which is not `{}`", found.name(), lacking.text()));
        }
        for method in methods {
            let (Some(own), Some(mut wanted)) =
                (self.signature_of(ty, method), self.wanted(declared, method, ty, &bound.args, &assoc))
            else {
                continue;
            };
            // The `next` the compiler supplies takes `&self`: it changes the
            // channel or the state behind the handle, not the handle.
            if name == "Iter" && matches!(type_name, "Generator" | "Receiver") && !self.own_types.contains(type_name) {
                wanted.receiver.clone_from(&own.receiver);
            }
            let Some(mut bindings) = self.owner_bindings(type_name, ty, method) else {
                return unmet(format!("its method `{method}` is on another instance of `{type_name}`"));
            };
            if let Some(bounds) = self.bounds.get(&format!("{type_name}::{method}")) {
                self.bind_projections(bounds, &mut bindings, Some(scope));
            }
            if !self.signatures_agree(own, &bindings, &wanted) {
                let by_value = matches!(name, "Eq" | "Ord")
                    && own.params.first().is_some_and(|other| same_type(&substitute_once(other, &bindings), ty, self));
                return unmet(if by_value {
                    format!("its method takes `other` by value: write `other: &{}`", ty.name())
                } else {
                    format!(
                        "its `{method}` is `{}`, but `{name}` declares `{}`",
                        signature_text(&substituted_signature(own, &bindings)),
                        signature_text(&wanted)
                    )
                });
            }
            if let Some(bounds) = self.bounds.get(&format!("{type_name}::{method}")) {
                self.bounds_hold(bounds, &bindings, scope)?;
            }
        }
        Ok(())
    }

    /// Whether `ty` has a method of its own called `method`, which takes the
    /// place of a trait's default one: declared by the module of the type, and
    /// on this instance of it.
    fn overrides(&self, ty: &Type, method: &str) -> bool {
        let Some(type_name) = target_type_name(ty) else { return false };
        let key = (type_name, method.to_string());
        self.templates.get(&key).is_some_and(|template| match_template(template, ty, &mut HashMap::new(), self))
            && self.uncounted.get(&key).is_none_or(|reason| *reason == NOT_PUB)
    }

    /// Whether a call of `method` on `ty` through `bound` reaches the body the
    /// trait gives it, when no block of the type defines it.
    pub(crate) fn inherits(&self, ty: &Type, bound: &Bound, method: &str) -> bool {
        self.impl_for(ty, &bound.id, &bound.args).is_some() || !self.overrides(ty, method)
    }

    /// What `method` of the trait `bound` names requires of its own type
    /// parameters, on the type parameter `name`.
    pub(crate) fn method_bounds(
        &self,
        name: &str,
        bound: &Bound,
        method: &str,
        context: &FunctionContext<'_>,
    ) -> Bounds {
        let Some(declared) = self.trait_info(&bound.id) else { return Bounds::new() };
        let Some(bounds) = declared.method_bounds.get(method) else { return Bounds::new() };
        let ty = Type::Generic(name.to_string());
        let assoc = |assoc: &str| self.assoc_type(&ty, bound, assoc, Some(context));
        let env = declared.environment(&ty, &bound.args, &assoc);
        bounds
            .iter()
            .map(|(param, bounds)| (param.clone(), bounds.iter().map(|bound| bound.substituted(&env)).collect()))
            .collect()
    }

    /// `default_owner` of the trait whose default methods `block` holds.
    pub(crate) fn default_owner_of(&self, block: &MethodsBlock) -> Option<String> {
        self.defaults.iter().find(|info| info.block == block.node()).map(|info| default_owner(&info.trait_id))
    }

    /// The default method `method` of the trait `bound` names on `ty`: the
    /// owner and the name its signature is kept under, and the call.
    pub(crate) fn default_method(&self, ty: &Type, bound: &Bound, method: &str) -> Option<(String, String, TraitCall)> {
        let info = self.defaults.iter().find(|info| info.trait_id == bound.id)?;
        let key = info.methods.get(method)?.clone();
        let call = TraitCall {
            trait_id: bound.id.clone(),
            args: bound.args.clone(),
            method: method.to_string(),
            target: (!matches!(ty, Type::Generic(_))).then(|| key.clone()),
            receiver_is_argument: false,
            inherits: Some(ty.clone()),
        };
        Some((default_owner(&bound.id), key, call))
    }

    /// Each bound that gives `ty`, a concrete type, a `method` with the body
    /// its trait has.
    pub(crate) fn inherited(
        &self,
        ty: &Type,
        method: &str,
        has_receiver: bool,
        context: &FunctionContext<'_>,
        arg_types: &mut dyn FnMut() -> Vec<Type>,
    ) -> Vec<Bound> {
        let mut found: Vec<Bound> = Vec::new();
        for info in &self.defaults {
            let Some(key) = info.methods.get(method) else { continue };
            let table = if has_receiver { &self.methods } else { &self.associated };
            if !table.contains_key(&(default_owner(&info.trait_id), key.clone())) {
                continue;
            }
            let candidates = if info.args.is_empty() {
                vec![Bound::plain(&info.trait_id)]
            } else {
                let blocks = self.impls_for(ty, &info.trait_id);
                blocks.into_iter().map(|(block, bound)| block.bound().substituted(&bound)).collect()
            };
            found.extend(candidates.into_iter().filter(|bound| self.unmet(ty, bound, Some(context)).is_ok()));
        }
        if found.len() > 1 && found.iter().all(|bound| bound.id == found[0].id) {
            let args = arg_types();
            let fits = |bound: &&Bound| {
                let assoc = |name: &str| self.assoc_type(ty, bound, name, Some(context));
                let signature = self
                    .trait_info(&bound.id)
                    .and_then(|declared| self.wanted(declared, method, ty, &bound.args, &assoc));
                signature.is_some_and(|signature| {
                    let mut open = HashMap::new();
                    signature.params.len() == args.len()
                        && signature
                            .params
                            .iter()
                            .zip(&args)
                            .all(|(param, arg)| match_template(param, arg, &mut open, self))
                })
            };
            let matching: Vec<Bound> = found.iter().filter(fits).cloned().collect();
            if matching.len() == 1 {
                return matching;
            }
        }
        found
    }

    /// Whether the bounds a block or type puts on its parameters hold for the
    /// instance `bindings` names (`Vec<T>: Clone` needs `T: Clone`).
    fn bounds_hold(
        &self,
        bounds: &Bounds,
        bindings: &HashMap<String, Type>,
        scope: &HashMap<String, Vec<Bound>>,
    ) -> Result<(), Unmet> {
        for (param, bounds) in bounds {
            let Some(ty) = bindings.get(param) else { continue };
            for bound in bounds {
                let bound = bound.substituted(bindings);
                if self.holds(ty, &bound, scope, true).is_err() {
                    return unmet(format!("that needs `{}: {}`", ty.name(), bound.text()));
                }
            }
        }
        Ok(())
    }

    /// Whether `ty`, or what it borrows, is an iterator whose items borrow the
    /// iterator itself. Generic code over `Iter` may keep an item across a
    /// `next`, so such a type is driven only by `for` and by calling `next`.
    pub(crate) fn is_lending(&self, ty: &Type) -> bool {
        match ty {
            Type::Borrow { ty, .. } => self.is_lending(ty),
            Type::Struct(name, _) | Type::Enum(name, _) => {
                let inherent = self.methods.contains_key(&(name.clone(), "next".to_string()));
                (inherent || !self.impls_for(ty, "Iter").is_empty()) && !self.detached.contains(name)
            }
            _ => false,
        }
    }

    /// Whether dropping a value of the named type runs its own `drop`,
    /// inherent or of a `methods T: Drop` block.
    pub(crate) fn has_drop(&self, type_name: &str) -> bool {
        self.methods.contains_key(&(type_name.to_string(), "drop".to_string()))
            || self
                .impls
                .iter()
                .any(|info| info.trait_id == "Drop" && target_type_name(&info.target).as_deref() == Some(type_name))
    }

    /// Whether `ty` itself has a method of this name.
    pub(crate) fn has_member(&self, ty: &Type, method: &str) -> bool {
        target_type_name(ty)
            .is_some_and(|name| !matches!(self.member(ty, &name, method, true, &mut Vec::new), Member::Missing))
    }

    /// What `method` names on `ty`: an inherent method, or else the one
    /// qualified block that defines it. `arg_types` is asked only when several
    /// instantiations of one generic trait define it.
    pub(crate) fn member(
        &self,
        ty: &Type,
        type_name: &str,
        method: &str,
        has_receiver: bool,
        arg_types: &mut dyn FnMut() -> Vec<Type>,
    ) -> Member {
        let table = if has_receiver { &self.methods } else { &self.associated };
        let key = (type_name.to_string(), method.to_string());
        if let Some(modules) = self.added_by.get(&key).filter(|modules| modules.len() > 1) {
            return Member::Ambiguous(Definers::Modules(modules.clone()));
        }
        if table.contains_key(&key) && self.is_on_instance(&key, ty) {
            return Member::Found(method.to_string(), None);
        }
        let mut found = Vec::new();
        for info in &self.impls {
            let Some(key) = info.methods.get(method) else { continue };
            let mut bound = HashMap::new();
            if let Some(signature) = table.get(&(type_name.to_string(), key.clone()))
                && match_template(&info.target, ty, &mut bound, self)
            {
                found.push((info, key, signature, bound));
            }
        }
        if found.len() > 1 && found.iter().all(|(info, ..)| info.trait_id == found[0].0.trait_id) {
            let args = arg_types();
            let fits = |(_, _, signature, bound): &&(&ImplInfo, &String, &FunctionSig, HashMap<String, Type>)| {
                let mut bound = bound.clone();
                signature.params.len() == args.len()
                    && signature
                        .params
                        .iter()
                        .zip(&args)
                        .all(|(param, arg)| match_template(param, arg, &mut bound, self))
            };
            let matching: Vec<_> = found.iter().filter(fits).cloned().collect();
            if matching.len() == 1 {
                found = matching;
            }
        }
        match found.as_slice() {
            [] => Member::Missing,
            [(info, key, _, bound)] => Member::Found(
                (*key).clone(),
                Some(TraitCall {
                    trait_id: info.trait_id.clone(),
                    args: info.args.iter().map(|arg| substitute_once(arg, bound)).collect(),
                    method: method.to_string(),
                    target: Some((*key).clone()),
                    receiver_is_argument: false,
                    inherits: None,
                }),
            ),
            _ => Member::Ambiguous(Definers::Traits(
                found.iter().map(|(info, _, _, bound)| info.bound().substituted(bound).text()).collect(),
            )),
        }
    }

    /// The method an operator, an index or a comparison calls on `ty`: the
    /// inherent one of that name, or the one of a block for `trait_id`.
    pub(crate) fn trait_member(&self, ty: &Type, type_name: &str, trait_id: &str, method: &str) -> Option<String> {
        if self.methods.contains_key(&(type_name.to_string(), method.to_string())) {
            return Some(method.to_string());
        }
        self.impls_for(ty, trait_id).iter().find_map(|(info, _)| info.methods.get(method).cloned())
    }

    /// The `Trait<Args>` of each block that lets `ty` be indexed through
    /// `trait_id`, with the block's method.
    pub(crate) fn index_members(&self, ty: &Type, trait_id: &str) -> Vec<TraitCall> {
        let method = if trait_id == "IndexMut" { "index_mut" } else { "index" };
        self.impls_for(ty, trait_id)
            .into_iter()
            .filter_map(|(info, bound)| {
                Some(TraitCall {
                    trait_id: trait_id.to_string(),
                    args: info.args.iter().map(|arg| substitute_once(arg, &bound)).collect(),
                    method: method.to_string(),
                    target: Some(info.methods.get(method)?.clone()),
                    receiver_is_argument: false,
                    inherits: None,
                })
            })
            .collect()
    }

    pub(crate) fn record_trait_call(&self, expr: &Expr, call: TraitCall) {
        self.trait_calls.borrow_mut().insert(expr, call);
    }

    /// Gives a recorded call the block's parameters only its arguments fixed.
    pub(crate) fn refine_trait_call(&self, expr: &Expr, bound: &HashMap<String, Type>) {
        if let Some(call) = self.trait_calls.borrow_mut().get_mut(expr)
            && call.target.is_some()
        {
            call.args = call.args.iter().map(|arg| substitute_generics(arg, bound)).collect();
        }
    }

    /// Why a method of `T` cannot make it satisfy a trait: it is defined
    /// outside `T`'s own module, or `T` is `pub` and it is not.
    pub(crate) fn mark_uncounted(&mut self, type_name: &str, method: &FnDecl, home: Option<bool>) {
        let reason = match home {
            None => "is added by a `methods` block outside the type's module, which does not count",
            Some(true) if !method.is_pub && method.name != "drop" => NOT_PUB,
            Some(_) => return,
        };
        self.uncounted.entry((type_name.to_string(), method.name.clone())).or_insert(reason);
    }
}

impl ImplInfo {
    fn header(&self) -> Vec<&Type> {
        std::iter::once(&self.target).chain(&self.args).collect()
    }
}

impl TraitInfo {
    /// What the names in the trait's signatures stand for on `ty`.
    fn environment(&self, ty: &Type, args: &[Type], assoc: &dyn Fn(&str) -> Option<Type>) -> HashMap<String, Type> {
        let mut names: HashMap<String, Type> = self.generics.iter().cloned().zip(args.iter().cloned()).collect();
        names.insert("Self".to_string(), ty.clone());
        for name in &self.assoc_types {
            if let Some(ty) = assoc(name) {
                names.insert(format!("Self::{name}"), ty);
            }
        }
        names
    }

    /// The one required method that mentions the associated type `name`,
    /// which a type that does not declare it is given it from.
    fn infers(&self, name: &str) -> Option<&str> {
        let projection = format!("Self::{name}");
        let mut mentions = self.method_order.iter().filter(|method| self.required.contains(*method)).filter(|method| {
            self.method_sigs.get(*method).is_some_and(|signature| {
                signature
                    .params
                    .iter()
                    .chain([&signature.return_ty])
                    .any(|ty| super::type_references_param(ty, &projection))
            })
        });
        let found = mentions.next()?;
        mentions.next().is_none().then_some(found)
    }
}

/// Whether `module` is `stdlib::autodiff`.
fn is_autodiff(module: &Module) -> bool {
    module.name.as_ref().is_some_and(|decl| decl.name == "autodiff")
}

/// Whether `path`, written in `module`, names `stdlib::autodiff`'s trait
/// `name`, and not one a module of the program calls the same.
pub fn names_autodiff_trait(module: &Module, path: &[String], name: &str) -> bool {
    match path {
        [own] => {
            own == name
                && (is_autodiff(module)
                    || !module.items.iter().any(|item| matches!(item, Item::Trait(decl) if decl.name == name)))
        }
        [qualifier, last] => {
            last == name
                && module.items.iter().any(|item| {
                    let Item::Use(decl) = item else { return false };
                    decl.path.last().is_some_and(|last| last == "autodiff")
                        && decl.alias.as_ref().or(decl.path.last()) == Some(qualifier)
                })
        }
        _ => path.ends_with(&["autodiff".to_string(), name.to_string()]),
    }
}

fn canonical_id(id: &str) -> TraitId {
    id.strip_prefix("core::").unwrap_or(id).to_string()
}

pub(crate) fn is_differentiable(id: &str) -> bool {
    DIFFERENTIABLE.contains(&id)
}

/// Whether the native table has entries for `id`.
fn is_native(id: &str) -> bool {
    BUILTIN_TRAITS.contains(&id)
}

/// The table of spec §6: the traits a primitive type satisfies through
/// signatures the compiler supplies. FP8 types have no operators, so none.
fn native_satisfies(id: &str, ty: &Type) -> bool {
    let arithmetic = match ty {
        Type::Int(_) => true,
        Type::Float(width) => width.has_arithmetic(),
        _ => false,
    };
    let text = matches!(ty, Type::Bool | Type::Char | Type::String);
    match id {
        "Add" => arithmetic || matches!(ty, Type::String),
        "Sub" | "Mul" | "Div" | "Rem" => arithmetic,
        "Neg" => arithmetic && !matches!(ty, Type::Int(width) if !width.is_signed()),
        "Hash" => matches!(ty, Type::Int(_)) || text,
        "Clone" => arithmetic || text || matches!(ty, Type::Fn(_, _, None, _, true)),
        "Eq" | "Ord" | "Display" => arithmetic || text,
        id if is_differentiable(id) => arithmetic && matches!(ty, Type::Float(_)),
        _ => false,
    }
}

/// The trait whose `method` the compiler supplies for `ty`, so it is called
/// without a declaration: on a primitive that satisfies the trait, or on a
/// tuple, whose elements then have to.
pub(crate) fn native_trait(ty: &Type, method: &str) -> Option<&'static str> {
    let id = match method {
        "hash" => "Hash",
        "eq" => "Eq",
        "cmp" => "Ord",
        "clone" if matches!(ty, Type::Tuple(_)) => "Clone",
        "display" if !matches!(ty, Type::String) => "Display",
        _ => return None,
    };
    (native_satisfies(id, ty) || matches!(ty, Type::Tuple(_))).then_some(id)
}

/// The reference table of spec §6: whether `&T` (or `&mut T`) satisfies the
/// trait when `T` does. `&T: Clone` holds for every `T` and is not here.
fn reference_satisfies(id: &str, mutable: bool) -> bool {
    match id {
        "Display" | "Hash" | "Call" => true,
        "Eq" | "Ord" => !mutable,
        "Iter" => mutable,
        _ => false,
    }
}

/// Whether `ty` holds a type parameter, other than an open `let` variable.
fn mentions_param(ty: &Type) -> bool {
    match ty {
        Type::Generic(name) => !is_open_var(name),
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) | Type::Pack(args) => {
            args.iter().any(mentions_param)
        }
        Type::Slice(ty) | Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } => mentions_param(ty),
        Type::Fn(params, ret, ..) => params.iter().chain([ret.as_ref()]).any(mentions_param),
        _ => false,
    }
}

fn find_binding(template: &Type, ty: &Type, key: &str, found: &mut HashMap<String, Type>) {
    match (template, ty) {
        (Type::Generic(name), _) if name == key => {
            found.entry(key.to_string()).or_insert_with(|| ty.clone());
        }
        (Type::Struct(_, a), Type::Struct(_, b))
        | (Type::Enum(_, a), Type::Enum(_, b))
        | (Type::Tuple(a), Type::Tuple(b))
        | (Type::Array(a), Type::Array(b)) => a.iter().zip(b).for_each(|(a, b)| find_binding(a, b, key, found)),
        (Type::Slice(a), Type::Slice(b))
        | (Type::Borrow { ty: a, .. }, Type::Borrow { ty: b, .. })
        | (Type::RawPointer { ty: a, .. }, Type::RawPointer { ty: b, .. }) => find_binding(a, b, key, found),
        _ => {}
    }
}

fn substituted_signature(signature: &FunctionSig, substitutions: &HashMap<String, Type>) -> FunctionSig {
    let each = |types: &[Type]| types.iter().map(|ty| substitute_once(ty, substitutions)).collect();
    FunctionSig {
        params: each(&signature.params),
        body_params: each(&signature.body_params),
        return_ty: substitute_once(&signature.return_ty, substitutions),
        ..signature.clone()
    }
}

/// `fn(&self, i64) -> string`.
fn signature_text(signature: &FunctionSig) -> String {
    let receiver = signature.receiver.as_ref().map(|receiver| match receiver {
        receiver if receiver.by_value => "self".to_string(),
        receiver if receiver.mutable => "&mut self".to_string(),
        _ => "&self".to_string(),
    });
    let params: Vec<String> = receiver.into_iter().chain(signature.params.iter().map(Type::name)).collect();
    let result =
        if signature.return_ty == Type::Unit { String::new() } else { format!(" -> {}", signature.return_ty.name()) };
    let is_unsafe = if signature.requires_unsafe { "unsafe " } else { "" };
    let is_comptime = if signature.requires_comptime { "comptime " } else { "" };
    format!("{is_unsafe}{is_comptime}fn({}){result}", params.join(", "))
}
