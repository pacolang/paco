//! Type checking for executable frontend features.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::Entry};
use std::marker::PhantomData;
use std::rc::Rc;

mod arrays;
pub use arrays::written_len;
mod boxes;
mod c_values;
mod captures;
mod cells;
mod channels;
mod declared;
mod deprecated;
mod dims;
mod fixes;
mod floats;
mod layout_queries;
mod lints;
mod named;
pub mod offered;
mod repr;
mod scopes;
mod task_safe;
mod todo;
mod traits;
mod unions;
mod unsettled;
mod written;

pub use boxes::{BOX, Coercion, CoercionKind, SeeThrough, dyn_owner};
pub use captures::{CaptureMode, Captures};
pub use cells::{cell_holds_borrow, is_mutable_cell, see_through};
pub use declared::Lifetimes;
use declared::{Declared, Spelling};
pub use dims::{ConstExpr, Dim, DimOp, Factor, Verdict, dim_type, display_name, fresh_atom, is_atom, is_existential};
pub use layout_queries::is_layout_query;
pub use named::{AtomInfo, AtomSource, ShapeRow, record_shapes};
use paco_syntax::generators::{GENERATOR, LENDING_GENERATOR, Lending, lending_generators};
use paco_syntax::parse::{MAX_CHAIN, MAX_NESTING, expr_span};
pub use repr::{Consts, EnumRepr, Repr, ReprSpec, enum_repr, enum_repr_spec, module_consts, struct_repr};
pub use scopes::ScopeRole;
pub use task_safe::{Callee, GenericCall, TaskTypes, UnsafeKind, UnsafePath, is_generator};
pub use traits::{
    AssocEntry, ImplBlock, Projection, TraitCall, TraitId, match_types, names_autodiff_trait, trait_name,
};
use traits::{Bound, Bounds, Definers, ImplInfo, Member, TraitHead, match_template, same_type};
pub use written::{Written, written_types};

use paco_diag::{Applicability, Diagnostic, Edit, Reporter, Severity};
use paco_match::{Constructor, Shape, Signature, analyze_match, empty_range, missed_by};
use paco_resolve::LocalId;
use paco_span::{Definition, Node, NodeId, NodeMap, NodeSet, Span};
use paco_syntax::ast::{
    self, BinaryOp, Block, ConstDecl, EnumDecl, Expr, ExternBlock, FnDecl, FnSignature, Item, LetStmt, Literal,
    MatchArm, MethodsBlock, Module, Param, Pat, QuoteBody, Stmt, StructDecl, Ty, UnaryOp, VariantFields, Visit,
    walk_expr,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IntWidth {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntWidth {
    pub fn name(self) -> &'static str {
        match self {
            IntWidth::I8 => "i8",
            IntWidth::I16 => "i16",
            IntWidth::I32 => "i32",
            IntWidth::I64 => "i64",
            IntWidth::U8 => "u8",
            IntWidth::U16 => "u16",
            IntWidth::U32 => "u32",
            IntWidth::U64 => "u64",
        }
    }

    pub fn from_name(name: &str) -> Option<IntWidth> {
        Some(match name {
            "i8" => IntWidth::I8,
            "i16" => IntWidth::I16,
            "i32" => IntWidth::I32,
            "i64" => IntWidth::I64,
            "u8" => IntWidth::U8,
            "u16" => IntWidth::U16,
            "u32" => IntWidth::U32,
            "u64" => IntWidth::U64,
            _ => return None,
        })
    }

    pub fn is_signed(self) -> bool {
        matches!(self, IntWidth::I8 | IntWidth::I16 | IntWidth::I32 | IntWidth::I64)
    }

    /// Byte width, used by `paco-mir`/`paco-codegen-cranelift` for layout
    /// and native-type selection.
    pub fn bytes(self) -> u64 {
        match self {
            IntWidth::I8 | IntWidth::U8 => 1,
            IntWidth::I16 | IntWidth::U16 => 2,
            IntWidth::I32 | IntWidth::U32 => 4,
            IntWidth::I64 | IntWidth::U64 => 8,
        }
    }

    /// `(min, max)` as `i128`, wide enough to hold `u64::MAX` without
    /// wrapping — used for literal range checking (task 2.3) and by
    /// `paco-mir`'s constant folder for width-correct overflow checking.
    pub fn range(self) -> (i128, i128) {
        match self {
            IntWidth::I8 => (i8::MIN as i128, i8::MAX as i128),
            IntWidth::I16 => (i16::MIN as i128, i16::MAX as i128),
            IntWidth::I32 => (i32::MIN as i128, i32::MAX as i128),
            IntWidth::I64 => (i64::MIN as i128, i64::MAX as i128),
            IntWidth::U8 => (0, u8::MAX as i128),
            IntWidth::U16 => (0, u16::MAX as i128),
            IntWidth::U32 => (0, u32::MAX as i128),
            IntWidth::U64 => (0, u64::MAX as i128),
        }
    }

    /// Reinterprets a payload stored as a raw bit pattern in one `i64`
    /// (`paco-mir`'s `Constant::Int`) as this width's true numeric value. Every width but
    /// `U64` already fits its true value inside `i64` directly (even
    /// `u32::MAX` is comfortably positive as `i64`); `U64` is the only width
    /// whose payload can look negative as `i64` while meaning a large
    /// positive value, so it alone needs reinterpreting through `u64` before
    /// widening.
    pub fn to_i128(self, bits: i64) -> i128 {
        if matches!(self, IntWidth::U64) { i128::from(bits as u64) } else { i128::from(bits) }
    }

    /// Truncates `value` to this width with two's-complement wraparound and
    /// returns the `i64` bit-pattern payload `to_i128` reads.
    pub fn wrap(self, value: i128) -> i64 {
        let bits = self.bytes() * 8;
        let low = (value as u128) & (u128::MAX >> (128 - bits));
        if self.is_signed() && (low >> (bits - 1)) & 1 == 1 {
            (low as i128 - (1i128 << bits)) as i64
        } else {
            low as u64 as i64
        }
    }

    /// Inverse of `to_i128`: narrows an already width-checked value back to
    /// the `i64` bit-pattern payload.
    pub fn from_i128(self, value: i128) -> i64 {
        if matches!(self, IntWidth::U64) { value as u64 as i64 } else { value as i64 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum FloatWidth {
    F64,
    F32,
    F16,
    BF16,
    F8E4M3,
    F8E5M2,
}

impl FloatWidth {
    pub fn name(self) -> &'static str {
        match self {
            FloatWidth::F64 => "float",
            FloatWidth::F32 => "f32",
            FloatWidth::F16 => "f16",
            FloatWidth::BF16 => "bf16",
            FloatWidth::F8E4M3 => "f8e4m3",
            FloatWidth::F8E5M2 => "f8e5m2",
        }
    }

    pub fn from_name(name: &str) -> Option<FloatWidth> {
        Some(match name {
            "float" | "f64" => FloatWidth::F64,
            "f32" => FloatWidth::F32,
            "f16" => FloatWidth::F16,
            "bf16" => FloatWidth::BF16,
            "f8e4m3" => FloatWidth::F8E4M3,
            "f8e5m2" => FloatWidth::F8E5M2,
            _ => return None,
        })
    }

    pub fn bytes(self) -> u64 {
        match self {
            FloatWidth::F64 => 8,
            FloatWidth::F32 => 4,
            FloatWidth::F16 | FloatWidth::BF16 => 2,
            FloatWidth::F8E4M3 | FloatWidth::F8E5M2 => 1,
        }
    }

    pub fn has_arithmetic(self) -> bool {
        !matches!(self, FloatWidth::F8E4M3 | FloatWidth::F8E5M2)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Type {
    Int(IntWidth),
    Float(FloatWidth),
    Bool,
    String,
    Char,
    Unit,
    Never,
    Struct(String, Vec<Type>),
    Enum(String, Vec<Type>),
    Borrow {
        mutable: bool,
        ty: Box<Type>,
    },
    RawPointer {
        mutable: bool,
        ty: Box<Type>,
    },
    /// `dyn Trait`: a value whose concrete type is known only at run time,
    /// only ever the pointee of a `Borrow` (`&dyn Trait`, `&mut dyn Trait`).
    Dyn(String),
    /// `[]T` (RFC 0009, arrays and slices): an owned, fixed-length buffer. Source-level syntax
    /// for it is not parsed yet (deferred to Phase 2b); this variant exists so `paco-mir`'s `Layout` engine
    /// can represent it once a `Ty::Slice` AST node exists.
    Slice(Box<Type>),
    Tuple(Vec<Type>),
    /// `[T; N]`: its two arguments, the element type and the length, which is a
    /// const generic argument. See [`Type::array`] and [`Type::as_array`].
    Array(Vec<Type>),
    /// A function value's type: parameters, return type, the ABI it was
    /// declared `extern "<abi>"` with (`None` for a plain Paco `fn`), and
    /// whether calling it requires `unsafe` (always true for a foreign
    /// function; false otherwise). Only an `extern "C" fn` item or a
    /// foreign function coerces to one with `abi.is_some()`; a closure or
    /// an ordinary `fn` item never does. The last flag is `move fn`: a value
    /// that owns what it captured. Without it (and without an ABI) the value
    /// may hold borrows of the locals its closure captured.
    Fn(Vec<Type>, Box<Type>, Option<String>, bool, bool),
    Generic(String),
    /// `type` (`phase-9-comptime` Decision 5): a comptime-only value that
    /// *is* a captured `Type`, not a value of that type. Only meaningful
    /// as a `comptime fn` parameter/return annotation — never has a
    /// runtime representation once compilation finishes. The boxed
    /// `Type` is `Type::Unknown` at the bare declaration site (`t: type`)
    /// and becomes concrete once a call site resolves a real argument
    /// against it (`ty_from_ast`'s own site, plus the call-argument
    /// resolution this variant specifically enables).
    TypeValue(Box<Type>),
    /// The result of evaluating a `quote { .. }` expression
    /// (`phase-9-comptime` Decision 7): a handle over one spliced,
    /// not-yet-lowered AST item or expression. Comptime-only, like
    /// `TypeValue` — never has a runtime representation once compilation
    /// finishes.
    Code,
    Dim(Dim),
    Pack(Vec<Type>),
    /// `R...` as the last element of a pack: the rest of the dimensions,
    /// bound as a whole to the pack parameter `R`.
    Spread(String),
    Unknown,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TypeError;

/// The result of [`infer_module`]: every `Expr` node checked, with its
/// inferred [`Type`] attached, by the number the node has in its definition.
pub struct TypedModule<'a> {
    types: Rc<NodeMap<Type>>,
    param_types: NodeMap<Type>,
    return_types: NodeMap<Type>,
    call_generics: NodeMap<Vec<Type>>,
    call_targets: NodeMap<Type>,
    const_paths: NodeMap<ConstPath>,
    const_types: NodeMap<Type>,
    self_types: NodeMap<Type>,
    coercions: NodeMap<Coercion>,
    see_through: NodeMap<SeeThrough>,
    dyn_methods: HashMap<String, Vec<String>>,
    referent_matches: NodeSet,
    value_calls: NodeSet,
    borrowed_matches: NodeMap<bool>,
    seen_through: NodeMap<usize>,
    union_bases: NodeSet,
    captures: NodeMap<Captures>,
    scope_roles: NodeMap<ScopeRole>,
    locals: paco_resolve::Locals,
    atoms: HashMap<String, AtomInfo>,
    atoms_by_local: HashMap<LocalId, Vec<String>>,
    shapes: Vec<ShapeRow>,
    trait_calls: NodeMap<TraitCall>,
    own_types: HashSet<String>,
    impls: Vec<ImplBlock<'a>>,
    own_methods: Vec<(Type, String)>,
    inner_dimension_blocks: Vec<(Type, &'a MethodsBlock)>,
    assoc_types: Vec<AssocEntry>,
    type_projections: Vec<(String, Vec<Projection>)>,
    projections: NodeMap<Vec<Projection>>,
    dyn_traits: HashMap<String, TraitId>,
    task_types: TaskTypes,
    generic_calls: Vec<GenericCall>,
    instantiating: HashSet<Definition>,
    offered: Vec<offered::Offered>,
    declared: Declared,
    _module: PhantomData<&'a Module>,
}

impl<'a> TypedModule<'a> {
    /// The functions that count towards the instantiation limit of another.
    pub fn instantiating(&self) -> &HashSet<Definition> {
        &self.instantiating
    }

    /// What may be written in the place of [`offered::CURSOR`] after a value
    /// or a type.
    pub fn offered(&self) -> &[offered::Offered] {
        &self.offered
    }

    pub fn type_of(&self, expr: &Expr) -> Option<&Type> {
        self.types.get(expr)
    }

    pub fn expr_types(&self) -> &Rc<NodeMap<Type>> {
        &self.types
    }

    /// A function parameter's resolved type (its receiver's `Self` type for
    /// `self`/`&self`/`&mut self`, or its declared type otherwise) — needed
    /// because `Param` carries only the unresolved syntactic `Ty`.
    pub fn type_of_param(&self, param: &Param) -> Option<&Type> {
        self.param_types.get(param)
    }

    /// A function's resolved return type — needed because `FnDecl` carries
    /// only the unresolved syntactic `Ty`.
    pub fn type_of_fn_return(&self, function: &FnDecl) -> Option<&Type> {
        self.return_types.get(function)
    }

    /// The arguments a generic call bound to the callee's own generic
    /// parameters (not its receiver's), in declaration order.
    pub fn call_generics(&self, call: &Expr) -> Option<&[Type]> {
        self.call_generics.get(call).map(Vec::as_slice)
    }

    /// The type an associated call was made on, as its generic arguments
    /// (`Tensor<f32, 2, 3>::zeros()`) or those of the call say. `None` when
    /// only its result does.
    pub fn call_target(&self, call: &Expr) -> Option<&Type> {
        self.call_targets.get(call)
    }

    /// The constant `expr` reads, when it is a path to one.
    pub fn const_path(&self, expr: &Expr) -> Option<&ConstPath> {
        self.const_paths.get(expr)
    }

    /// The declared type of the constant that `initializer` belongs to.
    pub fn type_of_const(&self, initializer: &Expr) -> Option<&Type> {
        self.const_types.get(initializer)
    }

    /// The trait object `expr` coerces to where it is passed or bound as one.
    pub fn coercion(&self, expr: &Expr) -> Option<&Coercion> {
        self.coercions.get(expr)
    }

    /// Every expression [`TypedModule::coercion`] has an answer for.
    pub fn coerced(&self) -> impl Iterator<Item = NodeId> {
        self.coercions.iter().map(|(node, _)| node)
    }

    /// Every expression [`TypedModule::see_through`] has an answer for.
    pub fn opened(&self) -> &NodeMap<SeeThrough> {
        &self.see_through
    }

    /// The boxes the place `expr` is used in looks through. Its recorded type
    /// is what they hold.
    pub fn see_through(&self, expr: &Expr) -> Option<&SeeThrough> {
        self.see_through.get(expr)
    }

    /// The trait a call, an operator, an index or a `?` reaches its method
    /// through, when that method is not an inherent one.
    pub fn trait_call(&self, expr: &Expr) -> Option<&TraitCall> {
        self.trait_calls.get(expr)
    }

    /// The structs and enums this module declares.
    pub fn own_types(&self) -> &HashSet<String> {
        &self.own_types
    }

    /// The blocks without a trait that [`MethodsBlock::has_inner_dimension`],
    /// with the type of each.
    pub fn inner_dimension_blocks(&self) -> &[(Type, &'a MethodsBlock)] {
        &self.inner_dimension_blocks
    }

    /// The methods the module's own types have outside qualified blocks, which
    /// take the place of a trait's default ones.
    pub fn own_methods(&self) -> &[(Type, String)] {
        &self.own_methods
    }

    /// The qualified blocks this module declares.
    pub fn impls(&self) -> &[ImplBlock<'a>] {
        &self.impls
    }

    /// The associated types this module's types, and its traits, fix.
    pub fn assoc_types(&self) -> &[AssocEntry] {
        &self.assoc_types
    }

    /// The associated types of its type parameters that each of this module's
    /// structs and enums can name in a field.
    pub fn type_projections(&self) -> &[(String, Vec<Projection>)] {
        &self.type_projections
    }

    /// The associated types of `function`'s type parameters its body can
    /// name, which an instance binds with the parameters themselves.
    pub fn projections(&self, function: &FnDecl) -> &[Projection] {
        self.projections.get(function).map_or(&[], Vec::as_slice)
    }

    /// The trait `dyn name` stands for.
    pub fn dyn_trait(&self, name: &str) -> Option<&str> {
        self.dyn_traits.get(name).map(String::as_str)
    }

    /// A trait's methods in vtable order (declaration order).
    pub fn dyn_methods(&self, trait_name: &str) -> &[String] {
        self.dyn_methods.get(trait_name).unwrap_or_else(|| panic!("no trait `{trait_name}` to take a vtable from"))
    }

    /// The `Self` type a struct/enum/`methods` function was declared on,
    /// with the owner's generic parameters left as `Type::Generic`.
    pub fn self_type_of(&self, function: &FnDecl) -> Option<&Type> {
        self.self_types.get(function)
    }

    /// Each `match` scrutinee that is a place matched through a borrow of it,
    /// with that borrow's mutability.
    /// How each closure captures the outer locals its body names.
    pub fn captures(&self) -> &NodeMap<Captures> {
        &self.captures
    }

    /// The parameters of `function` that take a callback declared `fn(&A) -> R`,
    /// with `R`, when `R` holds a borrow only if a type parameter of `function`
    /// is one. What the callback was lent isn't in `R`: a call that gives such
    /// a callback is refused, and so is an instance that would.
    pub fn lending_callbacks<'f>(&self, function: &'f FnDecl) -> Vec<(&'f Param, &Type)> {
        let own = paco_syntax::ast::generic_names(&function.generics);
        let callback = |param| {
            let Some(Type::Fn(lent, ret, None, ..)) = self.type_of_param(param) else { return None };
            let mut params = HashSet::new();
            let lends = lent.iter().any(|ty| matches!(ty, Type::Borrow { .. }))
                && !lent.iter().any(scopes::is_lent_scope)
                && !self.task_types.holds_borrow(ret, &mut params)
                && !self.task_types.holds_borrow_or_fn(ret)
                && params.iter().all(|name| own.contains(name));
            lends.then_some((param, ret.as_ref()))
        };
        function.params.iter().filter_map(callback).collect()
    }

    /// Each closure written in a call of `scope` or `Scope::spawn`.
    pub fn scope_roles(&self) -> &NodeMap<ScopeRole> {
        &self.scope_roles
    }

    /// Each method receiver and field base that is used through the `Rc`s and
    /// `Arc`s around it, with how many there are (see [`see_through`]).
    pub fn union_bases(&self) -> &NodeSet {
        &self.union_bases
    }

    pub fn seen_through(&self) -> &NodeMap<usize> {
        &self.seen_through
    }

    pub fn borrowed_matches(&self) -> &NodeMap<bool> {
        &self.borrowed_matches
    }

    /// The scrutinees of `match`es on a borrow where an arm looks inside it,
    /// so the match reads the referent and moves nothing.
    pub fn referent_matches(&self) -> &NodeSet {
        &self.referent_matches
    }

    /// The calls `value(..)` that call the value's `call` method.
    pub fn value_calls(&self) -> &NodeSet {
        &self.value_calls
    }

    /// Which types may cross into another task, by the names this module uses.
    pub fn task_types(&self) -> &TaskTypes {
        &self.task_types
    }

    /// Every call that fixes a type parameter of what it calls.
    pub fn generic_calls(&self) -> &[GenericCall] {
        &self.generic_calls
    }

    pub fn locals(&self) -> &paco_resolve::Locals {
        &self.locals
    }

    /// A dimension name (`x.dim0`, a witness, an opened existential).
    pub fn atom(&self, name: &str) -> Option<&AtomInfo> {
        self.atoms.get(name)
    }

    /// The names that stand for a `dim` parameter in `ty`, a type of the body of
    /// the item that declares it, each with that parameter.
    pub fn dim_params_in(&self, ty: &Type) -> HashMap<String, Type> {
        let mut atoms = Vec::new();
        named::atoms_in(ty, &mut atoms);
        let param = |atom: String| match &self.atom(&atom)?.source {
            AtomSource::Param(param) => Some((atom, Type::Generic(param.clone()))),
            _ => None,
        };
        atoms.into_iter().filter_map(param).collect()
    }

    /// The names whose value is read from the local `id` when it is bound.
    pub fn atoms_of(&self, id: LocalId) -> &[String] {
        self.atoms_by_local.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Every `let` whose type names dimensions, in source order.
    pub fn shapes(&self) -> &[ShapeRow] {
        &self.shapes
    }

    /// Whether anything here has a name of a dimension, whose place is text in
    /// the program ([`Self::label_origins`]).
    pub fn names_dimensions(&self) -> bool {
        !self.atoms.is_empty()
    }

    /// Fills each name's `origin_text` (`file:line`), which run-time errors print.
    pub fn label_origins(&mut self, label: impl Fn(Span) -> String) {
        for info in self.atoms.values_mut() {
            info.origin_text = label(info.origin);
        }
    }
}

/// A `&dyn Trait` or `&mut dyn Trait` as code generation sees it: the
/// address of the value, then the address of its type's table of the
/// trait's methods, in [`TypedModule::dyn_methods`] order.
pub fn dyn_pair() -> Type {
    let address = Type::RawPointer { mutable: false, ty: Box::new(Type::Unit) };
    Type::Tuple(vec![address.clone(), address])
}

/// The name code generation gives `owner<dyn Trait>`: a struct of two
/// addresses, the value (for `Box`) or its counted block, then the vtable.
pub fn dyn_owner_name(owner: &str) -> String {
    format!("{owner}#dyn")
}

/// The pointer a [`dyn_owner_name`] is made of.
pub fn dyn_owner_of(name: &str) -> Option<&str> {
    name.strip_suffix("#dyn")
}

/// `ty` as code generation sees it: every dimension known only at run time
/// (a name, an existential, an expression over names) is `Dyn`, so all of
/// them share one layout and one instance, every `&dyn Trait` is its
/// [`dyn_pair`], and every owned one its [`dyn_owner_name`].
pub fn erase_symbolic(ty: &Type) -> Type {
    let symbolic = |name: &str| is_atom(name) || is_existential(name);
    match ty {
        Type::Borrow { ty, .. } if matches!(ty.as_ref(), Type::Dyn(_)) => dyn_pair(),
        Type::Struct(owner, args) if matches!(args.as_slice(), [Type::Dyn(_)]) => {
            Type::Struct(dyn_owner_name(owner), Vec::new())
        }
        Type::Generic(name) if symbolic(name) => Type::Dim(Dim::Dyn),
        Type::Dim(Dim::Const(expr)) if expr.any_name(symbolic) => Type::Dim(Dim::Dyn),
        Type::Struct(name, items) => Type::Struct(name.clone(), items.iter().map(erase_symbolic).collect()),
        Type::Enum(name, items) => Type::Enum(name.clone(), items.iter().map(erase_symbolic).collect()),
        Type::Tuple(items) => Type::Tuple(items.iter().map(erase_symbolic).collect()),
        Type::Array(args) => Type::Array(args.iter().map(erase_symbolic).collect()),
        Type::Pack(items) => Type::Pack(items.iter().map(erase_symbolic).collect()),
        Type::Borrow { mutable, ty } => Type::Borrow { mutable: *mutable, ty: Box::new(erase_symbolic(ty)) },
        Type::RawPointer { mutable, ty } => Type::RawPointer { mutable: *mutable, ty: Box::new(erase_symbolic(ty)) },
        Type::Slice(ty) => Type::Slice(Box::new(erase_symbolic(ty))),
        Type::Fn(params, ret, extern_abi, is_unsafe, is_move) => Type::Fn(
            params.iter().map(erase_symbolic).collect(),
            Box::new(erase_symbolic(ret)),
            extern_abi.clone(),
            *is_unsafe,
            *is_move,
        ),
        other => other.clone(),
    }
}

/// `ty` with every *anonymous* dimension name — one nobody has named yet,
/// via a witness or a claimed `x.dim(axis)` — decayed back to `Dyn`. Unlike
/// [`erase_symbolic`], a name the program went on to claim (so it now has a
/// real, deliberately-read value) is left alone: only names that are still
/// implicitly opened decay, matching the `named` module's own rule for when
/// a name counts as "not yet claimed by anything the program wrote".
pub fn erase_anonymous(ty: &Type) -> Type {
    named::erase_anonymous(ty)
}

pub fn bind_generics(template: &Type, concrete: &Type) -> HashMap<String, Type> {
    let mut substitutions = HashMap::new();
    unify_type(template, concrete, &mut substitutions);
    substitutions
}

/// Type-checks `module`, returning the same diagnostics as [`check_module`]
/// but also the inferred [`Type`] of every expression, via [`TypedModule`].
pub fn infer_module<'a>(module: &'a Module, reporter: &mut Reporter) -> Result<TypedModule<'a>, TypeError> {
    infer_module_with_imports(module, &[], reporter)
}

pub fn check_module(module: &Module, reporter: &mut Reporter) -> Result<(), TypeError> {
    infer_module(module, reporter).map(|_| ())
}

/// Same as [`infer_module`], but `imports` (`(qualifier, imported_module)`
/// pairs) seeds another file's `pub` items into this module's
/// environment — qualified for an explicit `use`, bare for an empty
/// qualifier.
pub fn infer_module_with_imports<'a>(
    module: &'a Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<TypedModule<'a>, TypeError> {
    let typed = infer_module_partially(module, imports, reporter);
    if reporter.has_errors() { Err(TypeError) } else { Ok(typed) }
}

/// [`infer_module_with_imports`] for an editor: also gives what was found out
/// about a module that has errors. Nothing after type checking can use that.
pub fn infer_module_partially<'a>(
    module: &'a Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> TypedModule<'a> {
    let mut program = run_checks_with_imports(module, imports, reporter);
    lints::check(module, imports, &program, reporter);
    todo::report(&program, reporter);

    let assoc_types = program.assoc_entries();
    let type_projections = program.own_type_projections();
    let impls = program.own_impls(module);
    let own_methods = program.own_methods();
    let self_types = program.self_types.take();
    let blocks = module.items.iter().filter_map(|item| match item {
        Item::Methods(block) if block.trait_ref.is_none() && block.has_inner_dimension() => {
            Some((self_types.get(block.methods.first()?)?.clone(), block))
        }
        _ => None,
    });
    let inner_dimension_blocks = blocks.collect();
    let own_types = std::mem::take(&mut program.own_types);
    let atoms = program.atoms.into_inner();
    let mut atoms_by_local: HashMap<LocalId, Vec<String>> = HashMap::new();
    let mut names: Vec<&String> = atoms.keys().collect();
    names.sort();
    for name in names {
        match &atoms[name].source {
            AtomSource::Value(id) | AtomSource::Extent { local: id, .. } => {
                atoms_by_local.entry(*id).or_default().push(name.clone())
            }
            AtomSource::Param(_) | AtomSource::Unknown => {}
        }
    }
    let mut shapes = program.shapes.into_inner();
    shapes.sort_by_key(|row| (row.span.anchor(), row.span.start()));
    let mut generic_calls: Vec<GenericCall> = program.generic_calls.into_inner().into_values().collect();
    generic_calls.sort_by_key(|call| (call.span.anchor(), call.span.start(), call.span.end()));
    let dyn_traits = program.traits.iter().map(|(name, info)| (name.clone(), info.id.clone())).collect();
    let dyn_methods = program.traits.iter().map(|(name, info)| (name.clone(), info.method_order.clone())).collect();
    let mut traits = program.trait_infos;
    traits.extend(program.traits);
    let declared = Declared {
        copy_types: program.copy_types,
        detached: program.detached,
        lending: program.lending,
        functions: program.functions,
        methods: program.methods,
        associated: program.associated,
        traits,
        enums: program.enums,
        shape_methods: HashMap::new(),
        locals: program.local_types.into_inner(),
    };
    TypedModule {
        impls,
        own_methods,
        inner_dimension_blocks,
        assoc_types,
        type_projections,
        projections: program.fn_projections.take(),
        dyn_traits,
        own_types,
        trait_calls: program.trait_calls.take(),
        atoms,
        atoms_by_local,
        shapes,
        types: Rc::new(program.types.into_inner()),
        param_types: program.param_types.into_inner(),
        return_types: program.return_types.into_inner(),
        call_generics: program.call_generics.into_inner(),
        call_targets: program.call_targets.into_inner(),
        const_paths: program.const_paths.into_inner(),
        const_types: program.const_types.into_inner(),
        coercions: program.coercions.into_inner(),
        see_through: program.see_through.into_inner(),
        dyn_methods,
        self_types,
        referent_matches: program.referent_matches.into_inner(),
        value_calls: program.value_calls.into_inner(),
        borrowed_matches: program.borrowed_matches.into_inner(),
        seen_through: program.seen_through.into_inner(),
        union_bases: program.union_bases.into_inner(),
        captures: program.captures.into_inner(),
        scope_roles: program.scope_roles.into_inner(),
        locals: program.locals,
        task_types: program.task_types,
        generic_calls,
        instantiating: program.instantiations.into_inner().iter().map(|edge| edge.span.anchor()).collect(),
        offered: program.offered.into_inner(),
        declared: declared.with_intrinsics(),
        _module: PhantomData,
    }
}

pub fn check_module_with_imports(
    module: &Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<(), TypeError> {
    infer_module_with_imports(module, imports, reporter).map(|_| ())
}

fn run_checks_with_imports(module: &Module, imports: &[(String, &Module)], reporter: &mut Reporter) -> Program {
    let program = Program::from_module_with_imports(module, imports, reporter);

    for item in &module.items {
        match item {
            Item::Fn(function) => {
                let Some(signature) = program.functions.get(&function.name) else { continue };
                check_function(function, &function.name, signature, &[], &program, reporter);
            }
            Item::Struct(decl) => {
                let self_ty = nominal_self_type(&decl.name, &decl.generics, matches!(item, Item::Enum(_)));
                for method in &decl.methods {
                    check_attached_function(method, &decl.name, &self_ty, &decl.generics, &program, reporter);
                }
            }
            Item::Enum(decl) => {
                let self_ty = nominal_self_type(&decl.name, &decl.generics, matches!(item, Item::Enum(_)));
                for method in &decl.methods {
                    check_attached_function(method, &decl.name, &self_ty, &decl.generics, &program, reporter);
                }
            }
            Item::Methods(block) => check_methods_block(block, &program, reporter),
            Item::Trait(_) | Item::Use(_) | Item::Const(_) | Item::Extern(_) => {}
        }
    }
    check_derivatives(module, &program, reporter);
    channels::check_capacities(module, &program, reporter);
    check_instantiation_limits(&program, reporter);
    for ty in program.types.borrow_mut().values_mut() {
        if has_unbound_variant_param(ty) {
            *ty = strip_variant_param_names(ty);
        }
    }

    program
}

fn strip_variant_param_names(ty: &Type) -> Type {
    match ty {
        Type::Generic(name) => Type::Generic(name.split('#').next().unwrap_or(name).to_string()),
        Type::Struct(name, args) => Type::Struct(name.clone(), args.iter().map(strip_variant_param_names).collect()),
        Type::Enum(name, args) => Type::Enum(name.clone(), args.iter().map(strip_variant_param_names).collect()),
        Type::Tuple(items) => Type::Tuple(items.iter().map(strip_variant_param_names).collect()),
        Type::Array(args) => Type::Array(args.iter().map(strip_variant_param_names).collect()),
        Type::Pack(items) => Type::Pack(items.iter().map(strip_variant_param_names).collect()),
        Type::Borrow { mutable, ty } => Type::Borrow { mutable: *mutable, ty: Box::new(strip_variant_param_names(ty)) },
        Type::RawPointer { mutable, ty } => {
            Type::RawPointer { mutable: *mutable, ty: Box::new(strip_variant_param_names(ty)) }
        }
        Type::Slice(ty) => Type::Slice(Box::new(strip_variant_param_names(ty))),
        other => other.clone(),
    }
}

fn pack_type(items: Vec<Type>) -> Type {
    match items.as_slice() {
        [Type::Spread(name)] => Type::Generic(name.clone()),
        _ => Type::Pack(items),
    }
}

fn is_concrete_const(ty: &Type) -> bool {
    match ty {
        Type::Generic(_) | Type::Spread(_) => false,
        Type::Dim(Dim::Const(expr)) => expr.as_lit().is_some(),
        Type::Dim(Dim::Dyn) => true,
        Type::Pack(items) => items.iter().all(is_concrete_const),
        _ => true,
    }
}

fn format_const_binding(consts: &BTreeMap<String, Type>) -> String {
    let parts: Vec<String> = consts
        .iter()
        .map(|(name, value)| match value {
            Type::Pack(_) => format!("{name} = [{}]", value.name()),
            _ => format!("{name} = {}", value.name()),
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

fn check_instantiation_limits(program: &Program, reporter: &mut Reporter) {
    let edges = program.instantiations.borrow();
    let mut instances: HashMap<String, Vec<BTreeMap<String, Type>>> = HashMap::new();
    let mut exceeded: BTreeMap<String, Span> = BTreeMap::new();
    let mut worklist = VecDeque::new();
    let mut add = |callee: &str, consts: BTreeMap<String, Type>, span: Span, worklist: &mut VecDeque<_>| {
        let limit = program.instantiation_limits.get(callee).copied().unwrap_or(DEFAULT_INSTANTIATION_LIMIT);
        let seen = instances.entry(callee.to_string()).or_default();
        if seen.contains(&consts) || seen.len() > limit {
            return;
        }
        seen.push(consts.clone());
        if seen.len() > limit {
            exceeded.entry(callee.to_string()).or_insert(span);
            return;
        }
        worklist.push_back((callee.to_string(), consts));
    };
    for edge in edges.iter() {
        if edge.consts.values().all(is_concrete_const) {
            add(&edge.callee, edge.consts.clone(), edge.span, &mut worklist);
        }
    }
    while let Some((item, binding)) = worklist.pop_front() {
        let substitutions: HashMap<String, Type> = binding.into_iter().collect();
        for edge in edges.iter().filter(|edge| edge.caller == item) {
            let consts: BTreeMap<String, Type> = edge
                .consts
                .iter()
                .map(|(name, value)| (name.clone(), substitute_generics(value, &substitutions)))
                .collect();
            if consts.values().all(is_concrete_const) {
                add(&edge.callee, consts, edge.span, &mut worklist);
            }
        }
    }
    for (item, span) in exceeded {
        let bindings = &instances[&item];
        let limit = bindings.len() - 1;
        let listed = bindings.iter().map(format_const_binding).collect::<Vec<_>>().join(", ");
        reporter.push(
            Diagnostic::error(
                "PACO-E0337",
                span,
                format!(
                    "`{item}` exceeds its instantiation limit of {limit} distinct const arguments; \
                     instantiated with {listed}"
                ),
            )
            .with_note(
                "raise the limit with `#[instantiation_limit(N)]` on the item, or use `Dyn` for dimensions that vary",
            ),
        );
    }
}

fn record_call_generics(call: &Expr, generics: &[String], substitutions: &HashMap<String, Type>, program: &Program) {
    if generics.is_empty() {
        return;
    }
    let bound =
        generics.iter().map(|name| substitutions.get(name).cloned().unwrap_or(Type::Generic(name.clone()))).collect();
    program.call_generics.borrow_mut().insert(call, bound);
}

fn record_generic_call(
    call: &Expr,
    callee: Callee,
    substitutions: Vec<(String, Type)>,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
) {
    let key = (call.node().expect("a checked call has a number"), matches!(callee, Callee::Methods { .. }));
    let call_site = GenericCall { caller: context.item.clone(), callee, substitutions, span };
    program.generic_calls.borrow_mut().insert(key, call_site);
}

/// Records a call of `on`'s `method` that a trait picked, not a name.
fn record_method_call(
    call: &Expr,
    on: &Type,
    method: &str,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
) {
    let callee = Callee::Methods { on: on.clone(), names: vec![method.to_string()] };
    record_generic_call(call, callee, Vec::new(), span, program, context);
}

fn record_instantiation(
    call: &Expr,
    callee: &str,
    substitutions: &HashMap<String, Type>,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
) {
    let is_default = callee.split_once("::<").is_some_and(|(owner, _)| traits::is_default_owner(owner));
    let bound = substitutions.iter().filter(|(name, _)| !name.contains('#') && (is_default || name.as_str() != "Self"));
    let bound: Vec<_> = bound.map(|(name, ty)| (name.clone(), ty.clone())).collect();
    if !bound.is_empty() {
        record_generic_call(call, Callee::Item(callee.to_string()), bound, span, program, context);
    }
    let owner = ast::split_method_symbol(callee).and_then(|(owner, _)| program.structs.get(owner));
    let is_dim = |name: &str| {
        owner.is_some_and(|info| {
            info.generics.iter().zip(&info.kinds).any(|(generic, kind)| generic == name && *kind == ParamKind::Dim)
        }) || program
            .own_generics
            .get(callee)
            .is_some_and(|params| params.iter().any(|param| param.name == name && param.is_dim()))
    };
    let consts: BTreeMap<String, Type> = substitutions
        .iter()
        .filter(|(name, value)| {
            name.as_str() != "Self"
                && !is_dim(name)
                && match value {
                    Type::Dim(_) | Type::Pack(_) => true,
                    Type::Generic(param) => param != *name && context.const_values.contains_key(param),
                    _ => false,
                }
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if !consts.is_empty() {
        program.instantiations.borrow_mut().push(InstantiationEdge {
            caller: context.item.clone(),
            callee: callee.to_string(),
            consts,
            span,
        });
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Binding {
    ty: Type,
    mutable: bool,
    closure: Option<NodeId>,
    /// Where a `let` without `mut` names it.
    named_at: Option<Span>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParamKind {
    Type,
    Const,
    Pack,
    Dim,
}

fn param_kinds(params: &[ast::GenericParam]) -> Vec<ParamKind> {
    params
        .iter()
        .filter_map(|param| match param.kind {
            ast::GenericParamKind::Lifetime | ast::GenericParamKind::Projection => None,
            ast::GenericParamKind::Type => Some(ParamKind::Type),
            ast::GenericParamKind::Const(_) => Some(ParamKind::Const),
            ast::GenericParamKind::ConstPack(_) => Some(ParamKind::Pack),
            ast::GenericParamKind::Dim => Some(ParamKind::Dim),
        })
        .collect()
}

#[derive(Clone, Debug)]
struct StructInfo {
    generics: Vec<String>,
    kinds: Vec<ParamKind>,
    fields: Vec<(String, Ty, Span)>,
    assoc: Vec<(String, Ty)>,
}

fn declared_assoc(assoc_types: &[ast::AssocTypeDecl]) -> Vec<(String, Ty)> {
    assoc_types.iter().filter_map(|assoc| Some((assoc.name.clone(), assoc.default.clone()?))).collect()
}

#[derive(Clone, Debug)]
struct EnumInfo {
    generics: Vec<String>,
    kinds: Vec<ParamKind>,
    variants: Vec<VariantInfo>,
    assoc: Vec<(String, Ty)>,
}

#[derive(Clone, Debug)]
struct VariantInfo {
    name: String,
    fields: VariantFields,
    span: Span,
}

#[derive(Clone, Debug)]
pub struct FunctionSig {
    /// Empty for what the compiler declares itself.
    written: Spelling,
    generics: Vec<String>,
    params: Vec<Type>,
    body_params: Vec<Type>,
    return_ty: Type,
    receiver: Option<Receiver>,
    requires_unsafe: bool,
    /// `phase-9-comptime` Decision 5: only callable while
    /// `FunctionContext::in_comptime` is set — checked the same way
    /// `requires_unsafe` gates a call needing `unsafe { .. }`.
    requires_comptime: bool,
    /// `Some(abi)` for a foreign function or a Paco `extern "<abi>" fn`
    /// item — what its bare name coerces to as a C function pointer value.
    extern_abi: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Receiver {
    mutable: bool,
    /// `self`, which the call consumes.
    by_value: bool,
}

#[derive(Clone, Debug)]
struct ConstInfo {
    ty: Type,
}

#[derive(Clone, Debug)]
struct ImportedConst {
    ty: Type,
    /// The constant's path from the root of its library or program.
    path: String,
    is_pub: bool,
}

/// The constant a path such as `Type::NAME` or `module::NAME` reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConstPath {
    /// One this module declares: `NAME` or `Type::NAME`.
    Own(String),
    /// One another module declares, with that module's name in front.
    Imported(String),
}

#[derive(Clone, Debug)]
struct TraitInfo {
    id: TraitId,
    generics: Vec<String>,
    methods: HashSet<String>,
    /// The methods with no default body.
    required: HashSet<String>,
    /// `methods` in declaration order: the order of a `dyn` vtable.
    method_order: Vec<String>,
    /// Each method's resolved signature (`Self`, the trait's own
    /// generics and `Self::Assoc` projections already substituted to
    /// `Type::Generic` placeholders), an imported trait's resolved in its own
    /// module. Keyed the same as `methods`.
    method_sigs: HashMap<String, FunctionSig>,
    /// What each method requires of its own type parameters, in the terms of
    /// its signature.
    method_bounds: HashMap<String, Bounds>,
    assoc_types: HashSet<String>,
    /// The first method a vtable cannot hold, and why, which makes `dyn`
    /// of this trait an error.
    vtable_unsafe: Option<(String, &'static str)>,
}

impl TraitInfo {
    /// What `decl` says without resolving a type; `method_sigs` comes later.
    fn declared(id: TraitId, decl: &ast::TraitDecl) -> Self {
        Self {
            id,
            required: decl.methods.iter().filter(|m| m.body.is_none()).map(|m| m.name.clone()).collect(),
            generics: ast::generic_names(&decl.generics),
            methods: decl.methods.iter().map(|method| method.name.clone()).collect(),
            method_order: decl.methods.iter().map(|method| method.name.clone()).collect(),
            method_sigs: HashMap::new(),
            method_bounds: HashMap::new(),
            assoc_types: decl.assoc_types.iter().map(|assoc| assoc.name.clone()).collect(),
            vtable_unsafe: vtable_unsafe_method(decl),
        }
    }
}

#[derive(Default)]
struct Program {
    /// User types marked `#[derive(Copy)]`, by plain and qualified name.
    copy_types: HashSet<String>,
    /// What this module's types derive.
    derives: HashMap<String, Derives>,
    /// Iterators whose items don't borrow the iterator, by plain and
    /// qualified name. Only these satisfy `Iter`.
    detached: HashSet<String>,
    reprs: repr::Reprs,
    structs: HashMap<String, StructInfo>,
    enums: HashMap<String, EnumInfo>,
    /// Every trait in scope, by each name it can be written with.
    traits: HashMap<String, TraitInfo>,
    trait_infos: HashMap<TraitId, TraitInfo>,
    trait_heads: HashMap<TraitId, TraitHead>,
    /// The traits imported modules keep to themselves, by qualified name.
    private_traits: HashSet<String>,
    /// The qualified blocks in scope, `methods T: Trait<Args> { .. }`.
    impls: Vec<ImplInfo>,
    /// The default methods of each trait in scope, as a block of their own
    /// (`paco_syntax::defaults`). It satisfies nothing.
    defaults: Vec<ImplInfo>,
    /// The type each method was declared on, over its block's own parameters.
    templates: HashMap<(String, String), Type>,
    /// The parameters of that block, for a method whose block has dimensions.
    block_params: HashMap<(String, String), Vec<(String, ParamKind)>>,
    /// The methods that never make their type satisfy a trait, and why.
    uncounted: HashMap<(String, String), &'static str>,
    trait_calls: RefCell<NodeMap<TraitCall>>,
    fn_projections: RefCell<NodeMap<Vec<Projection>>>,
    /// Bounds met before every method is known, checked once they are.
    deferred_bounds: RefCell<DeferredBounds>,
    /// Whether the module being checked is the prelude itself.
    is_prelude: bool,
    /// The structs and enums the module being checked declares.
    own_types: HashSet<String>,
    functions: HashMap<String, FunctionSig>,
    extern_functions: HashSet<String>,
    /// Extern functions declared `#[nonblocking]`: the caller guarantees
    /// they never block the calling thread, so `PACO-L0003` does not warn
    /// about calling them directly inside a spawned task.
    nonblocking_extern_functions: HashSet<String>,
    /// The `iter fn`s that lend their items.
    lending: Lending,
    iter_functions: HashSet<String>,
    methods: HashMap<(String, String), FunctionSig>,
    associated: HashMap<(String, String), FunctionSig>,
    /// The imported modules that add each method to a type of another module.
    added_by: HashMap<(String, String), Vec<String>>,
    consts: HashMap<String, ConstInfo>,
    assoc_consts: HashMap<(String, String), ConstInfo>,
    /// Constants of other modules, by the path that names them: `m::NAME`,
    /// `m::Type::NAME`, and `Type::NAME` for a type seen by its bare name.
    imported_consts: HashMap<String, ImportedConst>,
    /// The last name of every path in the two tables above.
    const_names: HashSet<String>,
    /// Each path that reads a constant, and the constant.
    const_paths: RefCell<NodeMap<ConstPath>>,
    /// The type of each constant, by its initializer.
    const_types: RefCell<NodeMap<Type>>,
    types: RefCell<NodeMap<Type>>,
    /// Where each operation is that needs an `unsafe` block.
    unsafe_operations: RefCell<Vec<Span>>,
    param_types: RefCell<NodeMap<Type>>,
    local_types: RefCell<HashMap<LocalId, Type>>,
    return_types: RefCell<NodeMap<Type>>,
    call_generics: RefCell<NodeMap<Vec<Type>>>,
    call_targets: RefCell<NodeMap<Type>>,
    generic_calls: RefCell<task_safe::GenericCalls>,
    /// Each expression coerced to a trait object.
    coercions: RefCell<NodeMap<Coercion>>,
    /// How many expressions `infer_expr` is inside of; see `MAX_DEPTH`.
    depth: std::cell::Cell<usize>,
    /// Each expression used as what its `Box`es hold.
    see_through: RefCell<NodeMap<SeeThrough>>,
    self_types: RefCell<NodeMap<Type>>,
    /// Scrutinees of `match`es on a borrow whose arms look inside it: they
    /// match the referent, as `match *e` would.
    referent_matches: RefCell<NodeSet>,
    /// Calls `value(..)` of a value that is not a function: `value.call(..)`.
    value_calls: RefCell<NodeSet>,
    borrowed_matches: RefCell<NodeMap<bool>>,
    /// Receivers and field bases used through `Rc`s and `Arc`s, and how many.
    seen_through: RefCell<NodeMap<usize>>,
    /// Each union a field is read from or written to.
    union_bases: RefCell<NodeSet>,
    /// The bases of the fields that an assignment writes.
    union_writes: RefCell<NodeSet>,
    captures: RefCell<NodeMap<Captures>>,
    scope_roles: RefCell<NodeMap<ScopeRole>>,
    /// What may be written where an editor's cursor is.
    offered: RefCell<Vec<offered::Offered>>,
    /// Each `todo()` of the module.
    todos: RefCell<todo::Todos>,
    /// The functions the module being checked declares.
    own_functions: HashSet<String>,
    /// Receivers whose method borrows the place itself, and whether by `&mut`.
    receivers: RefCell<NodeMap<bool>>,
    /// The parameter names of the function each argument list goes to, by its
    /// first argument.
    param_names: RefCell<NodeMap<Rc<[String]>>>,
    task_types: TaskTypes,
    private_imports: HashSet<String>,
    /// Structs declared by the module being checked; their fields are all
    /// visible to it.
    own_structs: HashSet<String>,
    /// Types the compiler provides (the prelude); their fields are language
    /// surface, so they stay visible from every module.
    prelude_types: HashSet<String>,
    /// Public field names of each struct, by plain and qualified name.
    pub_fields: HashMap<String, HashSet<String>>,
    instantiations: RefCell<Vec<InstantiationEdge>>,
    instantiation_limits: HashMap<String, usize>,
    bounds: HashMap<String, Bounds>,
    /// The bounds of each struct's and enum's parameters.
    type_bounds: HashMap<String, Bounds>,
    /// While an imported module's signatures are resolved, its own bare
    /// type names mean its qualified types.
    import_qualifier: RefCell<Option<String>>,
    /// The bounds of associated types being checked, outermost first.
    proving: RefCell<Vec<(Type, Bound)>>,
    differentiable: HashSet<String>,
    builtin_grad: HashSet<String>,
    /// Functions marked `#[builtin(assert)]`/`#[builtin(assert_eq)]`/etc.
    /// (`stdlib::test`'s nine assertion functions); the assert kind is the
    /// function's own bare name, so no separate enum is needed.
    builtin_test_asserts: HashSet<String>,
    locals: paco_resolve::Locals,
    atoms: RefCell<HashMap<String, AtomInfo>>,
    shapes: RefCell<Vec<ShapeRow>>,
    /// Each item's own generic parameters, by the key calls record it under.
    own_generics: HashMap<String, Vec<ast::GenericParam>>,
    /// `#[broadcasts(D, T)]`: the source and target packs of a method.
    broadcasts: HashMap<String, (String, String)>,
    /// Structs with a `?b` in a field type.
    existential_structs: HashSet<String>,
}

/// What `check_bounds` does with a bound on a type written in a signature,
/// which is resolved before the methods that decide the bound are known.
#[derive(Default)]
enum DeferredBounds {
    /// Every method is known: check at once.
    #[default]
    Ready,
    /// An imported module's own check already reported it.
    Imported,
    Pending(Vec<DeferredBound>),
}

struct DeferredBound {
    bounds: Bounds,
    substitutions: HashMap<String, Type>,
    what: String,
    span: Span,
}

/// Whether values of `ty` are duplicated rather than moved. One predicate for
/// every phase: `copy_types` names the user types that derive `Copy` and the
/// type parameters in scope that are bounded by it. A `&mut T` is not `Copy`;
/// an `extern "C"` function pointer is.
fn is_copy_type(ty: &Type, copy_types: &HashSet<String>, generic_copy: &dyn Fn(&str) -> bool) -> bool {
    match ty {
        Type::Int(_)
        | Type::Float(_)
        | Type::Bool
        | Type::Char
        | Type::Unit
        | Type::Never
        | Type::Borrow { mutable: false, .. }
        | Type::RawPointer { .. }
        | Type::TypeValue(_)
        | Type::Code
        | Type::Dim(_)
        | Type::Pack(_)
        | Type::Spread(_)
        | Type::Error
        | Type::Unknown => true,
        Type::Tuple(items) => items.iter().all(|item| is_copy_type(item, copy_types, generic_copy)),
        Type::Array(args) => is_copy_type(&args[0], copy_types, generic_copy),
        Type::Struct(name, args) | Type::Enum(name, args) => {
            copy_types.contains(name) && args.iter().all(|arg| is_copy_type(arg, copy_types, generic_copy))
        }
        Type::Generic(name) => generic_copy(name),
        Type::Fn(_, _, extern_abi, ..) => extern_abi.is_some(),
        _ => false,
    }
}

/// The shared `Copy` predicate for code that has no generic bounds of its own:
/// `copy_types` holds every user type that derives `Copy` and every type
/// parameter bounded by it.
pub fn is_copy(ty: &Type, copy_types: &HashSet<String>) -> bool {
    is_copy_type(ty, copy_types, &|name| copy_types.contains(name))
}

/// Whether `ty` satisfies the prelude trait `trait_name`, which has no
/// type parameters.
fn satisfies_bound(ty: &Type, bound: &Bound, program: &Program, context: &FunctionContext<'_>) -> bool {
    program.unmet(ty, bound, Some(context)).is_ok()
}

fn satisfies(ty: &Type, trait_name: &str, program: &Program, context: Option<&FunctionContext<'_>>) -> bool {
    program.unmet(ty, &Bound::plain(trait_name), context).is_ok()
}

/// `#[task_safe]` where it vouches for nothing.
fn report_idle_task_safe(name: &str, attrs: &[ast::Attribute], reporter: &mut Reporter) {
    if let Some(attr) = attrs.iter().find(|attr| attr.name == "task_safe") {
        reporter.push(
            Diagnostic::error(
                "PACO-E0380",
                attr.span,
                format!("`#[task_safe]` on `{name}` has no effect: only a struct with a raw-pointer field needs it"),
            )
            .with_note("the compiler works out by itself which other types may cross into a task"),
        );
    }
}

fn mutable_witness(name: &str, span: Span) -> Diagnostic {
    Diagnostic::error(
        "PACO-E0345",
        span,
        format!("`{name}` is bound by `let mut`, so it cannot name a dimension: its value could change"),
    )
    .with_note(format!("bind it immutably: `let {name} = ...;`"))
}

fn check_bounds(
    bounds: &[(String, Vec<Bound>)],
    substitutions: &HashMap<String, Type>,
    what: &str,
    span: Span,
    program: &Program,
    context: Option<&FunctionContext<'_>>,
    reporter: &mut Reporter,
) {
    if context.is_none() {
        match &mut *program.deferred_bounds.borrow_mut() {
            DeferredBounds::Ready => {}
            DeferredBounds::Imported => return,
            DeferredBounds::Pending(pending) => {
                if !pending.iter().any(|other| other.span == span && other.what == what) {
                    pending.push(DeferredBound {
                        bounds: bounds.to_vec(),
                        substitutions: substitutions.clone(),
                        what: what.to_string(),
                        span,
                    });
                }
                return;
            }
        }
    }
    // A bound may name another parameter's type, as in `B: Iter<Item = A::Item>`.
    let mut substitutions = substitutions.clone();
    program.bind_projections(bounds, &mut substitutions, context.map(|context| &context.bounds));
    let substitutions = &substitutions;
    // `Self::<Iter>::max` is how a trait's default method is stored.
    let what = what.rsplit_once("Self::<").map_or(what.to_string(), |(_, method)| method.replacen('>', "", 1));
    let mut unmet: Vec<&str> = Vec::new();
    for (param, bounds) in bounds {
        let Some(ty) = substitutions.get(param) else { continue };
        // `T` lacks its own bound already: what `T::Item` lacks follows from it.
        if param.rsplit_once("::").is_some_and(|(of, _)| unmet.contains(&of)) {
            continue;
        }
        // A parameter nothing has bound yet stands for itself, unless the
        // function being checked has one of the same name.
        let open = |name: &str| {
            name.contains('#')
                || context.is_none_or(|context| name == param.as_str() && !context.generics.contains_key(name))
        };
        if matches!(ty, Type::Generic(name) if open(name)) {
            continue;
        }
        for bound in bounds {
            let mut bound = bound.substituted(substitutions);
            // What a signature's own parameter has as `A::Item` is only known where it is called.
            if context.is_none() {
                bound.assoc.retain(|(_, ty)| !type_has_foreign_generic(ty, &HashMap::new()));
            }
            let Err(note) = program.unmet(ty, &bound, context) else { continue };
            let diagnostic = Diagnostic::error(
                "PACO-E0340",
                span,
                format!("`{}` does not satisfy `{}`, required by `{param}` in `{what}`", ty.name(), bound.text()),
            );
            reporter.push(match note {
                Some(note) => diagnostic.with_note(note),
                None => diagnostic,
            });
            unmet.push(param);
            break;
        }
    }
}

#[derive(Clone, Debug)]
struct InstantiationEdge {
    caller: String,
    callee: String,
    consts: BTreeMap<String, Type>,
    span: Span,
}

/// The built-in types of one type parameter, with no declaration in Paco.
const HANDLE_TYPES: [&str; 11] = [
    "Sender",
    "Receiver",
    "JoinHandle",
    "Arc",
    GENERATOR,
    LENDING_GENERATOR,
    "Rc",
    "Cell",
    "RefCell",
    "Mutex",
    "RwLock",
];

/// The built-in types without parameters.
const PLAIN_BUILTIN_TYPES: [&str; 5] = ["SendError", "RecvError", "TcpListener", "TcpStream", "TaskPanic"];

/// The prelude types that no module declares.
pub fn builtin_types() -> impl Iterator<Item = &'static str> {
    HANDLE_TYPES.into_iter().chain(PLAIN_BUILTIN_TYPES).chain(["Code"])
}

pub const DEFAULT_INSTANTIATION_LIMIT: usize = 256;

/// `stdlib::test`'s nine `#[builtin(name)]`-tagged assertion functions; each
/// name doubles as its own "assert kind" at a call site.
pub const TEST_ASSERT_BUILTINS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "assert_true",
    "assert_false",
    "assert_some",
    "assert_none",
    "assert_ok",
    "assert_err",
];

fn instantiation_limit(function: &FnDecl) -> Option<usize> {
    function.attrs.iter().find(|attr| attr.name == "instantiation_limit").and_then(|attr| match attr.args.first() {
        Some(ast::AttributeArg::Literal(Literal::Int(limit), _)) => usize::try_from(*limit).ok(),
        _ => None,
    })
}

/// The struct, enum or `methods` block some methods are declared in.
struct Owner<'a> {
    self_ty: Type,
    params: &'a [ast::GenericParam],
    assoc_types: &'a [ast::AssocTypeDecl],
    /// Whether the type is `pub`, or `None` outside the type's own module.
    home: Option<bool>,
}

/// The structs and enums `module` declares, and whether each is `pub`.
fn declared_types(module: &Module) -> HashMap<&str, bool> {
    let declared = module.items.iter().filter_map(|item| match item {
        Item::Struct(decl) => Some((decl.name.as_str(), decl.is_pub)),
        Item::Enum(decl) => Some((decl.name.as_str(), decl.is_pub)),
        _ => None,
    });
    declared.collect()
}

/// [`Owner::home`] of a `methods` block on `target`, in a module that
/// declares `declared`. A type with no declaration belongs to the prelude.
fn home_visibility(declared: &HashMap<&str, bool>, target: &Ty, is_prelude: bool) -> Option<bool> {
    match target {
        Ty::Path(path, _) | Ty::Generic { path, .. } if path.len() == 1 && declared.contains_key(path[0].as_str()) => {
            declared.get(path[0].as_str()).copied()
        }
        _ => is_prelude.then_some(true),
    }
}

impl Program {
    fn from_module_with_imports(module: &Module, imports: &[(String, &Module)], reporter: &mut Reporter) -> Self {
        let mut program = Self {
            locals: paco_resolve::resolve_locals(
                std::iter::once(module).chain(imports.iter().map(|(_, imported)| *imported)),
            ),
            task_types: TaskTypes::new(module, imports),
            ..Self::default()
        };
        program.register_prelude();
        program.own_types = declared_types(module).into_keys().map(str::to_string).collect();
        if !program.own_types.contains(BOX) {
            program.register_box();
        }
        program.collect_trait_heads(module, imports);
        *program.deferred_bounds.borrow_mut() = DeferredBounds::Imported;
        let modules =
            || std::iter::once(("", module)).chain(imports.iter().map(|(name, module)| (name.as_str(), *module)));
        program.detached = paco_syntax::iteration::detached_iterators(modules());
        program.lending = lending_generators(modules().map(|(_, module)| module), &program.detached);
        for (qualifier, declared) in
            imports.iter().map(|(qualifier, imported)| (qualifier.as_str(), *imported)).chain([("", module)])
        {
            program.reprs.add_module(declared, qualifier);
            for item in &declared.items {
                let (name, is_copy) = match item {
                    Item::Struct(decl) => (&decl.name, decl.is_copy()),
                    Item::Enum(decl) => (&decl.name, ast::has_derive(&decl.attrs, "Copy")),
                    _ => continue,
                };
                if is_copy {
                    program.copy_types.insert(name.clone());
                    program.copy_types.insert(if qualifier.is_empty() {
                        name.clone()
                    } else {
                        format!("{qualifier}::{name}")
                    });
                }
            }
        }
        let mut imported_shapes = HashSet::new();
        for (qualifier, imported_module) in imports {
            program.import_type_shapes(imported_module, qualifier, &mut imported_shapes);
        }
        // Before the functions, whose signatures may name a trait.
        program.import_traits(imports);
        for (qualifier, imported_module) in imports {
            program.import_type_bounds(imported_module, qualifier);
        }
        for (qualifier, imported_module) in imports {
            *program.import_qualifier.borrow_mut() = (!qualifier.is_empty()).then(|| qualifier.clone());
            program.import_functions_and_methods(imported_module, qualifier, &imported_shapes, &mut Reporter::new());
            program.import_consts(imported_module, qualifier);
        }
        *program.import_qualifier.borrow_mut() = None;
        program.collect_types(module, &imported_shapes, reporter);
        *program.deferred_bounds.borrow_mut() = DeferredBounds::Pending(Vec::new());
        program.collect_type_bounds(module);
        program.collect_traits(module, reporter);
        program.check_generic_bounds_declared(module, reporter);
        // Only the prelude is checked without a prelude among its imports.
        if imports.iter().any(|(qualifier, _)| qualifier.is_empty()) {
            for span in paco_syntax::iteration::detached_claims(module) {
                reporter.push(Diagnostic::error(
                    "PACO-E0382",
                    span,
                    "`#[builtin(detached)]` is reserved for the standard library",
                ));
            }
        }
        program.validate_declared_types(module, reporter);
        program.collect_functions(module, reporter);
        program.collect_consts(module, reporter);
        let deferred = std::mem::take(&mut *program.deferred_bounds.borrow_mut());
        if let DeferredBounds::Pending(pending) = deferred {
            for DeferredBound { bounds, substitutions, what, span } in &pending {
                check_bounds(bounds, substitutions, what, *span, &program, None, reporter);
            }
        }
        program.check_impls(module, reporter);
        program.check_recursive_value_layout(reporter);
        program
    }

    fn import_type_shapes(&mut self, module: &Module, qualifier: &str, imported_shapes: &mut HashSet<String>) {
        let key = |name: &str| if qualifier.is_empty() { name.to_string() } else { format!("{qualifier}::{name}") };
        for item in &module.items {
            match item {
                Item::Struct(decl) if decl.is_pub => {
                    let qualified = key(&decl.name);
                    if self.structs.contains_key(&qualified) || self.enums.contains_key(&qualified) {
                        continue;
                    }
                    let fields: Vec<_> =
                        decl.fields.iter().map(|field| (field.name.clone(), field.ty.clone(), field.span)).collect();
                    self.structs.entry(decl.name.clone()).or_insert_with(|| StructInfo {
                        generics: ast::generic_names(&decl.generics),
                        kinds: param_kinds(&decl.generics),
                        fields: fields.clone(),
                        assoc: declared_assoc(&decl.assoc_types),
                    });
                    if decl.fields.iter().any(|field| named::ty_has_existential(&field.ty)) {
                        self.existential_structs.insert(qualified.clone());
                        self.existential_structs.insert(decl.name.clone());
                    }
                    self.structs.insert(
                        qualified.clone(),
                        StructInfo {
                            generics: ast::generic_names(&decl.generics),
                            kinds: param_kinds(&decl.generics),
                            fields,
                            assoc: declared_assoc(&decl.assoc_types),
                        },
                    );
                    let public: HashSet<String> =
                        decl.fields.iter().filter(|field| field.is_pub).map(|field| field.name.clone()).collect();
                    self.pub_fields.insert(qualified.clone(), public.clone());
                    self.pub_fields.entry(decl.name.clone()).or_insert(public);
                    imported_shapes.insert(qualified);
                }
                Item::Enum(decl) if decl.is_pub => {
                    let qualified = key(&decl.name);
                    if self.structs.contains_key(&qualified) || self.enums.contains_key(&qualified) {
                        continue;
                    }
                    let variants: Vec<_> = decl
                        .variants
                        .iter()
                        .map(|variant| VariantInfo {
                            name: variant.name.clone(),
                            fields: variant.fields.clone(),
                            span: variant.span,
                        })
                        .collect();
                    self.enums.entry(decl.name.clone()).or_insert_with(|| EnumInfo {
                        generics: ast::generic_names(&decl.generics),
                        kinds: param_kinds(&decl.generics),
                        variants: variants.clone(),
                        assoc: declared_assoc(&decl.assoc_types),
                    });
                    self.enums.insert(
                        qualified.clone(),
                        EnumInfo {
                            generics: ast::generic_names(&decl.generics),
                            kinds: param_kinds(&decl.generics),
                            variants,
                            assoc: declared_assoc(&decl.assoc_types),
                        },
                    );
                    imported_shapes.insert(qualified);
                }
                Item::Struct(decl) if !decl.is_pub => {
                    self.private_imports.insert(key(&decl.name));
                }
                Item::Enum(decl) if !decl.is_pub => {
                    self.private_imports.insert(key(&decl.name));
                }
                Item::Fn(function) if !function.is_pub => {
                    self.private_imports.insert(key(&function.name));
                }
                _ => {}
            }
        }
    }

    /// The names of the parameters of the struct or enum `key`.
    fn type_generics(&self, key: &str) -> Option<&[String]> {
        let of_struct = self.structs.get(key).map(|info| info.generics.as_slice());
        of_struct.or_else(|| self.enums.get(key).map(|info| info.generics.as_slice()))
    }

    /// The bounds on the parameters that `ty`, a type being built, leaves open,
    /// by the names they have in `ty`.
    fn open_type_bounds(&self, ty: &Type) -> Bounds {
        let (Type::Struct(key, args) | Type::Enum(key, args)) = ty else { return Vec::new() };
        let (Some(bounds), Some(names)) = (self.type_bounds.get(key), self.type_generics(key)) else {
            return Vec::new();
        };
        let mut named: HashMap<String, Type> = names.iter().cloned().zip(args.iter().cloned()).collect();
        self.bind_projections(bounds, &mut named, None);
        let open = bounds.iter().filter_map(|(param, bounds)| {
            let Some(Type::Generic(own)) = named.get(param) else { return None };
            Some((own.clone(), bounds.iter().map(|bound| bound.substituted(&named)).collect()))
        });
        open.collect()
    }

    /// The bounds of an imported module's types, which may name any type.
    fn import_type_bounds(&mut self, module: &Module, qualifier: &str) {
        *self.import_qualifier.borrow_mut() = (!qualifier.is_empty()).then(|| qualifier.to_string());
        for item in &module.items {
            let (Item::Struct(StructDecl { is_pub: true, name, generics, .. })
            | Item::Enum(EnumDecl { is_pub: true, name, generics, .. })) = item
            else {
                continue;
            };
            let bounds = self.resolve_bounds(generics, &generic_substitutions(&ast::generic_names(generics)));
            if !qualifier.is_empty() {
                self.type_bounds.entry(format!("{qualifier}::{name}")).or_insert_with(|| bounds.clone());
            }
            self.type_bounds.entry(name.clone()).or_insert(bounds);
        }
        *self.import_qualifier.borrow_mut() = None;
    }

    fn collect_type_bounds(&mut self, module: &Module) {
        for item in &module.items {
            let (Item::Struct(StructDecl { name, generics, .. }) | Item::Enum(EnumDecl { name, generics, .. })) = item
            else {
                continue;
            };
            let bounds = self.resolve_bounds(generics, &generic_substitutions(&ast::generic_names(generics)));
            self.type_bounds.insert(name.clone(), bounds);
        }
    }

    fn import_functions_and_methods(
        &mut self,
        module: &Module,
        qualifier: &str,
        imported_shapes: &HashSet<String>,
        reporter: &mut Reporter,
    ) {
        let key = |name: &str| if qualifier.is_empty() { name.to_string() } else { format!("{qualifier}::{name}") };
        let declared = declared_types(module);
        for item in &module.items {
            match item {
                Item::Struct(StructDecl { is_pub: true, name, generics, methods, assoc_types, .. })
                | Item::Enum(EnumDecl { is_pub: true, name, generics, methods, assoc_types, .. })
                    if imported_shapes.contains(&key(name)) =>
                {
                    let is_enum = matches!(item, Item::Enum(_));
                    let mut names = vec![key(name)];
                    // The bare name of a prelude type keeps the prelude's methods.
                    if !qualifier.is_empty() && !self.prelude_types.contains(name) {
                        names.push(name.clone());
                    }
                    for name in names {
                        let owner = Owner {
                            self_ty: nominal_self_type(&name, generics, is_enum),
                            params: generics,
                            assoc_types,
                            home: Some(true),
                        };
                        self.import_attached_functions(&name, &owner, methods, reporter);
                    }
                }
                Item::Fn(function) if function.is_pub => {
                    let qualified = key(&function.name);
                    if self.functions.contains_key(&qualified) {
                        continue;
                    }
                    let bounds = self.record_bounds(qualified.clone(), &[], function, None, &[]);
                    let signature = self.function_sig(function, None, &[], &bounds, &[], reporter);
                    if let Some(limit) = instantiation_limit(function) {
                        self.instantiation_limits.insert(qualified.clone(), limit);
                    }
                    self.register_function_attrs(qualified.clone(), function);
                    if function.is_iter {
                        self.iter_functions.insert(qualified.clone());
                    }
                    self.functions.insert(qualified, signature);
                }
                Item::Methods(block) if block.trait_ref.is_some() => self.collect_impl(block, false, reporter),
                Item::Methods(block) => {
                    let env = self.params_env(&block.generics);
                    let target_ty = self.ty_from_ast(&block.target, &env, reporter);
                    if let Some(type_name) = target_type_name(&target_ty)
                        && !(type_name == BOX && self.own_types.contains(BOX))
                    {
                        let owner = Owner {
                            home: home_visibility(&declared, &block.target, qualifier.is_empty()),
                            self_ty: target_ty,
                            params: &block.generics,
                            assoc_types: &[],
                        };
                        if owner.home.is_none() {
                            for method in &block.methods {
                                let key = (type_name.clone(), method.name.clone());
                                self.added_by.entry(key).or_default().push(qualifier.to_string());
                            }
                        }
                        self.import_attached_functions(&type_name, &owner, &block.methods, reporter);
                    }
                }
                _ => {}
            }
        }
    }

    fn import_consts(&mut self, module: &Module, qualifier: &str) {
        let home = match qualifier {
            "" => module.name.as_ref().map_or("core", |name| name.name.as_str()),
            _ => qualifier,
        };
        for item in &module.items {
            let (owner, consts) = match item {
                Item::Const(decl) => (None, std::slice::from_ref(decl)),
                Item::Struct(decl) => (Some(decl.name.clone()), decl.consts.as_slice()),
                Item::Enum(decl) => (Some(decl.name.clone()), decl.consts.as_slice()),
                Item::Methods(block) if !block.consts.is_empty() => {
                    let env = self.params_env(&block.generics);
                    let target = self.ty_from_ast(&block.target, &env, &mut Reporter::new());
                    let Some(owner) = target_type_name(&target) else { continue };
                    (Some(owner), block.consts.as_slice())
                }
                _ => continue,
            };
            for decl in consts {
                self.const_names.insert(decl.name.clone());
                let ty = self.ty_from_ast(&decl.ty, &HashMap::new(), &mut Reporter::new());
                let local = match &owner {
                    None => decl.name.clone(),
                    Some(owner) => {
                        let owner = owner.strip_prefix(&format!("{qualifier}::")).unwrap_or(owner);
                        format!("{owner}::{}", decl.name)
                    }
                };
                let constant = ImportedConst { ty, path: format!("{home}::{local}"), is_pub: decl.is_pub };
                if !qualifier.is_empty() {
                    self.imported_consts.entry(format!("{qualifier}::{local}")).or_insert_with(|| constant.clone());
                }
                if owner.is_some() {
                    self.imported_consts.entry(local).or_insert(constant);
                }
            }
        }
    }

    fn import_attached_functions(
        &mut self,
        type_name: &str,
        owner: &Owner<'_>,
        methods: &[FnDecl],
        reporter: &mut Reporter,
    ) {
        for method in methods {
            let key = (type_name.to_string(), method.name.clone());
            if self.methods.contains_key(&key) || self.associated.contains_key(&key) {
                continue;
            }
            let signature = self.attached_signature(type_name, owner, method, reporter);
            if let Some(limit) = instantiation_limit(method) {
                self.instantiation_limits.insert(format!("{type_name}::{}", method.name), limit);
            }
            self.mark_uncounted(type_name, method, owner.home);
            let target = if signature.receiver.is_some() { &mut self.methods } else { &mut self.associated };
            target.insert(key, signature);
        }
    }

    /// The signature of a method `owner` declares, whose bounds and `Self`
    /// type are recorded with it.
    fn attached_signature(
        &mut self,
        type_name: &str,
        owner: &Owner<'_>,
        method: &FnDecl,
        reporter: &mut Reporter,
    ) -> FunctionSig {
        let env = self.self_env(owner.params, owner.self_ty.clone(), owner.assoc_types);
        let assoc: Vec<(String, Type)> = declared_assoc(owner.assoc_types)
            .iter()
            .map(|(name, ty)| (name.clone(), self.ty_from_ast(ty, &env, &mut Reporter::new())))
            .collect();
        let key = format!("{type_name}::{}", method.name);
        let bounds = self.record_bounds(key, owner.params, method, Some(&owner.self_ty), &assoc);
        self.templates.insert((type_name.to_string(), method.name.clone()), owner.self_ty.clone());
        self.record_block_params(type_name, method, owner.params);
        self.function_sig(method, Some(owner.self_ty.clone()), owner.params, &bounds, &assoc, reporter)
    }

    fn record_block_params(&mut self, type_name: &str, method: &FnDecl, params: &[ast::GenericParam]) {
        let kinds = param_kinds(params);
        if kinds.iter().any(|kind| *kind != ParamKind::Type) {
            let params = ast::generic_names(params).into_iter().zip(kinds).collect();
            self.block_params.insert((type_name.to_string(), method.name.clone()), params);
        }
    }

    fn is_private_import(&self, qualified_name: &str) -> bool {
        self.private_imports.contains(qualified_name)
    }

    /// RFC 0013, the prelude: types/functions with no source declaration.
    fn register_prelude(&mut self) {
        self.register_prelude_structs();
        self.register_prelude_generic_builtins();
        self.register_prelude_comptime_builtins();
        self.register_prelude_to_string_builtins();
        self.register_prelude_arg_builtins();
        self.register_prelude_string_builtins();
        self.register_prelude_string_bytes_builtins();
        self.register_prelude_runtime_builtins();
        self.register_prelude_pointer_builtins();
        self.register_prelude_tcp();
        self.register_prelude_system();
        self.register_prelude_handle_methods();
        self.register_prelude_task_panic_methods();
        self.register_shared_cells();
        // `phase-9-comptime` Decision 7: concatenates a dynamically-built
        // list of expression-shaped `Code` fragments, joined by `sep` as
        // raw code between each pair, into one `Code`.
        self.associated.insert(
            ("Code".to_string(), "join".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Struct("Vec".to_string(), vec![Type::Code]), Type::String],
                body_params: vec![Type::Struct("Vec".to_string(), vec![Type::Code]), Type::String],
                return_ty: Type::Code,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
        // The identifier expression `name`, to bind or read a name a
        // derive makes up (`a0`, `a1`, ...).
        self.associated.insert(
            ("Code".to_string(), "ident".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::String],
                body_params: vec![Type::String],
                return_ty: Type::Code,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
    }

    /// The prelude's built-in generic handle types and its field-less
    /// error/network types.
    fn register_prelude_structs(&mut self) {
        for name in HANDLE_TYPES {
            self.register_handle_struct(name);
        }
        for name in PLAIN_BUILTIN_TYPES {
            self.prelude_types.insert(name.to_string());
            self.structs.insert(
                name.to_string(),
                StructInfo { generics: Vec::new(), kinds: Vec::new(), fields: Vec::new(), assoc: Vec::new() },
            );
        }
    }

    fn register_prelude_generic_builtins(&mut self) {
        self.functions.insert(
            "channel".to_string(),
            FunctionSig {
                written: Spelling { names: Rc::from(["capacity".to_string()]), ..Spelling::default() },
                generics: vec!["T".to_string()],
                params: vec![Type::Int(IntWidth::I64)],
                body_params: vec![Type::Int(IntWidth::I64)],
                return_ty: Type::Tuple(vec![
                    Type::Struct("Sender".to_string(), vec![Type::Generic("T".to_string())]),
                    Type::Struct("Receiver".to_string(), vec![Type::Generic("T".to_string())]),
                ]),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        // Placeholder only: `[]T` has no literal-construction syntax yet
        // (design.md's Non-Goals — array/slice literal syntax is left to
        // whichever change adds it, most likely `phase-12-standard-
        // library`). This exists solely so `arrays-and-slices`' own
        // verification (type-checking, borrow-checking, codegen tests) can
        // construct a `[]T` value to index into at all. Not a considered
        // general construction API — delete or supersede it, don't build
        // on it as if it were designed.
        let element = vec![
            Type::Borrow { mutable: true, ty: Box::new(Type::Slice(Box::new(Type::Generic("T".to_string())))) },
            Type::Int(IntWidth::I64),
        ];
        self.functions.insert(
            "slice_sort_native".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: vec!["T".to_string()],
                params: element.clone(),
                body_params: element.clone(),
                return_ty: Type::Bool,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        // Moves `xs[i]` out and leaves zeros in its slot, which every type
        // drops as nothing: how a collection hands over an element without
        // cloning it.
        self.functions.insert(
            "slice_take".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: vec!["T".to_string()],
                params: element.clone(),
                body_params: element,
                return_ty: Type::Generic("T".to_string()),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        // Puts `value` in `*dest` and returns what was there, dropping neither.
        let replaced = vec![
            Type::Borrow { mutable: true, ty: Box::new(Type::Generic("T".to_string())) },
            Type::Generic("T".to_string()),
        ];
        self.functions.insert(
            "value_replace".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: vec!["T".to_string()],
                params: replaced.clone(),
                body_params: replaced,
                return_ty: Type::Generic("T".to_string()),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.functions.insert(arrays::ZEROED.to_string(), arrays::zeroed_signature());
        self.functions.insert(
            "slice_of_zeros".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: vec!["T".to_string()],
                params: vec![Type::Int(IntWidth::I64)],
                body_params: vec![Type::Int(IntWidth::I64)],
                return_ty: Type::Slice(Box::new(Type::Generic("T".to_string()))),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
    }

    fn register_prelude_comptime_builtins(&mut self) {
        // `phase-9-comptime` Decision 6: type introspection. `FieldInfo`
        // is a real prelude struct (`stdlib/core/comptime.paco`, injected the
        // same way `Vec`/`Map`/etc. are, RFC 0013, the prelude) — these two entries
        // only register the *builtins*' own signatures; `FieldInfo`'s own
        // shape is declared there, not here.
        self.functions.insert(
            "fields_of".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                body_params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                return_ty: Type::Struct("FieldIter".to_string(), Vec::new()),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "variants_of".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                body_params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                return_ty: Type::Struct("VariantIter".to_string(), Vec::new()),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "is_enum".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                body_params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                return_ty: Type::Bool,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "type_name".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                body_params: vec![Type::TypeValue(Box::new(Type::Unknown))],
                return_ty: Type::String,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
        // `phase-9-comptime` Decision 7: renders a `Code`'s spliced content
        // back to Paco source text — needed to observe/compare `quote { .. }`
        // output (tasks 5.3/5.4's own tests) and, later, for diagnostics
        // that reference generated code.
        self.functions.insert(
            "code_to_string".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Code],
                body_params: vec![Type::Code],
                return_ty: Type::String,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: true,
                extern_abi: None,
            },
        );
    }

    /// `string_concat` and the primitive `*_to_string` conversions.
    fn register_prelude_to_string_builtins(&mut self) {
        self.functions.insert(
            "string_concat".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                ],
                body_params: vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                ],
                return_ty: Type::String,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        for (name, params) in [
            ("uint_to_string", vec![Type::Int(IntWidth::U64)]),
            ("int_to_string", vec![Type::Int(IntWidth::I64)]),
            ("bool_to_string", vec![Type::Bool]),
            ("float_to_string", vec![Type::Float(FloatWidth::F64)]),
            ("float_to_fixed", vec![Type::Float(FloatWidth::F64), Type::Int(IntWidth::I64)]),
            ("char_to_string", vec![Type::Char]),
        ] {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    body_params: params.clone(),
                    params,
                    return_ty: Type::String,
                    receiver: None,
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    fn register_prelude_arg_builtins(&mut self) {
        self.functions.insert(
            "arg_count".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: Vec::new(),
                body_params: Vec::new(),
                return_ty: Type::Int(IntWidth::I64),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "arg_at".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Int(IntWidth::I64)],
                body_params: vec![Type::Int(IntWidth::I64)],
                return_ty: Type::String,
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
    }

    fn register_prelude_string_builtins(&mut self) {
        self.functions.insert(
            "string_len_bytes".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Borrow { mutable: false, ty: Box::new(Type::String) }],
                body_params: vec![Type::Borrow { mutable: false, ty: Box::new(Type::String) }],
                return_ty: Type::Int(IntWidth::I64),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "string_char_at".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Borrow { mutable: false, ty: Box::new(Type::String) }, Type::Int(IntWidth::I64)],
                body_params: vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                    Type::Int(IntWidth::I64),
                ],
                return_ty: Type::Enum("Option".to_string(), vec![Type::Char]),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "string_next_char_boundary".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Borrow { mutable: false, ty: Box::new(Type::String) }, Type::Int(IntWidth::I64)],
                body_params: vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                    Type::Int(IntWidth::I64),
                ],
                return_ty: Type::Int(IntWidth::I64),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.functions.insert(
            "string_byte_at".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Borrow { mutable: false, ty: Box::new(Type::String) }, Type::Int(IntWidth::I64)],
                body_params: vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::String) },
                    Type::Int(IntWidth::I64),
                ],
                return_ty: Type::Enum("Option".to_string(), vec![Type::Int(IntWidth::I64)]),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
    }

    fn register_prelude_string_bytes_builtins(&mut self) {
        let string_ref = Type::Borrow { mutable: false, ty: Box::new(Type::String) };
        let bytes = Type::Slice(Box::new(Type::Int(IntWidth::U8)));
        let builtins = [
            ("string_as_bytes", vec![string_ref.clone()], Type::Borrow { mutable: false, ty: Box::new(bytes.clone()) }),
            ("string_to_bytes", vec![string_ref.clone()], bytes.clone()),
            (
                "string_from_bytes",
                vec![
                    Type::Borrow { mutable: false, ty: Box::new(bytes.clone()) },
                    Type::Int(IntWidth::I64),
                    Type::Int(IntWidth::I64),
                ],
                Type::Enum("Option".to_string(), vec![Type::String]),
            ),
            (
                "bytes_write_string",
                vec![Type::Borrow { mutable: true, ty: Box::new(bytes) }, Type::Int(IntWidth::I64), string_ref.clone()],
                Type::Bool,
            ),
            (
                "string_join",
                vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::Slice(Box::new(Type::String))) },
                    string_ref.clone(),
                ],
                Type::String,
            ),
            (
                "string_join_borrowed",
                vec![
                    Type::Borrow { mutable: false, ty: Box::new(Type::Slice(Box::new(string_ref.clone()))) },
                    string_ref.clone(),
                ],
                Type::String,
            ),
            ("string_hash", vec![string_ref.clone(), Type::Int(IntWidth::U64)], Type::Int(IntWidth::U64)),
            (
                "string_parse_float",
                vec![string_ref],
                Type::Enum("Option".to_string(), vec![Type::Float(FloatWidth::F64)]),
            ),
        ];
        for (name, params, return_ty) in builtins {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: params.clone(),
                    body_params: params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
        let string_ref = Type::Borrow { mutable: false, ty: Box::new(Type::String) };
        let params = vec![string_ref.clone(), Type::Int(IntWidth::I64), Type::Int(IntWidth::I64)];
        self.functions.insert(
            "string_slice_utf8".to_string(),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: params.clone(),
                body_params: params,
                return_ty: Type::Enum("Option".to_string(), vec![string_ref]),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
    }

    fn register_prelude_runtime_builtins(&mut self) {
        let string_ref = Type::Borrow { mutable: false, ty: Box::new(Type::String) };
        let string_mut = Type::Borrow { mutable: true, ty: Box::new(Type::String) };
        let bytes = Type::Slice(Box::new(Type::Int(IntWidth::U8)));
        let bytes_ref = Type::Borrow { mutable: false, ty: Box::new(bytes) };
        let u64_ty = Type::Int(IntWidth::U64);
        let i32_ty = Type::Int(IntWidth::I32);
        let scope = Type::Borrow { mutable: false, ty: Box::new(Type::Struct("Scope".to_string(), Vec::new())) };
        let safe_builtins = [
            ("stderr_write", vec![Type::String], Type::Unit),
            ("rt_sleep_ns", vec![u64_ty.clone()], Type::Unit),
            ("rt_hash_seed", Vec::new(), u64_ty.clone()),
            ("rt_monotonic_ns", Vec::new(), u64_ty.clone()),
            ("rt_wall_ns", Vec::new(), u64_ty.clone()),
            ("rt_scope_open", Vec::new(), u64_ty.clone()),
            ("rt_scope_select", vec![scope.clone()], Type::Unit),
            ("rt_scope_limit", vec![scope.clone(), u64_ty.clone()], Type::Unit),
            ("rt_scope_deadline", vec![scope.clone(), u64_ty.clone()], Type::Unit),
            ("rt_scope_cancel", vec![scope.clone()], Type::Unit),
            ("rt_scope_wait", vec![scope], Type::Enum("Option".to_string(), vec![Type::String])),
            ("rt_cancelled", Vec::new(), Type::Bool),
            ("rt_next_stack", vec![u64_ty.clone()], Type::Unit),
            ("rt_exit", vec![i32_ty.clone()], Type::Unit),
            ("fs_read_to_string", vec![string_ref.clone(), string_mut.clone()], i32_ty.clone()),
            ("fs_write_string", vec![string_ref.clone(), string_ref.clone()], i32_ty.clone()),
            ("stdin_read_to_string", vec![string_mut.clone()], i32_ty.clone()),
            ("stdin_read_line", vec![string_mut], i32_ty.clone()),
            ("stdout_write_string", vec![string_ref.clone()], i32_ty.clone()),
            ("stdout_write_bytes", vec![bytes_ref], i32_ty.clone()),
            ("stdout_flush", Vec::new(), i32_ty.clone()),
            ("stderr_write_string", vec![string_ref], i32_ty),
        ];
        for (name, params, return_ty) in safe_builtins {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: params.clone(),
                    body_params: params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
        let i32_ty = Type::Int(IntWidth::I32);
        // The caller vouches for the descriptor, and for the scope's address.
        let unsafe_builtins = [
            ("rt_wait_fd", vec![i32_ty.clone(), i32_ty.clone()], i32_ty),
            ("rt_scope_close", vec![u64_ty], Type::Unit),
        ];
        for (name, params, return_ty) in unsafe_builtins {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: params.clone(),
                    body_params: params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: true,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    fn register_prelude_pointer_builtins(&mut self) {
        for (name, mutable) in [("slice_as_ptr", false), ("slice_as_mut_ptr", true)] {
            self.functions.insert(name.to_string(), declared::slice_pointer(mutable));
        }
    }

    /// The TCP intrinsics `stdlib::net` wraps. A fallible one returns
    /// `Result<T, i64>`, whose error is a code `rt_os_error_kind` and
    /// `rt_os_error_message` describe.
    fn register_prelude_tcp(&mut self) {
        let listener = Type::Struct("TcpListener".to_string(), Vec::new());
        let stream = Type::Struct("TcpStream".to_string(), Vec::new());
        let borrow = |ty: &Type| Type::Borrow { mutable: false, ty: Box::new(ty.clone()) };
        let or_code = |ok: Type| Type::Enum("Result".to_string(), vec![ok, Type::Int(IntWidth::I64)]);
        let i64_ty = Type::Int(IntWidth::I64);
        let bytes = Type::Slice(Box::new(Type::Int(IntWidth::U8)));
        let builtins = [
            ("rt_tcp_listen", vec![borrow(&Type::String), i64_ty.clone()], or_code(listener.clone())),
            ("rt_tcp_port", vec![borrow(&listener)], i64_ty.clone()),
            ("rt_tcp_stop_listening", vec![borrow(&listener)], Type::Unit),
            (
                "rt_tcp_connect",
                vec![borrow(&Type::String), i64_ty.clone(), Type::Int(IntWidth::U64)],
                or_code(stream.clone()),
            ),
            ("rt_tcp_accept", vec![borrow(&listener)], or_code(stream.clone())),
            ("rt_tcp_read", vec![borrow(&stream), i64_ty.clone()], or_code(bytes.clone())),
            ("rt_tcp_read_string", vec![borrow(&stream), i64_ty.clone()], or_code(Type::String)),
            ("rt_tcp_write", vec![borrow(&stream), borrow(&bytes)], or_code(Type::Unit)),
            ("rt_tcp_set_deadline", vec![borrow(&stream), i64_ty.clone()], Type::Unit),
            ("rt_tcp_close", vec![borrow(&stream)], Type::Unit),
            ("rt_tls_start", vec![borrow(&stream), borrow(&Type::String)], or_code(Type::Unit)),
            ("rt_os_error_kind", vec![i64_ty.clone()], i64_ty.clone()),
            ("rt_os_error_message", vec![i64_ty], Type::String),
        ];
        for (name, params, return_ty) in builtins {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: params.clone(),
                    body_params: params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    /// The intrinsics that `stdlib::fs`, `stdlib::process`, `stdlib::env` and
    /// `stdlib::path` wrap. A fallible one
    /// returns `Result<T, i64>`, with the error codes of the TCP ones.
    fn register_prelude_system(&mut self) {
        let borrow = |ty: &Type| Type::Borrow { mutable: false, ty: Box::new(ty.clone()) };
        let or_code = |ok: Type| Type::Enum("Result".to_string(), vec![ok, Type::Int(IntWidth::I64)]);
        let path = borrow(&Type::String);
        let strings = Type::Slice(Box::new(Type::String));
        let bytes = Type::Slice(Box::new(Type::Int(IntWidth::U8)));
        let (i64_ty, u64_ty) = (Type::Int(IntWidth::I64), Type::Int(IntWidth::U64));
        let maybe_text = Type::Enum("Option".to_string(), vec![Type::String]);
        let environment = [
            ("rt_env_var", vec![path.clone()], maybe_text.clone()),
            ("rt_env_current_dir", Vec::new(), or_code(Type::String)),
            ("rt_env_current_exe", Vec::new(), or_code(Type::String)),
            ("rt_env_os", Vec::new(), Type::String),
            ("rt_env_arch", Vec::new(), Type::String),
            ("rt_path_join", vec![path.clone(), path.clone()], Type::String),
            ("rt_path_is_absolute", vec![path.clone()], Type::Bool),
            ("rt_path_part", vec![path.clone(), i64_ty.clone()], maybe_text),
            ("rt_path_split_list", vec![path.clone()], strings.clone()),
        ];
        let builtins = [
            ("rt_fs_read", vec![path.clone()], bytes.clone()),
            ("rt_fs_write", vec![path.clone(), borrow(&bytes)], Type::Unit),
            ("rt_fs_list", vec![path.clone()], strings.clone()),
            ("rt_fs_create_dir", vec![path.clone()], Type::Unit),
            ("rt_fs_create_new_dir", vec![path.clone()], Type::Unit),
            ("rt_fs_remove_file", vec![path.clone()], Type::Unit),
            ("rt_fs_remove_dir_all", vec![path.clone()], Type::Unit),
            ("rt_fs_rename", vec![path.clone(), path.clone()], Type::Unit),
            ("rt_fs_metadata", vec![path.clone()], Type::Tuple(vec![i64_ty.clone(), i64_ty.clone(), u64_ty])),
            ("rt_fs_canonical", vec![path.clone()], Type::String),
            ("rt_fs_set_executable", vec![path], Type::Unit),
        ];
        // The program with its arguments, the variables, the directory.
        let command = vec![borrow(&strings), borrow(&strings), borrow(&Type::String)];
        let with = |more: &[Type]| [command.as_slice(), more].concat();
        let process = [
            (
                "rt_process_run",
                with(&[borrow(&Type::String), i64_ty.clone()]),
                or_code(Type::Tuple(vec![i64_ty.clone(), i64_ty.clone(), bytes.clone(), bytes])),
            ),
            ("rt_process_replace", with(std::slice::from_ref(&i64_ty)), i64_ty),
        ];
        let builtins = builtins.map(|(name, params, ok)| (name, params, or_code(ok)));
        for (name, params, return_ty) in builtins.into_iter().chain(process).chain(environment) {
            self.functions.insert(
                name.to_string(),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: params.clone(),
                    body_params: params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    /// Methods on the prelude's channel, task and generator handles.
    fn register_prelude_handle_methods(&mut self) {
        let sender_self = Type::Struct("Sender".to_string(), vec![Type::Generic("T".to_string())]);
        let receiver_self = Type::Struct("Receiver".to_string(), vec![Type::Generic("T".to_string())]);
        self.methods.insert(
            ("Sender".to_string(), "send".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: vec![Type::Generic("T".to_string())],
                body_params: vec![sender_self.clone(), Type::Generic("T".to_string())],
                return_ty: Type::Enum(
                    "Result".to_string(),
                    vec![Type::Unit, Type::Struct("SendError".to_string(), Vec::new())],
                ),
                receiver: Some(Receiver { mutable: false, by_value: false }),
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        for (name, return_ty) in [("close", Type::Unit), ("clone", sender_self.clone())] {
            self.methods.insert(
                ("Sender".to_string(), name.to_string()),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: Vec::new(),
                    body_params: vec![sender_self.clone()],
                    return_ty,
                    receiver: Some(Receiver { mutable: false, by_value: false }),
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
        self.methods.insert(
            ("Receiver".to_string(), "recv".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: Vec::new(),
                body_params: vec![receiver_self],
                return_ty: Type::Enum(
                    "Result".to_string(),
                    vec![Type::Generic("T".to_string()), Type::Struct("RecvError".to_string(), Vec::new())],
                ),
                receiver: Some(Receiver { mutable: false, by_value: false }),
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        // `for value in rx` drives the receiver through `next`, as the spec's
        // channel example does; `recv`'s `Err` (the channel is closed and
        // empty) is the iterator's `None`.
        self.methods.insert(
            ("Receiver".to_string(), "next".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: Vec::new(),
                body_params: vec![Type::Struct("Receiver".to_string(), vec![Type::Generic("T".to_string())])],
                return_ty: Type::Enum("Option".to_string(), vec![Type::Generic("T".to_string())]),
                receiver: Some(Receiver { mutable: true, by_value: false }),
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        self.methods.insert(
            ("JoinHandle".to_string(), "join".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: Vec::new(),
                params: Vec::new(),
                body_params: vec![Type::Struct("JoinHandle".to_string(), vec![Type::Generic("T".to_string())])],
                return_ty: Type::Enum(
                    "Result".to_string(),
                    vec![Type::Generic("T".to_string()), Type::Struct("TaskPanic".to_string(), Vec::new())],
                ),
                receiver: Some(Receiver { mutable: false, by_value: true }),
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
        for (name, mutable) in [(GENERATOR, false), (LENDING_GENERATOR, true)] {
            self.methods.insert(
                (name.to_string(), "next".to_string()),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: Vec::new(),
                    body_params: vec![Type::Struct(name.to_string(), vec![Type::Generic("T".to_string())])],
                    return_ty: Type::Enum("Option".to_string(), vec![Type::Generic("T".to_string())]),
                    receiver: Some(Receiver { mutable, by_value: false }),
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    /// A `TaskPanic` is read through these methods, never through its fields.
    fn register_prelude_task_panic_methods(&mut self) {
        for (name, return_ty) in [("message", Type::String), ("is_cancelled", Type::Bool)] {
            self.methods.insert(
                ("TaskPanic".to_string(), name.to_string()),
                FunctionSig {
                    written: Spelling::default(),
                    generics: Vec::new(),
                    params: Vec::new(),
                    body_params: vec![Type::Struct("TaskPanic".to_string(), Vec::new())],
                    return_ty,
                    receiver: Some(Receiver { mutable: false, by_value: false }),
                    requires_unsafe: false,
                    requires_comptime: false,
                    extern_abi: None,
                },
            );
        }
    }

    /// `Box<T>`; the rest of its methods are written in `stdlib::core`.
    fn register_box(&mut self) {
        self.register_handle_struct(BOX);
        let value = Type::Generic("T".to_string());
        self.associated.insert(
            (BOX.to_string(), "new".to_string()),
            FunctionSig {
                written: Spelling::default(),
                generics: vec!["T".to_string()],
                params: vec![value.clone()],
                body_params: vec![value.clone()],
                return_ty: Type::Struct(BOX.to_string(), vec![value]),
                receiver: None,
                requires_unsafe: false,
                requires_comptime: false,
                extern_abi: None,
            },
        );
    }

    /// A built-in type of one type parameter, with no fields to name.
    fn register_handle_struct(&mut self, name: &str) {
        self.prelude_types.insert(name.to_string());
        self.structs.insert(
            name.to_string(),
            StructInfo {
                generics: vec!["T".to_string()],
                kinds: vec![ParamKind::Type],
                fields: Vec::new(),
                assoc: Vec::new(),
            },
        );
    }

    /// Declares every constant, then checks the initializers: one may name a
    /// constant declared further down.
    fn collect_consts(&mut self, module: &Module, reporter: &mut Reporter) {
        let mut declared = Vec::new();
        for item in &module.items {
            let (owner, consts) = match item {
                Item::Const(decl) => (None, std::slice::from_ref(decl)),
                Item::Struct(decl) => (Some(decl.name.clone()), decl.consts.as_slice()),
                Item::Enum(decl) => (Some(decl.name.clone()), decl.consts.as_slice()),
                Item::Methods(block) if !block.consts.is_empty() => {
                    let generics = self.params_env(&block.generics);
                    let target_ty = self.ty_from_ast(&block.target, &generics, reporter);
                    let Some(type_name) = target_type_name(&target_ty) else { continue };
                    (Some(type_name), block.consts.as_slice())
                }
                _ => continue,
            };
            for decl in consts {
                if let Some(name) = self.declare_const(decl, owner.as_deref(), reporter) {
                    declared.push((name, decl));
                }
            }
        }
        for (_, decl) in &declared {
            self.check_const(decl, reporter);
        }
        self.check_const_cycles(&declared, reporter);
    }

    /// The name of the constant among the module's own: `NAME`, or
    /// `Type::NAME` for a type's.
    fn declare_const(&mut self, decl: &ConstDecl, owner: Option<&str>, reporter: &mut Reporter) -> Option<String> {
        let key = owner.map(|owner| (owner.to_string(), decl.name.clone()));
        let is_duplicate = match &key {
            None => self.consts.contains_key(&decl.name),
            Some(key) => self.assoc_consts.contains_key(key),
        };
        if is_duplicate {
            reporter.push(Diagnostic::error("PACO-E0317", decl.span, format!("duplicate constant `{}`", decl.name)));
            return None;
        }
        let ty = self.ty_from_ast(&decl.ty, &HashMap::new(), reporter);
        self.const_types.borrow_mut().insert(&decl.value, ty.clone());
        Some(match key {
            None => {
                self.consts.insert(decl.name.clone(), ConstInfo { ty });
                decl.name.clone()
            }
            Some(key) => {
                let name = format!("{}::{}", key.0, key.1);
                self.const_names.insert(decl.name.clone());
                self.assoc_consts.insert(key, ConstInfo { ty });
                name
            }
        })
    }

    fn check_const(&self, decl: &ConstDecl, reporter: &mut Reporter) {
        let declared_ty = self.const_types.borrow().get(&decl.value).expect("a declared constant has a type").clone();
        // Two passes, like a function body: the first solves the open `let`s
        // and closure parameters that the second one checks.
        let mut first_pass = Reporter::new();
        let recorded = self.instantiations.borrow().len();
        let (closure_params, solved_lets) =
            self.check_initializer(decl, &declared_ty, NodeMap::new(), NodeMap::new(), &mut first_pass);
        if closure_params.is_empty() && solved_lets.is_empty() {
            first_pass.diagnostics().iter().for_each(|diagnostic| reporter.push(diagnostic.clone()));
        } else {
            self.instantiations.borrow_mut().truncate(recorded);
            self.check_initializer(decl, &declared_ty, closure_params, solved_lets, reporter);
        }
        if !self.is_evaluable_at_compile_time(&decl.value) {
            reporter.push(Diagnostic::error(
                "PACO-E0318",
                decl.span,
                "const initializer is not evaluable at compile time",
            ));
        }
    }

    /// Reports each constant whose own value its initializer needs.
    fn check_const_cycles(&self, declared: &[(String, &ConstDecl)], reporter: &mut Reporter) {
        let uses: HashMap<&str, Vec<String>> =
            declared.iter().map(|(name, decl)| (name.as_str(), self.consts_used(&decl.value))).collect();
        for (name, decl) in declared {
            let mut seen = HashSet::new();
            let mut pending: Vec<&String> = uses[name.as_str()].iter().collect();
            while let Some(used) = pending.pop() {
                if used == name {
                    let message = format!("the value of constant `{name}` depends on itself");
                    reporter.push(Diagnostic::error("PACO-E0383", decl.span, message));
                    break;
                }
                if seen.insert(used) {
                    pending.extend(uses.get(used.as_str()).into_iter().flatten());
                }
            }
        }
    }

    /// The constants of this module `initializer` names.
    fn consts_used(&self, initializer: &Expr) -> Vec<String> {
        struct Uses<'a>(&'a Program, Vec<String>);
        impl ast::Visit for Uses<'_> {
            fn visit_expr(&mut self, expr: &Expr) {
                if let Expr::Ident(name, _) = expr
                    && self.0.consts.contains_key(name)
                    && self.0.locals.expr(expr).is_none()
                {
                    self.1.push(name.clone());
                }
                if let Some(ConstPath::Own(name)) = self.0.const_paths.borrow().get(expr) {
                    self.1.push(name.clone());
                }
                ast::walk_expr(self, expr);
            }
        }
        let mut uses = Uses(self, Vec::new());
        ast::Visit::visit_expr(&mut uses, initializer);
        uses.1
    }

    fn check_initializer(
        &self,
        decl: &ConstDecl,
        declared_ty: &Type,
        closure_params: NodeMap<Vec<Type>>,
        solved_lets: NodeMap<Type>,
        reporter: &mut Reporter,
    ) -> (NodeMap<Vec<Type>>, NodeMap<Type>) {
        let second_pass = !closure_params.is_empty() || !solved_lets.is_empty();
        take_open_solutions();
        let mut context = FunctionContext {
            captured_scopes: 0,
            frozen_scopes: 0,
            borrows_self: false,
            scopes: vec![HashMap::new()],
            expected_return: &Type::Unit,
            loops: Vec::new(),
            in_unsafe: false,
            in_iter: false,
            in_comptime: true,
            generics: HashMap::new(),
            const_values: HashMap::new(),
            item: decl.name.clone(),
            bounds: HashMap::new(),
            closure_params,
            unresolved_closure_params: Vec::new(),
            open_lets: OpenLets { solved: solved_lets, ..Default::default() },
            dims: Default::default(),
        };
        named::set_hint(&decl.value, declared_ty.clone(), &mut context);
        let actual_ty = infer_expr(&decl.value, self, &mut context, reporter);
        if !compatible(&actual_ty, declared_ty) {
            reporter.push(mismatch_diagnostic(decl.span, "", declared_ty, &actual_ty));
        }
        report_unresolved_closure_params(&context, reporter);
        let solved = solve_open_lets(&mut context, second_pass, self, reporter);
        (context.closure_params, solved)
    }

    fn is_evaluable_at_compile_time(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Literal(_, _) => true,
            Expr::Unary { expr, .. } => self.is_evaluable_at_compile_time(expr),
            Expr::Binary { left, right, .. } => {
                self.is_evaluable_at_compile_time(left) && self.is_evaluable_at_compile_time(right)
            }
            Expr::Ident(name, _) => self.consts.contains_key(name),
            Expr::Array(items, _) => items.iter().all(|item| self.is_evaluable_at_compile_time(item)),
            Expr::ArrayRepeat { value, .. } => self.is_evaluable_at_compile_time(value),
            Expr::Comptime { .. } => true,
            Expr::Call { callee, .. } => {
                matches!(callee.as_ref(), Expr::Ident(name, _)
                if self.functions.get(name).map_or_else(
                    || layout_queries::is_layout_query(name),
                    |signature| signature.requires_comptime,
                ))
            }
            Expr::AssociatedCall { .. } => self.const_paths.borrow().contains_key(expr),
            _ => false,
        }
    }

    fn collect_types(&mut self, module: &Module, imported_shapes: &HashSet<String>, reporter: &mut Reporter) {
        for item in &module.items {
            match item {
                Item::Struct(decl) => {
                    if (self.structs.contains_key(&decl.name) || self.enums.contains_key(&decl.name))
                        && !imported_shapes.contains(&decl.name)
                    {
                        reporter.push(Diagnostic::error(
                            "PACO-E0310",
                            decl.span,
                            format!("duplicate type `{}`", decl.name),
                        ));
                        continue;
                    }
                    let mut seen = HashSet::new();
                    let mut fields = Vec::new();
                    for field in &decl.fields {
                        if !seen.insert(field.name.clone()) {
                            reporter.push(Diagnostic::error(
                                "PACO-E0311",
                                field.span,
                                format!("duplicate field `{}`", field.name),
                            ));
                        }
                        fields.push((field.name.clone(), field.ty.clone(), field.span));
                    }
                    if decl.fields.iter().any(|field| named::ty_has_existential(&field.ty)) {
                        self.existential_structs.insert(decl.name.clone());
                    }
                    self.structs.insert(
                        decl.name.clone(),
                        StructInfo {
                            generics: ast::generic_names(&decl.generics),
                            kinds: param_kinds(&decl.generics),
                            fields,
                            assoc: declared_assoc(&decl.assoc_types),
                        },
                    );
                    self.own_structs.insert(decl.name.clone());
                    self.pub_fields.insert(
                        decl.name.clone(),
                        decl.fields.iter().filter(|f| f.is_pub).map(|f| f.name.clone()).collect(),
                    );
                }
                Item::Enum(decl) => {
                    if (self.structs.contains_key(&decl.name) || self.enums.contains_key(&decl.name))
                        && !imported_shapes.contains(&decl.name)
                    {
                        reporter.push(Diagnostic::error(
                            "PACO-E0310",
                            decl.span,
                            format!("duplicate type `{}`", decl.name),
                        ));
                        continue;
                    }
                    let mut seen = HashSet::new();
                    let mut variants = Vec::new();
                    for variant in &decl.variants {
                        if !seen.insert(variant.name.clone()) {
                            reporter.push(Diagnostic::error(
                                "PACO-E0313",
                                variant.span,
                                format!("duplicate enum variant `{}`", variant.name),
                            ));
                        }
                        if let VariantFields::Struct(fields) = &variant.fields {
                            let mut seen = HashSet::new();
                            for field in fields.iter().filter(|field| !seen.insert(&field.name)) {
                                reporter.push(Diagnostic::error(
                                    "PACO-E0311",
                                    field.span,
                                    format!("duplicate field `{}`", field.name),
                                ));
                            }
                        }
                        variants.push(VariantInfo {
                            name: variant.name.clone(),
                            fields: variant.fields.clone(),
                            span: variant.span,
                        });
                    }
                    self.enums.insert(
                        decl.name.clone(),
                        EnumInfo {
                            generics: ast::generic_names(&decl.generics),
                            kinds: param_kinds(&decl.generics),
                            variants,
                            assoc: declared_assoc(&decl.assoc_types),
                        },
                    );
                }
                _ => {}
            }
        }
    }

    fn collect_traits(&mut self, module: &Module, reporter: &mut Reporter) {
        let mut own: Vec<&ast::TraitDecl> = Vec::new();
        for item in &module.items {
            let Item::Trait(decl) = item else { continue };
            // An imported trait of the same name is shadowed instead.
            if self.structs.contains_key(&decl.name)
                || self.enums.contains_key(&decl.name)
                || self.trait_infos.contains_key(&format!("self::{}", decl.name))
                || (self.is_prelude && self.traits.contains_key(&decl.name))
            {
                reporter.push(Diagnostic::error("PACO-E0310", decl.span, format!("duplicate type `{}`", decl.name)));
                continue;
            }

            let mut methods = HashSet::new();
            for method in &decl.methods {
                if !methods.insert(method.name.clone()) {
                    reporter.push(Diagnostic::error(
                        "PACO-E0320",
                        method.span,
                        format!("duplicate method `{}` in trait `{}`", method.name, decl.name),
                    ));
                }
            }

            let mut assoc_types = HashSet::new();
            for assoc_type in &decl.assoc_types {
                if !assoc_types.insert(assoc_type.name.clone()) {
                    reporter.push(Diagnostic::error(
                        "PACO-E0321",
                        assoc_type.span,
                        format!("duplicate associated type `{}` in trait `{}`", assoc_type.name, decl.name),
                    ));
                }
            }

            let id = if self.is_prelude { decl.name.clone() } else { format!("self::{}", decl.name) };
            let info = TraitInfo::declared(id.clone(), decl);
            self.traits.insert(decl.name.clone(), info.clone());
            self.trait_infos.insert(id, info);
            own.push(decl);
        }
        for decl in own {
            let method_bounds = self.trait_method_bounds(decl);
            let method_sigs = self.trait_method_sigs(decl, reporter);
            let info = self.traits.get_mut(&decl.name).expect("declared above");
            info.method_sigs = method_sigs;
            info.method_bounds = method_bounds;
            self.trait_infos.insert(info.id.clone(), info.clone());
        }
    }

    /// The signature of each method of `decl`. Every trait must be declared
    /// by now, since a signature may name any of them as `&dyn Trait`.
    fn trait_method_sigs(&self, decl: &ast::TraitDecl, reporter: &mut Reporter) -> HashMap<String, FunctionSig> {
        let env = self.trait_env(decl);
        decl.methods
            .iter()
            .map(|method| (method.name.clone(), self.trait_method_sig(method, env.clone(), reporter)))
            .collect()
    }

    fn trait_method_bounds(&self, decl: &ast::TraitDecl) -> HashMap<String, Bounds> {
        let own = std::iter::once("Self".to_string()).chain(ast::generic_names(&decl.generics));
        let own: Vec<String> = own.collect();
        let bounds = decl.methods.iter().filter(|method| !method.generics.is_empty()).map(|method| {
            let names = own.iter().cloned().chain(ast::generic_names(&method.generics));
            let mut env: HashMap<String, Type> = names.map(|name| (name.clone(), Type::Generic(name))).collect();
            for assoc in &decl.assoc_types {
                let name = format!("Self::{}", assoc.name);
                env.insert(name.clone(), Type::Generic(name));
            }
            (method.name.clone(), self.resolve_bounds(&method.generics, &env))
        });
        bounds.collect()
    }

    /// Resolves a trait method's parameter and return types with `Self`,
    /// the trait's own generics and the method's own generics all in
    /// scope, so a `Self::Assoc` projection and a use of the trait's type
    /// parameters type-check instead of reporting "type is not supported
    /// yet". Trait method signatures were previously collected by name
    /// only, never resolved.
    fn trait_method_sig(
        &self,
        method: &FnSignature,
        mut env: HashMap<String, Type>,
        reporter: &mut Reporter,
    ) -> FunctionSig {
        env.extend(generic_substitutions(&ast::generic_names(&method.generics)));
        self.declare_projections(&method.generics, &mut env);
        let receiver = method.params.first().and_then(receiver_from_param);
        let body_params = method
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                if index == 0 && receiver.is_some() {
                    Type::Generic("Self".to_string())
                } else {
                    self.ty_from_ast(&param.ty, &env, reporter)
                }
            })
            .collect::<Vec<_>>();
        let params =
            if receiver.is_some() { body_params.iter().skip(1).cloned().collect() } else { body_params.clone() };
        let return_ty = method.return_ty.as_ref().map_or(Type::Unit, |ty| self.ty_from_ast(ty, &env, reporter));
        FunctionSig {
            written: written(&method.params, method.return_ty.as_ref()),
            params,
            body_params,
            return_ty,
            receiver,
            generics: ast::generic_names(&method.generics),
            requires_unsafe: false,
            requires_comptime: false,
            extern_abi: None,
        }
    }

    /// The imported modules' public traits, so bounds naming them are checked
    /// and provide their methods (`T: Clone` gives `x.clone()`); a trait the
    /// importing module declares itself shadows them. A private one is kept
    /// too, for the signatures of its module that name it.
    fn import_traits(&mut self, imports: &[(String, &Module)]) {
        let mut declared = Vec::new();
        for (qualifier, module) in imports {
            for item in &module.items {
                let Item::Trait(decl) = item else { continue };
                let key = if qualifier.is_empty() { decl.name.clone() } else { format!("{qualifier}::{}", decl.name) };
                let id = key.strip_prefix("core::").unwrap_or(&key).to_string();
                let info = TraitInfo::declared(id.clone(), decl);
                let bare = decl.is_pub && !self.traits.contains_key(&decl.name);
                if bare {
                    self.traits.insert(decl.name.clone(), info.clone());
                }
                let qualified = !qualifier.is_empty() && !self.traits.contains_key(&key);
                if qualified {
                    self.traits.insert(key.clone(), info.clone());
                    if !decl.is_pub {
                        self.private_imports.insert(key.clone());
                    }
                }
                let names = [bare.then(|| decl.name.clone()), qualified.then_some(key)];
                let first = !self.trait_infos.contains_key(&id);
                if first {
                    self.trait_infos.insert(id.clone(), info);
                }
                declared.push((qualifier, first.then_some(id), decl, names));
            }
        }
        for (qualifier, id, decl, names) in declared {
            *self.import_qualifier.borrow_mut() = (!qualifier.is_empty()).then(|| qualifier.clone());
            // The imported module reported its own signature errors when it was checked.
            let method_sigs = self.trait_method_sigs(decl, &mut Reporter::new());
            let method_bounds = self.trait_method_bounds(decl);
            for name in names.into_iter().flatten() {
                let info = self.traits.get_mut(&name).expect("declared above");
                info.method_sigs = method_sigs.clone();
                info.method_bounds = method_bounds.clone();
            }
            if let Some(id) = id {
                let info = self.trait_infos.get_mut(&id).expect("declared above");
                info.method_sigs = method_sigs;
                info.method_bounds = method_bounds;
            }
        }
        *self.import_qualifier.borrow_mut() = None;
    }

    /// The key in `traits` of the trait that `path` names, in the imported
    /// module whose names are being resolved if there is one.
    fn trait_key(&self, path: &[String]) -> Option<String> {
        let name = path.join("::");
        let known = self.traits.contains_key(&name);
        let import_qualifier = self.import_qualifier.borrow();
        let Some(qualifier) = import_qualifier.as_deref() else {
            return (known && !self.is_private_import(&name)).then_some(name);
        };
        if let [name] = path {
            let own = format!("{qualifier}::{name}");
            if self.traits.contains_key(&own) {
                return Some(own);
            }
        }
        known.then_some(name)
    }

    /// Reports every bound in the module that `check_bounds_declared` rejects,
    /// once, rather than where the bounds are resolved.
    fn check_generic_bounds_declared(&self, module: &Module, reporter: &mut Reporter) {
        let none = HashMap::new();
        let mut quiet = Reporter::new();
        for item in &module.items {
            match item {
                Item::Fn(decl) => self.check_params_declared(&[], &decl.generics, &none, reporter),
                Item::Struct(decl) => {
                    let self_ty = nominal_self_type(&decl.name, &decl.generics, false);
                    let env = self.self_env(&decl.generics, self_ty, &decl.assoc_types);
                    for ty in decl.assoc_types.iter().filter_map(|assoc| assoc.default.as_ref()) {
                        self.ty_from_ast(ty, &env, reporter);
                    }
                    self.check_params_declared(&[], &decl.generics, &env, reporter);
                    for method in &decl.methods {
                        self.check_params_declared(&decl.generics, &method.generics, &env, reporter);
                    }
                }
                Item::Enum(decl) => {
                    let self_ty = nominal_self_type(&decl.name, &decl.generics, true);
                    let env = self.self_env(&decl.generics, self_ty, &decl.assoc_types);
                    for ty in decl.assoc_types.iter().filter_map(|assoc| assoc.default.as_ref()) {
                        self.ty_from_ast(ty, &env, reporter);
                    }
                    self.check_params_declared(&[], &decl.generics, &env, reporter);
                    for method in &decl.methods {
                        self.check_params_declared(&decl.generics, &method.generics, &env, reporter);
                    }
                }
                Item::Trait(decl) => {
                    let env = self.trait_env(decl);
                    self.check_params_declared(&[], &decl.generics, &env, reporter);
                    self.check_bounds_declared(decl.assoc_types.iter().map(|assoc| &assoc.bounds), &env, reporter);
                    for method in &decl.methods {
                        self.check_params_declared(&decl.generics, &method.generics, &env, reporter);
                    }
                }
                Item::Methods(block) => {
                    let env = self.params_env(&block.generics);
                    let target = self.ty_from_ast(&block.target, &env, &mut quiet);
                    let env = self.self_env(&block.generics, target, &block.assoc_types);
                    self.check_params_declared(&[], &block.generics, &env, reporter);
                    for method in &block.methods {
                        self.check_params_declared(&block.generics, &method.generics, &env, reporter);
                    }
                }
                _ => {}
            }
        }
    }

    /// What `Self` and each `Self::Name` of a declaration with `params` are.
    fn self_env(
        &self,
        params: &[ast::GenericParam],
        self_ty: Type,
        assoc_types: &[ast::AssocTypeDecl],
    ) -> HashMap<String, Type> {
        let mut env = generic_substitutions(&ast::generic_names(params));
        self.declare_self(&mut env, params, self_ty, assoc_types);
        env
    }

    /// Adds to `env`, which has the parameters, what `Self` and each `Self::Name`
    /// of `assoc_types` are, and the projections of `params` again, since a bound
    /// may name any of them. A definition may name another, wherever it is.
    pub(crate) fn declare_self(
        &self,
        env: &mut HashMap<String, Type>,
        params: &[ast::GenericParam],
        self_ty: Type,
        assoc_types: &[ast::AssocTypeDecl],
    ) {
        env.insert("Self".to_string(), self_ty);
        let defined: Vec<(String, &Ty)> = assoc_types
            .iter()
            .filter_map(|decl| Some((format!("Self::{}", decl.name), decl.default.as_ref()?)))
            .collect();
        env.extend(defined.iter().map(|(name, _)| (name.clone(), Type::Generic(name.clone()))));
        self.declare_projections(params, env);
        // Each round follows one more definition that names another.
        for _ in 0..defined.len() {
            for (name, ty) in &defined {
                let ty = self.ty_from_ast(ty, env, &mut Reporter::new());
                if may_bind(env, name, &ty) {
                    env.insert(name.clone(), ty);
                }
            }
            self.declare_projections(params, env);
        }
    }

    /// What `Self`, each `Self::Name` and the parameters of a trait are in it.
    pub(crate) fn trait_env(&self, decl: &ast::TraitDecl) -> HashMap<String, Type> {
        let mut env = generic_substitutions(&ast::generic_names(&decl.generics));
        env.insert("Self".to_string(), Type::Generic("Self".to_string()));
        env.extend(decl.assoc_types.iter().map(|assoc| {
            let name = format!("Self::{}", assoc.name);
            (name.clone(), Type::Generic(name))
        }));
        self.declare_projections(&decl.generics, &mut env);
        env
    }

    /// What each parameter, and each `P::Name` that its bounds give it, is in a
    /// declaration with `params`.
    pub(crate) fn params_env(&self, params: &[ast::GenericParam]) -> HashMap<String, Type> {
        let mut env = generic_substitutions(&ast::generic_names(params));
        self.declare_projections(params, &mut env);
        env
    }

    /// Adds `P::Name` to `env` for each associated type that the bounds of
    /// `params` give a parameter.
    pub(crate) fn declare_projections<'p>(
        &self,
        params: impl IntoIterator<Item = &'p ast::GenericParam>,
        env: &mut HashMap<String, Type>,
    ) {
        let params: Vec<&ast::GenericParam> = params.into_iter().collect();
        let mut rounds = 0;
        loop {
            // Each parameter stands for itself and `resolve_bounds` has read `env`,
            // so there is nothing left to substitute.
            let bounds = self.resolve_bounds(params.iter().copied(), env);
            let mut found = self.projections(&bounds, &HashMap::new(), None);
            // A bound may fix one projection to another, which a round later reads.
            let chain = found.len();
            found.retain(|(name, ty)| may_bind(env, name, ty));
            let settled = found.iter().all(|(name, ty)| env.get(name) == Some(ty));
            env.extend(found);
            rounds += 1;
            if settled || rounds > chain {
                break;
            }
        }
    }

    fn check_params_declared(
        &self,
        owner: &[ast::GenericParam],
        params: &[ast::GenericParam],
        outer: &HashMap<String, Type>,
        reporter: &mut Reporter,
    ) {
        let mut env = outer.clone();
        env.extend(generic_substitutions(&ast::generic_names(params)));
        self.declare_projections(params, &mut env);
        let previous = named::set_rigid(named::dim_param_names(owner.iter().chain(params)));
        self.check_bounds_declared(params.iter().map(|param| &param.bounds), &env, reporter);
        named::set_rigid(previous);
    }

    /// What a name that is not a variable stands for, as a message says it.
    fn kind_of_name(&self, name: &str) -> &'static str {
        if self.consts.contains_key(name) {
            "a constant"
        } else if self.structs.contains_key(name) || self.enums.contains_key(name) {
            "a type"
        } else if self.enums.values().any(|info| info.variants.iter().any(|variant| variant.name == name)) {
            "an enum variant"
        } else {
            "a function"
        }
    }

    fn collect_functions(&mut self, module: &Module, reporter: &mut Reporter) {
        check_repeated_names(module, reporter);
        check_type_parameter_names(module, reporter);
        let declared = declared_types(module);
        for item in &module.items {
            match item {
                Item::Fn(function) => {
                    if function.is_iter {
                        self.iter_functions.insert(function.name.clone());
                    }
                    let bounds = self.record_bounds(function.name.clone(), &[], function, None, &[]);
                    let signature = self.function_sig(function, None, &[], &bounds, &[], reporter);
                    self.functions.insert(function.name.clone(), signature);
                    self.own_functions.insert(function.name.clone());
                    self.register_function_attrs(function.name.clone(), function);
                    if let Some(limit) = instantiation_limit(function) {
                        self.instantiation_limits.insert(function.name.clone(), limit);
                    }
                }
                Item::Struct(StructDecl { is_pub, name, generics, methods, assoc_types, .. })
                | Item::Enum(EnumDecl { is_pub, name, generics, methods, assoc_types, .. }) => {
                    let owner = Owner {
                        self_ty: nominal_self_type(name, generics, matches!(item, Item::Enum(_))),
                        params: generics,
                        assoc_types,
                        home: Some(*is_pub),
                    };
                    self.collect_attached_functions(name, &owner, methods, reporter);
                }
                Item::Methods(block) if block.trait_ref.is_some() => self.collect_impl(block, true, reporter),
                Item::Methods(block) => {
                    let home = home_visibility(&declared, &block.target, self.is_prelude);
                    self.collect_extension_methods(block, home, reporter);
                }
                Item::Extern(block) => self.collect_extern_functions(block, reporter),
                Item::Trait(_) | Item::Use(_) | Item::Const(_) => {}
            }
        }
    }

    fn collect_extern_functions(&mut self, block: &ExternBlock, reporter: &mut Reporter) {
        check_link_attributes(&block.attrs, reporter);
        for function in &block.functions {
            self.extern_functions.insert(function.name.clone());
            if function.attrs.iter().any(|attr| attr.name == "nonblocking") {
                self.nonblocking_extern_functions.insert(function.name.clone());
            }
            let params = function
                .params
                .iter()
                .map(|param| self.ty_from_ast(&param.ty, &HashMap::new(), reporter))
                .collect::<Vec<_>>();
            let return_ty =
                function.return_ty.as_ref().map_or(Type::Unit, |ty| self.ty_from_ast(ty, &HashMap::new(), reporter));
            self.check_c_signature(&function.params, &params, function.return_ty.as_ref(), &return_ty, reporter);
            self.functions.insert(
                function.name.clone(),
                FunctionSig {
                    written: written(&function.params, function.return_ty.as_ref()),
                    generics: ast::generic_names(&function.generics),
                    body_params: params.clone(),
                    params,
                    return_ty,
                    receiver: None,
                    requires_unsafe: true,
                    requires_comptime: false,
                    extern_abi: Some(block.abi.clone()),
                },
            );
        }
    }

    /// Checks a function C calls or that calls C: what it takes and returns
    /// by value (`PACO-E0371`), and the structs its pointers reach
    /// (`PACO-L0006`).
    fn check_c_signature(
        &self,
        params: &[ast::Param],
        param_types: &[Type],
        return_ast: Option<&Ty>,
        return_ty: &Type,
        reporter: &mut Reporter,
    ) {
        let written = params.iter().map(|param| ty_span(&param.ty)).zip(param_types);
        for (span, ty) in written.chain(return_ast.map(|ty| (ty_span(ty), return_ty))) {
            self.check_by_value_in_c(ty, span, reporter);
            let mut pointee = ty;
            while let Type::RawPointer { ty, .. } = pointee {
                pointee = ty;
            }
            if matches!(ty, Type::RawPointer { .. })
                && matches!(pointee, Type::Struct(..))
                && self.reprs.of(pointee).repr == Repr::Default
            {
                let name = pointee.name();
                reporter.push(
                    Diagnostic::lint(
                        "PACO-L0006",
                        lints::OPAQUE_STRUCT_POINTER,
                        span,
                        format!("C reaches `{name}` through this pointer, and `{name}` is not `#[repr(C)]`"),
                    )
                    .with_note(
                        "without `#[repr(C)]` the order and padding of its fields are the compiler's choice; that is \
                         harmless only if C hands the pointer back without reading it",
                    ),
                );
            }
        }
    }

    fn check_by_value_in_c(&self, ty: &Type, span: Span, reporter: &mut Reporter) {
        if matches!(ty, Type::Unit | Type::Never | Type::Error | Type::Unknown) || self.passes_to_c(ty) {
            return;
        }
        let name = ty.name();
        if let Some((elem, _)) = ty.as_array() {
            let elem = elem.name();
            reporter.push(
                Diagnostic::error(
                    "PACO-E0370",
                    span,
                    format!("C passes no array by value: pass `*const {elem}` or `*mut {elem}` instead of `{name}`"),
                )
                .with_note("`a.as_ptr()` and `a.as_mut_ptr()` give the address of an array's first element"),
            );
            return;
        }
        let pointee = match ty {
            Type::Borrow { ty, .. } => ty.name(),
            _ => name.clone(),
        };
        let mut diagnostic = Diagnostic::error(
            "PACO-E0371",
            span,
            format!("`{name}` cannot be passed to C by value; pass `*const {pointee}` or `*mut {pointee}`"),
        );
        if let Some(problem) = self.by_value_problem(ty) {
            diagnostic = diagnostic.with_note(problem);
        } else if matches!(ty, Type::Enum(..)) && self.reprs.of(ty).align.is_some() {
            diagnostic = diagnostic.with_note("an enum with an `align(N)` has no C type to pass it as");
        } else if matches!(ty, Type::Enum(..)) {
            diagnostic = diagnostic
                .with_note("an enum without payloads passes by value once it has `#[repr(C)]` or an integer `#[repr]`");
        }
        reporter.push(diagnostic);
    }

    /// Reports every field C could not read in a `#[repr(C)]` struct.
    fn check_struct_repr(&self, decl: &StructDecl, fields: &[(String, Type, Span)], reporter: &mut Reporter) {
        let spec = match struct_repr(decl) {
            Err(diagnostic) => {
                reporter.push(*diagnostic);
                return;
            }
            Ok(spec) => spec,
        };
        if spec.packed {
            for (name, ty, span) in fields {
                if let Some(aligned) = self.reprs.aligned_part(ty) {
                    reporter.push(
                        Diagnostic::error(
                            "PACO-E0373",
                            *span,
                            format!(
                                "field `{name}` of the packed struct `{}` holds `{aligned}`, which has an `align(N)`",
                                decl.name
                            ),
                        )
                        .with_note("`packed` removes the padding that `align(N)` needs; drop one of the two"),
                    );
                }
            }
        }
        if spec.repr == Repr::C && !spec.is_union {
            for (name, ty, span) in fields {
                if !matches!(ty, Type::Error | Type::Unknown) && !self.reprs.readable_in_c(ty) {
                    reporter.push(
                        Diagnostic::error(
                            "PACO-E0375",
                            *span,
                            format!(
                                "field `{name}` of the `#[repr(C)]` struct `{}` has type `{}`, which C cannot read",
                                decl.name,
                                ty.name()
                            ),
                        )
                        .with_note(
                            "a field may be an integer, a float, `bool`, a raw pointer, an `extern \"C\" fn` pointer, \
                                 another `#[repr(C)]` struct, an enum with a `#[repr]`, or an array `[T; N]` of one \
                                 of these",
                        ),
                    );
                }
            }
        }
    }

    fn check_derived_copy(
        &self,
        attrs: &[ast::Attribute],
        generics: &[ast::GenericParam],
        fields: &[(String, Type, Span)],
        reporter: &mut Reporter,
    ) {
        if !ast::has_derive(attrs, "Copy") {
            return;
        }
        let params: HashSet<String> = ast::generic_names(generics).into_iter().collect();
        if let Some((name, ty, span)) =
            fields.iter().find(|(_, ty, _)| !is_copy_type(ty, &self.copy_types, &|name| params.contains(name)))
        {
            reporter.push(
                Diagnostic::error(
                    "PACO-E0354",
                    *span,
                    format!("cannot derive `Copy`: field `{name}` has type `{}`, which is not `Copy`", ty.name()),
                )
                .with_note("a `Copy` type is duplicated bit for bit, so every field must be `Copy` too"),
            );
        }
    }

    fn record_derives(
        &mut self,
        name: &str,
        attrs: &[ast::Attribute],
        generics: &[ast::GenericParam],
        fields: &[(String, Type, Span)],
    ) {
        let args = attrs.iter().filter(|attr| attr.name == "derive").flat_map(|attr| &attr.args);
        let traits: Vec<String> = args
            .filter_map(|arg| match arg {
                ast::AttributeArg::Path(path, _) => self.trait_id(path).filter(|id| !id.contains("::")),
                _ => None,
            })
            .collect();
        if !traits.is_empty() {
            let derives = Derives { traits, params: generics.to_vec(), fields: fields.to_vec() };
            self.derives.insert(name.to_string(), derives);
        }
    }

    /// Why `id` cannot be derived: the first field that does not satisfy it.
    fn underivable_field(&self, id: &str, derives: &Derives) -> Option<Diagnostic> {
        let env = generic_substitutions(&ast::generic_names(&derives.params));
        let mut scope = self.resolve_bounds(&derives.params, &env);
        for param in &derives.params {
            scope.push((param.name.clone(), vec![Bound::plain(id)]));
        }
        derives.fields.iter().find_map(|(name, ty, span)| {
            let reason = self.unmet_among(ty, id, &scope).err()?;
            let message =
                format!("cannot derive `{id}`: field `{name}` has type `{}`, which does not satisfy `{id}`", ty.name());
            let diagnostic = Diagnostic::error("PACO-E0354", *span, message);
            Some(match reason {
                Some(reason) => diagnostic.with_note(reason),
                None => diagnostic,
            })
        })
    }

    fn validate_declared_types(&mut self, module: &Module, reporter: &mut Reporter) {
        let consts = module_consts(module);
        for item in &module.items {
            match item {
                Item::Struct(decl) => {
                    let env = self.params_env(&decl.generics);
                    let fields: Vec<(String, Type, Span)> = decl
                        .fields
                        .iter()
                        .map(|field| (field.name.clone(), self.ty_from_ast(&field.ty, &env, reporter), field.span))
                        .collect();
                    self.check_derived_copy(&decl.attrs, &decl.generics, &fields, reporter);
                    self.record_derives(&decl.name, &decl.attrs, &decl.generics, &fields);
                    if !decl.fields.iter().any(|field| task_safe::names_raw_pointer(&field.ty)) {
                        report_idle_task_safe(&decl.name, &decl.attrs, reporter);
                    }
                    self.check_struct_repr(decl, &fields, reporter);
                    if decl.is_union {
                        self.check_union(decl, &fields, reporter);
                        continue;
                    }
                    self.check_repr_has_no_drop(&decl.name, &decl.methods, reporter);
                }
                Item::Enum(decl) => {
                    let env = self.params_env(&decl.generics);
                    let mut payloads = Vec::new();
                    for variant in &decl.variants {
                        match &variant.fields {
                            VariantFields::Unit => {}
                            VariantFields::Tuple(types) => {
                                for (index, ty) in types.iter().enumerate() {
                                    let resolved = self.ty_from_ast(ty, &env, reporter);
                                    payloads.push((format!("{}.{index}", variant.name), resolved, ty_span(ty)));
                                }
                            }
                            VariantFields::Struct(fields) => {
                                for field in fields {
                                    let resolved = self.ty_from_ast(&field.ty, &env, reporter);
                                    payloads.push((format!("{}.{}", variant.name, field.name), resolved, field.span));
                                }
                            }
                        }
                    }
                    self.check_derived_copy(&decl.attrs, &decl.generics, &payloads, reporter);
                    self.record_derives(&decl.name, &decl.attrs, &decl.generics, &payloads);
                    report_idle_task_safe(&decl.name, &decl.attrs, reporter);
                    if let Err(diagnostic) = enum_repr(decl, &consts) {
                        reporter.push(*diagnostic);
                    }
                    self.check_repr_has_no_drop(&decl.name, &decl.methods, reporter);
                }
                Item::Methods(block) => {
                    let (Ty::Path(path, _) | Ty::Generic { path, .. }) = &block.target else { continue };
                    if self.reprs.named(&path.join("::")).is_union {
                        let message = format!("the union `{}` cannot have methods", path.join("::"));
                        reporter.push(Diagnostic::error("PACO-E0376", block.span, message));
                        continue;
                    }
                    self.check_repr_has_no_drop(&path.join("::"), &block.methods, reporter);
                }
                Item::Fn(_) | Item::Trait(_) | Item::Use(_) | Item::Const(_) | Item::Extern(_) => {}
            }
        }
    }

    /// A type with `drop` keeps a hidden liveness byte beside its fields, and
    /// a layout C also uses has no room for one.
    fn check_repr_has_no_drop(&self, name: &str, methods: &[FnDecl], reporter: &mut Reporter) {
        if !self.reprs.named(name).fixes_layout() {
            return;
        }
        if let Some(method) = methods.iter().find(|method| method.name == "drop") {
            reporter.push(
                Diagnostic::error(
                    "PACO-E0375",
                    method.span,
                    format!("`{name}` has a `#[repr]` that fixes its layout and cannot have a `drop` method"),
                )
                .with_note(format!(
                    "put `{name}` in a field of a struct without `#[repr]` and give that struct the `drop` method"
                )),
            );
        }
    }

    fn collect_attached_functions(
        &mut self,
        type_name: &str,
        owner: &Owner<'_>,
        methods: &[FnDecl],
        reporter: &mut Reporter,
    ) {
        for method in methods {
            let signature = self.attached_signature(type_name, owner, method, reporter);
            self.mark_uncounted(type_name, method, owner.home);
            self.insert_attached_signature(type_name, method, signature, reporter);
        }
    }

    fn register_function_attrs(&mut self, key: String, function: &FnDecl) {
        if is_differentiable(function) {
            self.differentiable.insert(key.clone());
        }
        let builtin_grad = function.attrs.iter().any(|attr| {
            attr.name == "builtin"
                && matches!(attr.args.first(), Some(ast::AttributeArg::Path(path, _)) if path == &["grad"])
        });
        if builtin_grad {
            self.builtin_grad.insert(key.clone());
        }
        let builtin_test_assert = function.attrs.iter().any(|attr| {
            attr.name == "builtin"
                && matches!(attr.args.first(), Some(ast::AttributeArg::Path(path, _)) if path.len() == 1 && TEST_ASSERT_BUILTINS.contains(&path[0].as_str()))
        });
        if builtin_test_assert {
            self.builtin_test_asserts.insert(key);
        }
    }

    fn record_bounds(
        &mut self,
        key: String,
        owner: &[ast::GenericParam],
        function: &FnDecl,
        self_ty: Option<&Type>,
        assoc: &[(String, Type)],
    ) -> Bounds {
        self.own_generics.insert(key.clone(), function.generics.clone());
        if let Some(attr) = function.attrs.iter().find(|attr| attr.name == "broadcasts")
            && let [ast::AttributeArg::Path(source, _), ast::AttributeArg::Path(target, _)] = attr.args.as_slice()
            && let ([source], [target]) = (source.as_slice(), target.as_slice())
        {
            self.broadcasts.insert(key.clone(), (source.clone(), target.clone()));
        }
        let params = || owner.iter().chain(&function.generics);
        let mut env: HashMap<String, Type> =
            params().map(|p| (p.name.clone(), Type::Generic(p.name.clone()))).collect();
        env.extend(self_ty.map(|ty| ("Self".to_string(), ty.clone())));
        env.extend(assoc.iter().map(|(name, ty)| (format!("Self::{name}"), ty.clone())));
        let bounds = self.resolve_bounds(params(), &env);
        if bounds.is_empty() {
            self.bounds.remove(&key);
        } else {
            self.bounds.insert(key, bounds.clone());
        }
        bounds
    }

    fn collect_extension_methods(&mut self, block: &MethodsBlock, home: Option<bool>, reporter: &mut Reporter) {
        let env = self.params_env(&block.generics);
        let target_ty = self.ty_from_ast(&block.target, &env, reporter);
        let Some(target_name) = target_type_name(&target_ty) else {
            reporter.push(Diagnostic::error(
                "PACO-E0310",
                ty_span(&block.target),
                "methods block target must be a known nominal type",
            ));
            return;
        };
        let owner = Owner { self_ty: target_ty, params: &block.generics, assoc_types: &[], home };
        self.collect_attached_functions(&target_name, &owner, &block.methods, reporter);
    }

    fn insert_attached_signature(
        &mut self,
        type_name: &str,
        function: &FnDecl,
        signature: FunctionSig,
        reporter: &mut Reporter,
    ) {
        if let Some(limit) = instantiation_limit(function) {
            self.instantiation_limits.insert(format!("{type_name}::{}", function.name), limit);
        }
        let key = (type_name.to_string(), function.name.clone());
        let target = if signature.receiver.is_some() { &mut self.methods } else { &mut self.associated };
        match target.entry(key) {
            Entry::Occupied(_) => {
                reporter.push(Diagnostic::error(
                    "PACO-E0314",
                    function.span,
                    format!("duplicate method `{}` for `{type_name}`", function.name),
                ));
            }
            Entry::Vacant(entry) => {
                entry.insert(signature);
            }
        }
    }

    /// `assoc` holds the associated types the method's owner declares, which
    /// `Self::Name` reads.
    fn function_sig(
        &self,
        function: &FnDecl,
        self_ty: Option<Type>,
        owner: &[ast::GenericParam],
        bounds: &[(String, Vec<Bound>)],
        assoc: &[(String, Type)],
        reporter: &mut Reporter,
    ) -> FunctionSig {
        let mut env = generic_substitutions(&ast::generic_names(owner));
        for generic in ast::generic_names(&function.generics) {
            env.insert(generic.clone(), Type::Generic(generic));
        }
        if let Some(self_ty) = &self_ty {
            env.insert("Self".to_string(), self_ty.clone());
            for arg in nominal_generic_args(self_ty) {
                let items = match arg {
                    Type::Pack(items) => items.as_slice(),
                    other => std::slice::from_ref(other),
                };
                for item in items {
                    if let Type::Generic(name) | Type::Spread(name) = item {
                        env.insert(name.clone(), Type::Generic(name.clone()));
                    }
                }
            }
        }

        env.extend(assoc.iter().map(|(name, ty)| (format!("Self::{name}"), ty.clone())));
        env.extend(self.projections(bounds, &env, None));

        let mut rigid = named::dim_param_names(&function.generics);
        if let Some(Type::Struct(name, args)) = &self_ty
            && let Some(info) = self.structs.get(name)
        {
            for (arg, kind) in args.iter().zip(&info.kinds) {
                if let (Type::Generic(param), ParamKind::Dim) = (arg, kind) {
                    rigid.insert(param.clone());
                }
            }
        }
        let previous_rigid = named::set_rigid(rigid);
        let receiver = function.params.first().and_then(receiver_from_param);
        let body_params = function
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                if index == 0 && receiver.is_some() {
                    self_ty.clone().unwrap_or(Type::Error)
                } else {
                    self.ty_from_ast(&param.ty, &env, reporter)
                }
            })
            .collect::<Vec<_>>();
        let params =
            if receiver.is_some() { body_params.iter().skip(1).cloned().collect() } else { body_params.clone() };
        let return_ty = self.lending.result_ty(function);
        let return_ty = return_ty.as_ref().map_or(Type::Unit, |ty| self.ty_from_ast(ty, &env, reporter));
        named::set_rigid(previous_rigid);
        if function.extern_abi.is_some() {
            self.check_c_signature(&function.params, &body_params, function.return_ty.as_ref(), &return_ty, reporter);
        }

        FunctionSig {
            written: written(&function.params, function.return_ty.as_ref()),
            params,
            body_params,
            return_ty,
            receiver,
            generics: ast::generic_names(&function.generics),
            requires_unsafe: function.is_unsafe,
            requires_comptime: function.is_comptime,
            extern_abi: function.extern_abi.clone(),
        }
    }

    fn ty_from_ast(&self, ty: &Ty, generics: &HashMap<String, Type>, reporter: &mut Reporter) -> Type {
        self.ty_from_ast_omitted(ty, generics, false, reporter)
    }

    fn ty_from_ast_omitted(
        &self,
        ty: &Ty,
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        reporter: &mut Reporter,
    ) -> Type {
        match ty {
            Ty::Path(path, span) if path.as_slice() == ["int"] => {
                reporter.push(Diagnostic::error("PACO-E0328", *span, "`int` is not a Paco type; use `i64`"));
                Type::Error
            }
            Ty::Path(path, span) if path.as_slice() == ["uint"] => {
                reporter.push(Diagnostic::error("PACO-E0328", *span, "`uint` is not a Paco type; use `u64`"));
                Type::Error
            }
            Ty::Path(path, span) if path.as_slice() == ["byte"] => {
                reporter.push(Diagnostic::error("PACO-E0328", *span, "`byte` is not a Paco type; use `u8`"));
                Type::Error
            }
            Ty::Path(path, _) if scalar_type(path).is_some() => scalar_type(path).expect("checked"),
            Ty::Path(path, _) if path.as_slice() == ["type"] => Type::TypeValue(Box::new(Type::Unknown)),
            // `Code` (`phase-9-comptime` Decision 7) is otherwise only
            // ever an *inferred* type (a `quote { .. }` expression's own
            // result) — this one spelling, `Code::join`'s receiver
            // position, is the sole place it's written as an annotation.
            Ty::Path(path, _) if path.as_slice() == ["Code"] => Type::Code,
            Ty::Borrow { mutable, ty, .. } => Type::Borrow {
                mutable: *mutable,
                ty: Box::new(match ty.as_ref() {
                    Ty::Dyn { trait_path, args, span } => self.dyn_trait(trait_path, args, *span, reporter),
                    ty => self.ty_from_ast_omitted(ty, generics, allow_omitted, reporter),
                }),
            },
            Ty::Dyn { trait_path, span, .. } => {
                reporter.push(boxes::unsized_dyn(&trait_path.join("::"), *span));
                Type::Error
            }
            Ty::Slice(ty, _) => Type::Slice(Box::new(self.ty_from_ast_omitted(ty, generics, allow_omitted, reporter))),
            Ty::Array(args, _) => Type::array(
                self.ty_from_ast_omitted(&args[0], generics, allow_omitted, reporter),
                self.array_len(&args[1], generics, reporter),
            ),
            Ty::Tuple(items, _) if items.is_empty() => Type::Unit,
            Ty::Tuple(items, _) => Type::Tuple(
                items.iter().map(|item| self.ty_from_ast_omitted(item, generics, allow_omitted, reporter)).collect(),
            ),
            Ty::RawPointer { mutable, ty, .. } => Type::RawPointer {
                mutable: *mutable,
                ty: Box::new(self.ty_from_ast_omitted(ty, generics, allow_omitted, reporter)),
            },
            Ty::Fn { params, return_ty, extern_abi, is_unsafe, is_move, .. } => {
                let mut resolve = |ty: &Ty| {
                    let resolved = self.ty_from_ast_omitted(ty, generics, allow_omitted, reporter);
                    if extern_abi.is_some() {
                        self.check_by_value_in_c(&resolved, ty_span(ty), reporter);
                    }
                    resolved
                };
                Type::Fn(
                    params.iter().map(&mut resolve).collect(),
                    Box::new(return_ty.as_deref().map_or(Type::Unit, &mut resolve)),
                    extern_abi.clone(),
                    *is_unsafe,
                    *is_move,
                )
            }
            Ty::Path(path, span) => self.path_ty_from_ast(ty, path, *span, generics, allow_omitted, reporter),
            Ty::Generic { path, args, .. } => {
                self.generic_ty_from_ast(ty, path, args, generics, allow_omitted, reporter)
            }
            _ => {
                reporter.push(Diagnostic::error("PACO-E0306", ty_span(ty), "type is not supported yet"));
                Type::Error
            }
        }
    }

    /// The trait `dyn path<args>` names, checked to fit a vtable.
    fn dyn_trait(&self, path: &[String], args: &[Ty], span: Span, reporter: &mut Reporter) -> Type {
        let Some(name) = self.trait_key(path) else {
            let name = path.join("::");
            reporter.push(Diagnostic::error("PACO-E0349", span, format!("`{name}` is not a trait")));
            return Type::Error;
        };
        let info = &self.traits[&name];
        let reason = if info.generics.is_empty() {
            info.vtable_unsafe.as_ref().map(|(method, why)| format!("method `{method}` {why}"))
        } else {
            Some("it has type parameters".to_string())
        };
        if let Some(reason) = reason {
            reporter.push(
                Diagnostic::error("PACO-E0362", span, format!("trait `{name}` cannot be used as `dyn`: {reason}"))
                    .with_note(
                        "a call through `dyn` passes only the value's address, so each method needs a `&self` or \
                         `&mut self` receiver, no type parameters, and no `Self` outside the receiver",
                    ),
            );
            return Type::Error;
        }
        if let Some(Ty::AssocBinding(assoc, ..)) = args.iter().find(|arg| matches!(arg, Ty::AssocBinding(..))) {
            let message = format!("`dyn {name}` cannot fix the associated type `{assoc}`");
            let note = "values of different types share a `dyn` type, and nothing in it says what each one's associated types are";
            reporter.push(Diagnostic::error("PACO-E0362", span, message).with_note(note));
            return Type::Error;
        }
        if !args.is_empty() {
            self.check_generic_arity(&name, 0, args.len(), span, reporter);
            return Type::Error;
        }
        Type::Dyn(name)
    }

    /// A bare type path that isn't a primitive: a generic in scope, an
    /// associated-type projection, or a struct/enum written without its
    /// generic arguments.
    fn path_ty_from_ast(
        &self,
        ty: &Ty,
        path: &[String],
        span: Span,
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        reporter: &mut Reporter,
    ) -> Type {
        let key = self.resolve_type_key(path);
        if path.len() == 1
            && let Some(ty) = generics.get(&path[0])
        {
            ty.clone()
        } else if path.len() == 2
            && let Some(ty) = generics.get(&path.join("::"))
        {
            ty.clone()
        } else if path.len() == 2 && generics.contains_key(&path[0]) {
            // The projections that the bounds in scope allow are in `generics`.
            let message = format!("`{}` has no associated type `{}`", path[0], path[1]);
            reporter.push(Diagnostic::error("PACO-E0349", span, message));
            // A signature is also read without its scope, and its names bound later.
            Type::Generic(format!("{}::{}", path[0], path[1]))
        } else if let Some(info) = self.structs.get(&key) {
            if !info.generics.is_empty() && !allow_omitted {
                self.check_generic_arity(&key, info.generics.len(), 0, span, reporter);
            }
            let args = info.generics.iter().map(|g| Type::Generic(g.clone())).collect();
            Type::Struct(key, args)
        } else if let Some(info) = self.enums.get(&key) {
            if !info.generics.is_empty() && !allow_omitted {
                self.check_generic_arity(&key, info.generics.len(), 0, span, reporter);
            }
            let args = info.generics.iter().map(|g| Type::Generic(g.clone())).collect();
            Type::Enum(key, args)
        } else {
            reporter.push(Diagnostic::error(
                "PACO-E0306",
                ty_span(ty),
                format!("type is not supported yet: {}", path.join("::")),
            ));
            Type::Error
        }
    }

    /// A struct/enum path applied to explicit generic arguments.
    fn generic_ty_from_ast(
        &self,
        ty: &Ty,
        path: &[String],
        args: &[Ty],
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        reporter: &mut Reporter,
    ) -> Type {
        let key = self.resolve_type_key(path);
        if let [Ty::Dyn { trait_path, args, span }] = args
            && self.owns_dyn(&key)
        {
            return match self.dyn_trait(trait_path, args, *span, reporter) {
                Type::Error => Type::Error,
                object => Type::Struct(key, vec![object]),
            };
        }
        if let Some(info) = self.structs.get(&key) {
            let args =
                self.generic_args_from_ast(&key, &info.kinds, args, generics, allow_omitted, ty_span(ty), reporter);
            Type::Struct(key, args)
        } else if let Some(info) = self.enums.get(&key) {
            let args =
                self.generic_args_from_ast(&key, &info.kinds, args, generics, allow_omitted, ty_span(ty), reporter);
            Type::Enum(key, args)
        } else {
            reporter.push(Diagnostic::error(
                "PACO-E0306",
                ty_span(ty),
                format!("type is not supported yet: {}", path.join("::")),
            ));
            Type::Error
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn generic_args_from_ast(
        &self,
        key: &str,
        kinds: &[ParamKind],
        args: &[Ty],
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        span: Span,
        reporter: &mut Reporter,
    ) -> Vec<Type> {
        let has_pack = kinds.last() == Some(&ParamKind::Pack);
        let fixed = if has_pack { kinds.len() - 1 } else { kinds.len() };
        if has_pack {
            if args.len() < fixed {
                reporter.push(Diagnostic::error(
                    "PACO-E0316",
                    span,
                    format!("generic arity mismatch for `{key}`: expected at least {fixed}, found {}", args.len()),
                ));
            }
        } else {
            self.check_generic_arity(key, kinds.len(), args.len(), span, reporter);
        }
        let mut out = Vec::with_capacity(kinds.len());
        for (arg, kind) in args.iter().zip(kinds).take(fixed) {
            out.push(self.generic_arg_from_ast(key, *kind, arg, generics, allow_omitted, reporter));
        }
        if let Some(diagnostic) = self.cell_content_error(key, &out, span) {
            reporter.push(diagnostic);
        }
        if let (Some(bounds), Some(names)) = (self.type_bounds.get(key), self.type_generics(key)) {
            let substitutions: HashMap<String, Type> = names.iter().cloned().zip(out.iter().cloned()).collect();
            check_bounds(bounds, &substitutions, key, span, self, None, reporter);
        }
        if has_pack {
            let rest = args.get(fixed..).unwrap_or(&[]);
            let mut pack = Vec::with_capacity(rest.len());
            for (index, arg) in rest.iter().enumerate() {
                match arg {
                    Ty::Expand(name, span) if index + 1 == rest.len() => match generics.get(name) {
                        Some(Type::Generic(param)) => pack.push(Type::Spread(param.clone())),
                        Some(Type::Pack(items)) => pack.extend(items.iter().cloned()),
                        _ => {
                            reporter.push(Diagnostic::error(
                                "PACO-E0338",
                                *span,
                                format!("`{name}...` does not name a const parameter pack in scope"),
                            ));
                            pack.push(Type::Error);
                        }
                    },
                    other => pack.push(self.const_arg_from_ast(other, generics, reporter)),
                }
            }
            out.push(pack_type(pack));
        }
        out
    }

    /// One argument of the type or trait `key`, for a parameter of `kind`.
    fn generic_arg_from_ast(
        &self,
        key: &str,
        kind: ParamKind,
        arg: &Ty,
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        reporter: &mut Reporter,
    ) -> Type {
        match kind {
            ParamKind::Const => {
                let dimension = self.const_arg_from_ast(arg, generics, reporter);
                if named::is_named(&dimension) {
                    reporter.push(Diagnostic::error(
                        "PACO-E0347",
                        ty_span(arg),
                        format!(
                            "a `const` parameter of `{key}` cannot take the run-time dimension `{}`; declare the parameter `dim`",
                            dimension.name()
                        ),
                    ));
                }
                dimension
            }
            ParamKind::Dim => self.const_arg_from_ast(arg, generics, reporter),
            _ => self.type_arg_from_ast(arg, generics, allow_omitted, reporter),
        }
    }

    fn type_arg_from_ast(
        &self,
        arg: &Ty,
        generics: &HashMap<String, Type>,
        allow_omitted: bool,
        reporter: &mut Reporter,
    ) -> Type {
        if matches!(arg, Ty::Const(..) | Ty::DynDim(_) | Ty::Expand(..)) {
            reporter.push(Diagnostic::error(
                "PACO-E0338",
                ty_span(arg),
                "expected a type argument, found a constant dimension",
            ));
            return Type::Error;
        }
        self.ty_from_ast_omitted(arg, generics, allow_omitted, reporter)
    }

    fn const_arg_from_ast(&self, arg: &Ty, generics: &HashMap<String, Type>, reporter: &mut Reporter) -> Type {
        match arg {
            Ty::DynDim(_) => Type::Dim(Dim::Dyn),
            Ty::Const(expr, _) => match self.const_expr_from_ast(expr, generics, reporter) {
                Some(Dim::Const(expr)) => dim_type(Dim::Const(expr)),
                Some(Dim::Dyn) => Type::Dim(Dim::Dyn),
                None => Type::Error,
            },
            Ty::Path(path, span) if path.len() == 1 => match generics.get(&path[0]) {
                Some(bound @ (Type::Generic(_) | Type::Dim(_))) => bound.clone(),
                Some(Type::Error) => Type::Error,
                Some(Type::Unknown) => {
                    reporter.push(mutable_witness(&path[0], *span));
                    Type::Error
                }
                _ => {
                    reporter.push(Diagnostic::error(
                        "PACO-E0338",
                        *span,
                        format!("expected a constant dimension or `Dyn`, found `{}`", path[0]),
                    ));
                    Type::Error
                }
            },
            Ty::Existential(name, _) => Type::Generic(format!("?{name}")),
            Ty::Expand(name, span) => {
                reporter.push(Diagnostic::error(
                    "PACO-E0338",
                    *span,
                    format!("`{name}...` may only appear last, in a const parameter pack position"),
                ));
                Type::Error
            }
            other => {
                reporter.push(Diagnostic::error(
                    "PACO-E0338",
                    ty_span(other),
                    "expected a constant dimension or `Dyn`, found a type",
                ));
                Type::Error
            }
        }
    }

    fn const_expr_from_ast(
        &self,
        expr: &Expr,
        generics: &HashMap<String, Type>,
        reporter: &mut Reporter,
    ) -> Option<Dim> {
        let binary = |op: BinaryOp, left: ConstExpr, right: ConstExpr| -> Option<ConstExpr> {
            Some(ConstExpr::binary(DimOp::of(op)?, &left, &right))
        };
        let unsupported = |reporter: &mut Reporter, span: Span| {
            reporter.push(Diagnostic::error(
                "PACO-E0338",
                span,
                "a const generic argument must be an integer expression over literals and const parameters",
            ));
        };
        match expr {
            Expr::Literal(Literal::Int(value), span) => {
                check_int_literal_range(*value, IntWidth::I64, *span, reporter);
                Some(Dim::Const(ConstExpr::lit(IntWidth::I64.wrap(*value))))
            }
            Expr::Ident(name, span) => match generics.get(name) {
                Some(Type::Generic(param)) => Some(Dim::Const(ConstExpr::param(param))),
                Some(Type::Dim(dim)) => Some(dim.clone()),
                Some(Type::Unknown) => {
                    reporter.push(mutable_witness(name, *span));
                    None
                }
                _ => {
                    reporter.push(Diagnostic::error(
                        "PACO-E0338",
                        *span,
                        format!("`{name}` is not a const generic parameter in scope"),
                    ));
                    None
                }
            },
            Expr::Unary { op: UnaryOp::Neg, expr: inner, span } => {
                match self.const_expr_from_ast(inner, generics, reporter)? {
                    Dim::Const(inner) => Some(Dim::Const(ConstExpr::neg(&inner))),
                    Dim::Dyn => {
                        unsupported(reporter, *span);
                        None
                    }
                }
            }
            Expr::Binary { op, left, right, span } => {
                let left = self.const_expr_from_ast(left, generics, reporter)?;
                let right = self.const_expr_from_ast(right, generics, reporter)?;
                match (left, right) {
                    (Dim::Const(left), Dim::Const(right)) => match binary(*op, left, right) {
                        Some(expr) => Some(Dim::Const(expr)),
                        None => {
                            unsupported(reporter, *span);
                            None
                        }
                    },
                    _ => Some(Dim::Dyn),
                }
            }
            other => {
                unsupported(reporter, expr_span(other));
                None
            }
        }
    }

    fn check_generic_arity(&self, name: &str, expected: usize, actual: usize, span: Span, reporter: &mut Reporter) {
        if expected != actual {
            reporter.push(Diagnostic::error(
                "PACO-E0316",
                span,
                format!("generic arity mismatch for `{name}`: expected {expected}, found {actual}"),
            ));
        }
    }

    fn check_recursive_value_layout(&self, reporter: &mut Reporter) {
        let mut names: Vec<&String> = self.own_types.iter().collect();
        names.sort();
        for name in names {
            let current = if self.structs.contains_key(name) {
                Type::Struct(name.clone(), Vec::new())
            } else {
                Type::Enum(name.clone(), Vec::new())
            };
            if let Some(span) = self.find_recursive_value_field(name, &current, &mut Vec::new()) {
                reporter.push(
                    Diagnostic::error("PACO-E0315", span, format!("recursive by-value field in `{name}`"))
                        .with_note(format!("put it behind a pointer that owns it: `Box<{name}>`")),
                );
            }
        }
    }

    /// The field or payload through which a value of `current` would hold a
    /// `root` with no pointer between them.
    fn find_recursive_value_field(&self, root: &str, current: &Type, visiting: &mut Vec<String>) -> Option<Span> {
        /// Deeper than this, a type grows with each of its own fields.
        const MAX_DEPTH: usize = 64;
        let (Type::Struct(name, _) | Type::Enum(name, _)) = current else { return None };
        let key = current.name();
        if visiting.contains(&key) || visiting.len() > MAX_DEPTH {
            return None;
        }
        let members: Vec<(&Ty, Span)> = match (self.structs.get(name), self.enums.get(name)) {
            (Some(info), _) => info.fields.iter().map(|(_, ty, span)| (ty, *span)).collect(),
            (None, Some(info)) => info
                .variants
                .iter()
                .flat_map(|variant| match &variant.fields {
                    VariantFields::Unit => Vec::new(),
                    VariantFields::Tuple(types) => types.iter().map(|ty| (ty, variant.span)).collect(),
                    VariantFields::Struct(fields) => fields.iter().map(|field| (&field.ty, field.span)).collect(),
                })
                .collect(),
            (None, None) => return None,
        };
        let generics = self.layout_env(current);
        visiting.push(key);
        let found = members.into_iter().find_map(|(ty, span)| {
            let mut parts = vec![self.ty_from_ast_for_layout(ty, &generics)];
            while let Some(part) = parts.pop() {
                match &part {
                    Type::Tuple(items) | Type::Array(items) => parts.extend(items.iter().cloned()),
                    Type::Struct(name, _) | Type::Enum(name, _)
                        if name == root || self.find_recursive_value_field(root, &part, visiting).is_some() =>
                    {
                        return Some(span);
                    }
                    _ => {}
                }
            }
            None
        });
        visiting.pop();
        found
    }

    fn layout_env(&self, ty: &Type) -> HashMap<String, Type> {
        let (Type::Struct(name, args) | Type::Enum(name, args)) = ty else {
            return HashMap::new();
        };
        let generics = match (self.structs.get(name), self.enums.get(name)) {
            (Some(info), _) => &info.generics,
            (None, Some(info)) => &info.generics,
            (None, None) => return HashMap::new(),
        };
        generics.iter().cloned().zip(args.iter().cloned()).collect()
    }

    /// `stdlib::core` is the only source of the prelude (`paco-driver` always
    /// loads it from exactly one place), so a `core::Name` path and its
    /// bare, prelude-injected `Name` always name the same declaration.
    /// Preferring the bare key here — when it actually resolves — is what
    /// makes `use stdlib::core; core::Option<i64>` and unqualified
    /// `Option<i64>` the same nominal type instead of two separate ones.
    fn resolve_type_key(&self, path: &[String]) -> String {
        if let [name] = path
            && let Some(qualifier) = self.import_qualifier.borrow().as_deref()
        {
            let qualified = format!("{qualifier}::{name}");
            if self.structs.contains_key(&qualified) || self.enums.contains_key(&qualified) {
                return qualified;
            }
        }
        if path.first().is_some_and(|segment| segment == "core") {
            let bare = path[1..].join("::");
            if self.structs.contains_key(&bare) || self.enums.contains_key(&bare) {
                return bare;
            }
        }
        path.join("::")
    }

    fn ty_from_ast_for_layout(&self, ty: &Ty, generics: &HashMap<String, Type>) -> Type {
        match ty {
            Ty::Path(path, _) => {
                let key = self.resolve_type_key(path);
                if path.len() == 1
                    && let Some(ty) = generics.get(&path[0])
                {
                    ty.clone()
                } else if self.structs.contains_key(&key) {
                    Type::Struct(key, Vec::new())
                } else if self.enums.contains_key(&key) {
                    Type::Enum(key, Vec::new())
                } else {
                    Type::Unknown
                }
            }
            Ty::Generic { path, args, .. } => {
                let key = self.resolve_type_key(path);
                let args = args.iter().map(|arg| self.ty_from_ast_for_layout(arg, generics)).collect::<Vec<_>>();
                if self.structs.contains_key(&key) {
                    Type::Struct(key, args)
                } else if self.enums.contains_key(&key) {
                    Type::Enum(key, args)
                } else {
                    Type::Unknown
                }
            }
            Ty::Tuple(items, _) => {
                Type::Tuple(items.iter().map(|item| self.ty_from_ast_for_layout(item, generics)).collect())
            }
            Ty::Array(args, _) => Type::array(self.ty_from_ast_for_layout(&args[0], generics), Type::Unknown),
            _ => Type::Unknown,
        }
    }
}

/// A loop around the code being checked.
#[derive(Default)]
struct LoopFrame {
    /// It is a `loop`, the only one whose `break` gives a value.
    takes_value: bool,
    expected: Option<Type>,
    /// What the `break`s so far give, once there is one.
    value: Option<Type>,
}

struct FunctionContext<'a> {
    scopes: Vec<HashMap<LocalId, Binding>>,
    expected_return: &'a Type,
    loops: Vec<LoopFrame>,
    in_unsafe: bool,
    in_iter: bool,
    /// Whether type-checking is currently inside a `comptime { .. }`
    /// block or a `comptime fn`'s own body (`phase-9-comptime` Decision
    /// 5) — gates whether a `comptime fn` call is allowed
    /// (`require_comptime`).
    in_comptime: bool,
    generics: HashMap<String, Type>,
    const_values: HashMap<String, Type>,
    /// The receiver is `&self` or `&mut self`; its binding has the type `Self`.
    borrows_self: bool,
    /// How many of `scopes` belong to the function around the closure being
    /// checked: a local in one of them is a capture.
    captured_scopes: usize,
    /// How many of `scopes` lie outside a `move` closure being checked, which
    /// can't change what it captured.
    frozen_scopes: usize,
    item: String,
    bounds: HashMap<String, Vec<Bound>>,
    closure_params: NodeMap<Vec<Type>>,
    unresolved_closure_params: Vec<Span>,
    open_lets: OpenLets,
    dims: named::DimState,
}

/// Unannotated `let`s whose value leaves a callee's generic parameter open
/// (`let v = Vec::new();`). A first pass binds each with that parameter as
/// an open variable that later uses solve (`v.push(1)`); the second pass
/// checks the function again with the solved type as the `let`'s annotation.
#[derive(Default)]
struct OpenLets {
    /// This pass's open `let`s: the binding's type over open variables.
    open: Vec<(Option<NodeId>, Type, Span)>,
    /// Each `if` and `match` with a branch that leaves such a parameter open
    /// and another that says what it is (`if c { names } else { Vec::new() }`),
    /// with the type they have together. The second pass expects it of both.
    branches: Vec<(Option<NodeId>, Type)>,
    /// The previous pass's solutions, read as annotations.
    solved: NodeMap<Type>,
    /// How many names `separate_open_params` has given out.
    separated: usize,
}

fn check_attached_function(
    function: &FnDecl,
    type_name: &str,
    self_ty: &Type,
    owner_params: &[ast::GenericParam],
    program: &Program,
    reporter: &mut Reporter,
) {
    program.self_types.borrow_mut().insert(function, self_ty.clone());
    let key = (type_name.to_string(), function.name.clone());
    let signature = program.methods.get(&key).or_else(|| program.associated.get(&key));
    if let Some(signature) = signature {
        check_method_generics_inferable(function, type_name, signature, reporter);
        check_function(
            function,
            &format!("{type_name}::{}", function.name),
            signature,
            owner_params,
            program,
            reporter,
        );
    }
}

/// Whether `ty` mentions the generic/const parameter `name` — directly, in
/// a dimension position, or nested inside a struct/enum/tuple/slice/
/// pointer/borrow/function/pack type.
fn type_references_param(ty: &Type, name: &str) -> bool {
    match ty {
        Type::Generic(other) | Type::Spread(other) => other == name,
        Type::Dim(Dim::Const(expr)) => expr.any_name(|found| found == name),
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Pack(args) | Type::Tuple(args) | Type::Array(args) => {
            args.iter().any(|arg| type_references_param(arg, name))
        }
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) | Type::TypeValue(ty) => {
            type_references_param(ty, name)
        }
        Type::Fn(params, ret, ..) => {
            params.iter().any(|param| type_references_param(param, name)) || type_references_param(ret, name)
        }
        _ => false,
    }
}

/// A method's own generic/const parameter that appears in neither its
/// parameter types nor its return type can never be supplied at a call
/// site — Paco has no turbofish syntax — and a call to the method panics
/// MIR lowering today instead of failing to type-check. Reject it at
/// check time with the same "cannot infer" diagnostic family
/// `PACO-E0344` already used for an unproved dimension parameter. Only
/// the method's own declared generics are checked here: `owner_params`
/// (the enclosing type/`methods<>` block's generics) are resolved by
/// `Self` at the call site, not by this
/// method's own signature.
fn check_method_generics_inferable(
    function: &FnDecl,
    type_name: &str,
    signature: &FunctionSig,
    reporter: &mut Reporter,
) {
    for param in &function.generics {
        if !param.takes_argument() || param.is_dim() {
            continue;
        }
        let appears = signature
            .body_params
            .iter()
            .chain(std::iter::once(&signature.return_ty))
            .any(|ty| type_references_param(ty, &param.name));
        if !appears {
            reporter.push(
                Diagnostic::error(
                    "PACO-E0344",
                    param.span,
                    format!(
                        "cannot infer `{}`: it does not appear in `{type_name}::{}`'s parameters or return type",
                        param.name, function.name
                    ),
                )
                .with_note("Paco has no turbofish syntax to supply it explicitly; use it in a parameter or return type, or remove it"),
            );
        }
    }
}

fn is_differentiable(function: &FnDecl) -> bool {
    function.attrs.iter().any(|attr| attr.name == "differentiable")
}

/// The `Differentiable` items `ty` lacks: `type Tangent`, `zero_tangent`,
/// `move_by`. Float types with arithmetic have them natively.
fn missing_differentiable_items(ty: &Type, program: &Program) -> Vec<&'static str> {
    let Type::Struct(name, _) = ty else { return vec!["Tangent", "zero_tangent", "move_by"] };
    let mut missing = Vec::new();
    if program.named_impl(ty, "Differentiable").is_some() {
        return missing;
    }
    if !program.structs.get(name).is_some_and(|info| info.assoc.iter().any(|(assoc, _)| assoc == "Tangent")) {
        missing.push("Tangent");
    }
    for method in ["zero_tangent", "move_by"] {
        if !program.methods.contains_key(&(name.clone(), method.to_string())) {
            missing.push(method);
        }
    }
    missing
}

/// `dims` names the dimension parameters in scope: they are never
/// differentiable inputs, only positions of a differentiable value's type.
fn is_differentiable_type(ty: &Type, float_params: &HashSet<String>, program: &Program) -> bool {
    match ty {
        Type::Float(width) => width.has_arithmetic(),
        Type::Generic(name) => float_params.contains(name),
        Type::Borrow { ty, .. } => is_differentiable_type(ty, float_params, program),
        Type::Tuple(items) => {
            !items.is_empty() && items.iter().all(|item| is_differentiable_type(item, float_params, program))
        }
        Type::Struct(..) => missing_differentiable_items(ty, program).is_empty(),
        _ => false,
    }
}

fn differentiable_type_note(ty: &Type, program: &Program) -> String {
    let inner = match ty {
        Type::Borrow { ty, .. } => ty,
        other => other,
    };
    match inner {
        Type::Struct(..) => format!(
            "; `{}` does not satisfy `stdlib::autodiff::Differentiable`: it has no {}",
            inner.name(),
            missing_differentiable_items(inner, program)
                .iter()
                .map(|item| format!("`{item}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => String::new(),
    }
}

fn check_differentiable_signature(
    function: &FnDecl,
    signature: &FunctionSig,
    owner_params: &[ast::GenericParam],
    program: &Program,
    reporter: &mut Reporter,
) {
    let float_params: HashSet<String> = owner_params
        .iter()
        .chain(&function.generics)
        .filter(|param| {
            param.bounds.iter().any(|bound| {
                matches!(bound, Ty::Path(path, _) if path.last().is_some_and(|name| name == "Float" || name == "Differentiable"))
            })
        })
        .map(|param| param.name.clone())
        .collect();
    let mut in_out = Vec::new();
    for (param, ty) in function.params.iter().zip(&signature.body_params) {
        let name = match &param.pattern {
            Pat::Ident(name, _) => name.clone(),
            _ => "_".to_string(),
        };
        if !is_differentiable_type(ty, &float_params, program) {
            reporter.push(Diagnostic::error(
                "PACO-E0341",
                param.span,
                format!(
                    "`#[differentiable]` function `{}`: parameter `{name}` has type `{}`; only floating-point scalars and `Differentiable` types (or borrows and tuples of them) can be differentiated{}",
                    function.name,
                    ty.name(),
                    differentiable_type_note(ty, program)
                ),
            ));
        } else if matches!(ty, Type::Borrow { mutable: true, .. }) {
            in_out.push(name);
        }
    }
    if signature.return_ty == Type::Unit {
        if in_out.len() != 1 {
            let found = if in_out.is_empty() {
                "it has none".to_string()
            } else {
                format!("it has {}", in_out.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(" and "))
            };
            reporter.push(Diagnostic::error(
                "PACO-E0813",
                function.span,
                format!(
                    "`#[differentiable]` function `{}` returns `()`, so its result is the final value of its one differentiable `&mut` parameter, but {found}",
                    function.name
                ),
            ));
        }
    } else if !is_differentiable_type(&signature.return_ty, &float_params, program) {
        reporter.push(Diagnostic::error(
            "PACO-E0341",
            function.span,
            format!(
                "`#[differentiable]` function `{}` returns `{}`; it must return a floating-point scalar or a `Differentiable` type (or a tuple of them){}",
                function.name,
                signature.return_ty.name(),
                differentiable_type_note(&signature.return_ty, program)
            ),
        ));
    }
}

/// `f`'s path in `#[derivative(of = f)]`, with the attribute's span.
pub fn derivative_of(function: &FnDecl) -> Option<(Vec<String>, Span)> {
    let attr = function.attrs.iter().find(|attr| attr.name == "derivative")?;
    match attr.args.as_slice() {
        [ast::AttributeArg::Assign(key, path, _)] if key == "of" => Some((path.clone(), attr.span)),
        _ => Some((Vec::new(), attr.span)),
    }
}

fn signature_text(params: &[Type], result: &Type) -> String {
    format!("({}) -> {}", params.iter().map(Type::name).collect::<Vec<_>>().join(", "), result.name())
}

/// `#[derivative(of = f)] fn d(<f's params>) -> (<f's result>, P)`, with
/// `P: Pullback<Seed = <f's result tangent>, Gradients = <f's parameter tangents>>`.
fn check_derivatives(module: &Module, program: &Program, reporter: &mut Reporter) {
    let mut registered: HashMap<String, Span> = HashMap::new();
    for item in &module.items {
        let Item::Fn(function) = item else { continue };
        let Some((path, span)) = derivative_of(function) else { continue };
        let mut fail = |message: String| reporter.push(Diagnostic::error("PACO-E0814", span, message));
        if path.is_empty() {
            fail("`#[derivative]` needs the function it differentiates: `#[derivative(of = f)]`".to_string());
            continue;
        }
        let key = path.join("::");
        // `of` names either a free function (`program.functions`) or, when
        // `path`'s last segment is a method and the rest a type path, a
        // method (`program.methods`) — its receiver, if any, counts as its
        // first parameter, borrowed when the method borrows it.
        let of = program.functions.get(&key).or_else(|| {
            let (method_name, type_path) = path.split_last()?;
            if type_path.is_empty() {
                return None;
            }
            let type_key = program.resolve_type_key(type_path);
            program.methods.get(&(type_key, method_name.clone()))
        });
        let (Some(of), Some(own)) = (of, program.functions.get(&function.name)) else {
            fail(format!("`#[derivative(of = {key})]`: no function or method named `{key}` is in scope"));
            continue;
        };
        let mut of_params = if of.receiver.is_some() { of.body_params.clone() } else { of.params.clone() };
        if let Some(Receiver { mutable, by_value: false }) = of.receiver
            && let Some(receiver) = of_params.first_mut()
        {
            *receiver = Type::Borrow { mutable, ty: Box::new(receiver.clone()) };
        }
        if registered.insert(key.clone(), span).is_some() {
            fail(format!("`{key}` already has a `#[derivative]`; a function has at most one"));
            continue;
        }
        if own.params != of_params {
            fail(format!(
                "`#[derivative(of = {key})]` function `{}` has signature `{}`, but `{key}` has `{}`; the parameters must be identical",
                function.name,
                signature_text(&own.params, &own.return_ty),
                signature_text(&of_params, &of.return_ty)
            ));
            continue;
        }
        let pullback = match &own.return_ty {
            Type::Tuple(items) if items.len() == 2 && items[0] == of.return_ty => items[1].clone(),
            other => {
                fail(format!(
                    "`#[derivative(of = {key})]` function `{}` returns `{}`; it must return `({}, P)` where `P` satisfies `stdlib::autodiff::Pullback`",
                    function.name,
                    other.name(),
                    of.return_ty.name()
                ));
                continue;
            }
        };
        let has_method = program.named_impl(&pullback, "Pullback").is_some()
            || matches!(&pullback, Type::Struct(name, _) if program.methods.contains_key(&(name.clone(), "pullback".to_string())));
        let (Some(seed), Some(gradients), true) = (
            program.named_assoc(&pullback, "Pullback", "Seed"),
            program.named_assoc(&pullback, "Pullback", "Gradients"),
            has_method,
        ) else {
            fail(format!(
                "`{}` does not satisfy `stdlib::autodiff::Pullback`: it needs `type Seed`, `type Gradients` and `fn pullback(self, seed: Self::Seed) -> Self::Gradients`",
                pullback.name()
            ));
            continue;
        };
        let expected_seed = gradient_type(&of.return_ty, program);
        let tangents: Vec<Type> = of_params
            .iter()
            .filter(|param| is_differentiable_type(param, &HashSet::new(), program))
            .map(|param| gradient_type(param, program))
            .collect();
        let expected_gradients = match tangents.as_slice() {
            [single] => single.clone(),
            _ => Type::Tuple(tangents),
        };
        if seed != expected_seed || gradients != expected_gradients {
            fail(format!(
                "`{}`'s `Seed = {}` and `Gradients = {}` must be `Seed = {}` (the tangent of `{key}`'s result) and `Gradients = {}` (the tangents of its differentiable parameters)",
                pullback.name(),
                seed.name(),
                gradients.name(),
                expected_seed.name(),
                expected_gradients.name()
            ));
        }
    }
}

/// `ty`'s `Differentiable::Tangent`: itself for a float, the declared
/// `type Tangent` for a struct.
fn gradient_type(ty: &Type, program: &Program) -> Type {
    match ty {
        Type::Borrow { ty, .. } => gradient_type(ty, program),
        Type::Tuple(items) => Type::Tuple(items.iter().map(|item| gradient_type(item, program)).collect()),
        Type::Struct(..) => program.named_assoc(ty, "Differentiable", "Tangent").unwrap_or_else(|| ty.clone()),
        other => other.clone(),
    }
}

/// `grad(f, inputs) -> (output, gradients)`: `inputs` is `f`'s argument or a
/// tuple of its arguments; each gradient has its input's type.
fn infer_grad_call(
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let [function, inputs] = args else {
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("`grad` expects 2 arguments (a function and its inputs), found {}", args.len()),
        ));
        return Type::Error;
    };
    let target = match function {
        Expr::Ident(name, _) => program.functions.get(name).map(|signature| (name, signature)),
        _ => None,
    };
    let Some((name, signature)) = target else {
        reporter.push(Diagnostic::error(
            "PACO-E0341",
            expr_span(function),
            "`grad` expects the name of a `#[differentiable]` function",
        ));
        return Type::Error;
    };
    if !program.differentiable.contains(name) {
        reporter.push(Diagnostic::error(
            "PACO-E0341",
            expr_span(function),
            format!("`{name}` is not `#[differentiable]`; mark it to take its gradient"),
        ));
        return Type::Error;
    }
    let function_ty = Type::Fn(
        signature.params.clone(),
        Box::new(signature.return_ty.clone()),
        signature.extern_abi.clone(),
        signature.requires_unsafe,
        false,
    );
    program.types.borrow_mut().insert(function, function_ty);
    let expected_inputs = match signature.params.as_slice() {
        [single] => single.clone(),
        many => Type::Tuple(many.to_vec()),
    };
    let actual_inputs = infer_expr(inputs, program, context, reporter);
    let mut substitutions = call_substitutions(&signature.generics);
    if !unify_type(&expected_inputs, &actual_inputs, &mut substitutions) {
        reporter.push(mismatch_diagnostic(span, "", &expected_inputs, &actual_inputs));
        return Type::Error;
    }
    record_call_generics(function, &signature.generics, &substitutions, program);
    let output = substitute_generics(&signature.return_ty, &substitutions);
    let gradients = gradient_type(&substitute_generics(&expected_inputs, &substitutions), program);
    let output = if output == Type::Unit {
        signature
            .params
            .iter()
            .find_map(|param| match param {
                Type::Borrow { mutable: true, ty } => Some(substitute_generics(ty, &substitutions)),
                _ => None,
            })
            .unwrap_or(Type::Unit)
    } else {
        output
    };
    if !matches!(&output, Type::Float(_) | Type::Generic(_) | Type::Error) {
        reporter.push(Diagnostic::error(
            "PACO-E0813",
            expr_span(function),
            format!(
                "`grad` needs a floating-point scalar result, but the result of `{name}` is `{}`; return a scalar computed from it",
                output.name()
            ),
        ));
        return Type::Tuple(vec![Type::Error, gradients]);
    }
    Type::Tuple(vec![output, gradients])
}

/// The call-site replacement for any of `stdlib::test`'s nine
/// `#[builtin(name)]` assertion functions: `stdlib/test.paco`'s written
/// signature declares a required `message: string` (ordinary Paco has no
/// optional-parameter syntax), but a real call may omit it, exactly as
/// `grad`'s call sites already bypass its own written signature. The
/// function's own bare name is its "assert kind". Always returns `Unit`.
fn infer_test_assert_call(
    call: &Expr,
    name: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let kind = name.rsplit("::").next().unwrap_or(name);
    let arity = if matches!(kind, "assert_eq" | "assert_ne") { 2 } else { 1 };
    if args.len() != arity && args.len() != arity + 1 {
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("`{kind}` expects {arity} or {} arguments, found {}", arity + 1, args.len()),
        ));
        return Type::Unit;
    }
    let (main_args, message) = args.split_at(arity);
    if let [message] = message {
        let actual = infer_expr(message, program, context, reporter);
        if actual != Type::String {
            reporter.push(mismatch_diagnostic(expr_span(message), "", &Type::String, &actual));
        }
    }
    match kind {
        "assert" | "assert_true" | "assert_false" => {
            let actual = infer_expr(&main_args[0], program, context, reporter);
            if actual != Type::Bool {
                reporter.push(mismatch_diagnostic(expr_span(&main_args[0]), "", &Type::Bool, &actual));
            }
        }
        "assert_eq" | "assert_ne" => {
            let (left, right) =
                infer_operands(call, BinaryOp::Eq, &main_args[0], &main_args[1], program, context, reporter);
            let mut substitutions = HashMap::new();
            if matches!(&left, Type::Struct(..) | Type::Enum(..)) {
                infer_equality(call, left, right, span, program, context, reporter);
            } else if !unify_type(&left, &right, &mut substitutions) {
                reporter.push(mismatch_diagnostic(span, "", &left, &right));
            }
        }
        "assert_some" | "assert_none" => {
            let actual = infer_expr(&main_args[0], program, context, reporter);
            if !matches!(&actual, Type::Enum(enum_name, _) if enum_name == "Option") {
                let expected = Type::Enum("Option".to_string(), vec![Type::Generic("T".to_string())]);
                reporter.push(mismatch_diagnostic(expr_span(&main_args[0]), "", &expected, &actual));
            }
        }
        "assert_ok" | "assert_err" => {
            let actual = infer_expr(&main_args[0], program, context, reporter);
            if !matches!(&actual, Type::Enum(enum_name, _) if enum_name == "Result") {
                let expected = Type::Enum(
                    "Result".to_string(),
                    vec![Type::Generic("T".to_string()), Type::Generic("E".to_string())],
                );
                reporter.push(mismatch_diagnostic(expr_span(&main_args[0]), "", &expected, &actual));
            }
        }
        _ => unreachable!("only the nine known builtin-test names reach `infer_test_assert_call`"),
    }
    Type::Unit
}

/// The type `Self` names in the declaration of `name`: `Pair<T>`.
pub fn nominal_self_type(name: &str, params: &[ast::GenericParam], is_enum: bool) -> Type {
    let args = ast::generic_names(params).into_iter().map(Type::Generic).collect();
    if is_enum { Type::Enum(name.to_string(), args) } else { Type::Struct(name.to_string(), args) }
}

fn const_value_types(params: &[ast::GenericParam]) -> impl Iterator<Item = (String, Type)> + '_ {
    params.iter().filter_map(|param| match param.kind {
        ast::GenericParamKind::Const(_) | ast::GenericParamKind::Dim => {
            Some((param.name.clone(), Type::Int(IntWidth::I64)))
        }
        ast::GenericParamKind::ConstPack(_) => {
            Some((param.name.clone(), Type::Slice(Box::new(Type::Int(IntWidth::I64)))))
        }
        _ => None,
    })
}

/// The traits a type derives, and its fields.
#[derive(Clone, Debug, Default)]
struct Derives {
    traits: Vec<String>,
    params: Vec<ast::GenericParam>,
    fields: Vec<(String, Type, Span)>,
}

/// Checks the body of `methods`' `function`. Errors in one a derive generated
/// that come from a field without the trait are one error, at the field.
fn check_derived_function(
    function: &FnDecl,
    type_name: &str,
    program: &Program,
    reporter: &mut Reporter,
    check: impl FnOnce(&mut Reporter),
) {
    let derived = program.derives.get(type_name).and_then(|derives| {
        let id = derives.traits.iter().find(|id| program.requires_method(id, &function.name))?;
        Some((id, derives))
    });
    let Some((id, derives)) = derived else { return check(reporter) };
    let mut own = Reporter::new();
    check(&mut own);
    let missing = own.has_errors().then(|| program.underivable_field(id, derives)).flatten();
    match missing {
        Some(diagnostic) => reporter.push(diagnostic),
        None => own.diagnostics().iter().for_each(|diagnostic| reporter.push(diagnostic.clone())),
    }
}

fn check_methods_block(block: &MethodsBlock, program: &Program, reporter: &mut Reporter) {
    let target_ty = program.ty_from_ast(&block.target, &program.params_env(&block.generics), reporter);
    if block.trait_ref.is_some() && !program.is_collected(block) {
        return;
    }
    let Some(type_name) = target_type_name(&target_ty).or_else(|| program.default_owner_of(block)) else {
        return;
    };
    let mut owner_params = block.generics.clone();
    for arg in nominal_generic_args(&target_ty) {
        if let Type::Generic(name) = arg
            && !owner_params.iter().any(|param| &param.name == name)
        {
            owner_params.push(ast::GenericParam {
                name: name.clone(),
                kind: ast::GenericParamKind::Type,
                bounds: Vec::new(),
                span: block.span,
            });
        }
    }
    for method in &block.methods {
        check_derived_function(method, &type_name, program, reporter, |reporter| {
            check_attached_function(method, &type_name, &target_ty, &owner_params, program, reporter);
        });
    }
}

fn check_function(
    function: &FnDecl,
    item: &str,
    signature: &FunctionSig,
    owner_params: &[ast::GenericParam],
    program: &Program,
    reporter: &mut Reporter,
) {
    program.return_types.borrow_mut().insert(function, signature.return_ty.clone());
    if is_differentiable(function) {
        check_differentiable_signature(function, signature, owner_params, program, reporter);
    }
    let mut generics = generic_substitutions(&signature.generics);
    for name in ast::generic_names(owner_params) {
        generics.insert(name.clone(), Type::Generic(name));
    }
    if let Some(bounds) = program.bounds.get(item) {
        generics.extend(program.projections(bounds, &generics, None));
        let open = program.open_projections(bounds);
        if !open.is_empty() {
            program.fn_projections.borrow_mut().insert(function, open);
        }
    }
    if function.is_unread {
        // Lowering declares the function from these.
        let mut types = program.param_types.borrow_mut();
        for (param, ty) in function.params.iter().zip(&signature.body_params) {
            types.insert(param, ty.clone());
        }
        return;
    }
    let previous_rigid = named::set_rigid(HashSet::new());
    named::set_params(owner_params.iter().chain(&function.generics));
    let const_values: HashMap<String, Type> =
        const_value_types(owner_params).chain(const_value_types(&function.generics)).collect();
    let mut first_pass = Reporter::new();
    let recorded = program.instantiations.borrow().len();
    let (closure_params, solved_lets) = check_function_body(
        function,
        owner_params,
        item,
        signature,
        &generics,
        &const_values,
        NodeMap::new(),
        NodeMap::new(),
        program,
        &mut first_pass,
    );
    let mut last_pass = first_pass;
    if !closure_params.is_empty() || !solved_lets.is_empty() {
        last_pass = Reporter::new();
        program.instantiations.borrow_mut().truncate(recorded);
        check_function_body(
            function,
            owner_params,
            item,
            signature,
            &generics,
            &const_values,
            closure_params,
            solved_lets,
            program,
            &mut last_pass,
        );
    }
    if !last_pass.has_errors() {
        unsettled::report(&function.body, &generics, program, &mut last_pass);
    }
    for diagnostic in last_pass.diagnostics() {
        reporter.push(diagnostic.clone());
    }
    named::set_rigid(previous_rigid);
}

#[allow(clippy::too_many_arguments)]
fn check_function_body(
    function: &FnDecl,
    owner_params: &[ast::GenericParam],
    item: &str,
    signature: &FunctionSig,
    generics: &HashMap<String, Type>,
    const_values: &HashMap<String, Type>,
    closure_params: NodeMap<Vec<Type>>,
    solved_lets: NodeMap<Type>,
    program: &Program,
    reporter: &mut Reporter,
) -> (NodeMap<Vec<Type>>, NodeMap<Type>) {
    let second_pass = !closure_params.is_empty() || !solved_lets.is_empty();
    take_open_solutions();
    let own_params = generics.iter().filter(|(name, ty)| matches!(ty, Type::Generic(own) if own == *name));
    let own_params = own_params.map(|(name, _)| name.clone()).filter(|name| {
        let mut params = owner_params.iter().chain(&function.generics);
        !is_atom(name)
            && params.all(|param| {
                param.name != *name
                    || matches!(
                        param.kind,
                        ast::GenericParamKind::Type
                            | ast::GenericParamKind::Projection
                            | ast::GenericParamKind::Const(_)
                    )
            })
    });
    let own_params = own_params.collect();
    let outer_params = OWN_PARAMS.with(|params| params.replace(own_params));
    let placeholder = Type::Unit;
    let mut context = FunctionContext {
        scopes: vec![HashMap::new()],
        expected_return: &placeholder,
        loops: Vec::new(),
        in_unsafe: false,
        captured_scopes: 0,
        frozen_scopes: 0,
        borrows_self: matches!(
            function.params.first(),
            Some(Param { pattern: Pat::Ident(name, _), ty: Ty::Borrow { .. }, .. }) if name == "self"
        ),
        in_iter: function.is_iter,
        in_comptime: function.is_comptime
            || signature
                .body_params
                .iter()
                .chain([&signature.return_ty])
                .any(|ty| matches!(ty, Type::TypeValue(_) | Type::Code)),
        generics: generics.clone(),
        const_values: const_values.clone(),
        item: item.to_string(),
        bounds: program.bounds.get(item).into_iter().flatten().cloned().collect(),
        closure_params,
        unresolved_closure_params: Vec::new(),
        open_lets: OpenLets { solved: solved_lets, ..OpenLets::default() },
        dims: Default::default(),
    };
    let dim_params = named::open_dim_params(owner_params.iter().chain(&function.generics), program, &mut context);
    // An `iter fn` declares the type of its items, which each `yield` gives.
    let declared = match &signature.return_ty {
        Type::Struct(_, item) if function.is_iter && item.len() == 1 => &item[0],
        ty => ty,
    };
    let return_ty = named::rename(declared, &dim_params);
    let mut context = FunctionContext { expected_return: &return_ty, ..context };
    for (param, param_ty) in function.params.iter().zip(&signature.body_params) {
        let param_ty = &named::rename(param_ty, &dim_params);
        program.param_types.borrow_mut().insert(param, param_ty.clone());
        if let Some(id) = program.locals.pat(&param.pattern) {
            let ty = match &param.pattern {
                Pat::Ident(name, span) if receiver_from_param(param).is_none() => {
                    named::open_binding(param_ty.clone(), name, id, *span, program, &mut context)
                }
                _ => param_ty.clone(),
            };
            let mutable = receiver_from_param(param).is_some_and(|receiver| receiver.mutable);
            define_local(id, Binding { ty, mutable, closure: None, named_at: None }, program, &mut context);
        }
    }
    context.dims.return_ty = function.return_ty.clone();

    if let Some(tail) = &function.body.tail {
        seed_closure_params(tail, Some(&return_ty), &mut context);
        named::set_hint(tail, return_ty.clone(), &mut context);
    }
    let actual = infer_block(&function.body, program, &mut context, reporter);
    // `iter fn`'s declared return type names the item `yield` produces, not
    // what the body evaluates to when it falls off the end (which just
    // means the generator is exhausted) — so it is checked per-`yield`
    // above, not against the body's own trailing type here.
    if !function.is_iter {
        let mut actual = resolve_against_expected(&return_ty, actual, &context);
        if let Some(tail) = &function.body.tail {
            recache(program, tail, &actual);
            actual = coerce(tail, &return_ty, actual, program, &context, reporter);
        }
        named::check_return(
            function.span,
            function.body.tail.as_deref(),
            &return_ty,
            &actual,
            program,
            &context,
            reporter,
        );
    }
    report_unresolved_closure_params(&context, reporter);
    let solved = solve_open_lets(&mut context, second_pass, program, reporter);
    OWN_PARAMS.with(|params| params.replace(outer_params));
    (context.closure_params, solved)
}

thread_local! {
    /// The type parameters of the function whose body is being checked.
    static OWN_PARAMS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// What `unify_type` bound each open `let` variable to, in order.
    static OPEN_SOLUTIONS: RefCell<Vec<(String, Type)>> = const { RefCell::new(Vec::new()) };
}

/// An open `let` variable: a generic parameter a callee left unbound.
/// Whether `name` is a type parameter of the function being checked, whose
/// type no call in its body can choose.
fn is_own_param(name: &str) -> bool {
    OWN_PARAMS.with(|params| params.borrow().contains(name))
}

fn is_open_var(name: &str) -> bool {
    name.starts_with('$')
}

fn note_open_solution(name: &str, ty: &Type) {
    if is_open_var(name) && !matches!(ty, Type::Unknown | Type::Error) && *ty != Type::Generic(name.to_string()) {
        OPEN_SOLUTIONS.with(|solutions| solutions.borrow_mut().push((name.to_string(), ty.clone())));
    }
}

fn take_open_solutions() -> Vec<(String, Type)> {
    OPEN_SOLUTIONS.with(|solutions| std::mem::take(&mut *solutions.borrow_mut()))
}

/// The binding type of an unannotated `let` whose value is `ty`, with each
/// generic parameter a callee left unbound (`Vec::new()`'s `T`) renamed to a
/// fresh open variable for this function's uses to solve.
fn open_let(statement: &LetStmt, ty: &Type, program: &Program, context: &mut FunctionContext<'_>) -> Type {
    let mut names = Vec::new();
    unbound_generics(ty, &context.generics, program, &mut names);
    names.retain(|name| !is_open_var(name));
    if names.is_empty() {
        return ty.clone();
    }
    let first = context.open_lets.open.len();
    let vars: HashMap<String, Type> = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| (name, Type::Generic(format!("${}_{index}", first))))
        .collect();
    let opened = substitute_generics(ty, &vars);
    context.open_lets.open.push((statement.node(), opened.clone(), statement.span));
    opened
}

/// The type of a value that is one part of a larger one (a field, a tuple
/// element, an argument), with each parameter its callee left unbound under a
/// name of its own: two `Vec::new()` both leave `Vec`'s `T`, and one name for
/// both would give them one type.
fn separate_open_params(ty: Type, program: &Program, context: &mut FunctionContext<'_>) -> Type {
    let mut names = Vec::new();
    unbound_generics(&ty, &context.generics, program, &mut names);
    names.retain(|name| !is_open_var(name) && !is_separated(name));
    if names.is_empty() {
        return ty;
    }
    let mut separated = HashMap::new();
    for name in names {
        context.open_lets.separated += 1;
        let written = name.split('#').next().unwrap_or(&name);
        let own = Type::Generic(format!("{written}#{}", context.open_lets.separated));
        separated.insert(name, own);
    }
    substitute_generics(&ty, &separated)
}

/// Whether `separate_open_params` made this name. `call_substitutions` puts a
/// `0` after the `#`, and `fresh_enum_params` the enum's name.
fn is_separated(name: &str) -> bool {
    name.rsplit_once('#')
        .is_some_and(|(_, index)| index != "0" && index.starts_with(|first: char| first.is_ascii_digit()))
}

/// Type parameters in `ty` that are not `known`, open variables included,
/// leaving out a dimension or const argument, which has its own inference.
fn unbound_generics(ty: &Type, known: &HashMap<String, Type>, program: &Program, out: &mut Vec<String>) {
    match ty {
        Type::Generic(name) if type_has_foreign_generic(ty, known) && !out.contains(name) => out.push(name.clone()),
        Type::Struct(name, args) | Type::Enum(name, args) => {
            let kinds = program.structs.get(name).map(|info| &info.kinds);
            let kinds = kinds.or_else(|| program.enums.get(name).map(|info| &info.kinds));
            for (index, arg) in args.iter().enumerate() {
                if kinds.and_then(|kinds| kinds.get(index)).is_none_or(|kind| *kind == ParamKind::Type) {
                    unbound_generics(arg, known, program, out);
                }
            }
        }
        Type::Tuple(items) => items.iter().for_each(|item| unbound_generics(item, known, program, out)),
        Type::Array(args) => unbound_generics(&args[0], known, program, out),
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => {
            unbound_generics(ty, known, program, out)
        }
        _ => {}
    }
}

/// Each open `let`'s type with its variables replaced by the first type a
/// use bound them to. One still open — or only opened on the second pass,
/// too late for its solution to reach the value — needs an annotation.
///
/// A closure's parameters may have one of those types too: the second pass
/// starts from what this one inferred for them.
fn solve_open_lets(
    context: &mut FunctionContext<'_>,
    second_pass: bool,
    program: &Program,
    reporter: &mut Reporter,
) -> NodeMap<Type> {
    let unbound = |ty: &Type, known: &HashMap<String, Type>| {
        let mut names = Vec::new();
        unbound_generics(ty, known, program, &mut names);
        names
    };
    // A solution may name another open variable, solved in turn below.
    let mut known = context.generics.clone();
    for (_, ty, _) in &context.open_lets.open {
        let vars = unbound(ty, &context.generics).into_iter().filter(|name| is_open_var(name));
        known.extend(vars.map(|name| (name, Type::Unknown)));
    }
    let mut bound: HashMap<String, Type> = HashMap::new();
    let mut found = take_open_solutions();
    let mut next = 0;
    while let Some((var, ty)) = found.get(next).cloned() {
        next += 1;
        if !unbound(&ty, &known).is_empty() {
            continue;
        }
        match bound.get(&var) {
            // Two uses of one variable: what one leaves open, the other may say.
            Some(first) => {
                unify_in_body(first, &ty, &mut HashMap::new());
                let more = take_open_solutions().into_iter().filter(|solution| !found.contains(solution));
                let more = more.collect::<Vec<_>>();
                found.extend(more);
            }
            None => {
                bound.insert(var, ty);
            }
        }
    }
    let mut solved = NodeMap::new();
    for (statement, ty, span) in &context.open_lets.open {
        let ty = substitute_generics(ty, &bound);
        let unknown = unbound(&ty, &context.generics);
        if !second_pass && unknown.is_empty() {
            solved.insert(*statement, ty);
            continue;
        }
        let blanks = unknown.into_iter().map(|name| (name, Type::Generic("_".to_string())));
        reporter.push(Diagnostic::error(
            "PACO-E0360",
            *span,
            format!(
                "cannot infer the type of this binding (`{}`); add a type annotation",
                substitute_generics(&ty, &blanks.collect()).name()
            ),
        ));
    }
    if !second_pass {
        for (branches, ty) in &context.open_lets.branches {
            let ty = substitute_generics(ty, &bound);
            if unbound(&ty, &context.generics).is_empty() {
                solved.insert(*branches, ty);
            }
        }
    }
    for param in context.closure_params.values_mut().flatten() {
        *param = substitute_generics(param, &bound);
    }
    solved
}

fn report_unresolved_closure_params(context: &FunctionContext<'_>, reporter: &mut Reporter) {
    for span in &context.unresolved_closure_params {
        reporter.push(Diagnostic::error(
            "PACO-E0335",
            *span,
            "cannot infer the type of this closure parameter; add a type annotation",
        ));
    }
}

/// Types a block. What follows a statement that never finishes is checked too:
/// it is lowered like the rest, into code nothing reaches. A block without a
/// final value never finishes when one of its statements doesn't.
fn infer_block(block: &Block, program: &Program, context: &mut FunctionContext<'_>, reporter: &mut Reporter) -> Type {
    context.scopes.push(HashMap::new());
    let mut finishes = true;
    for statement in &block.stmts {
        match statement {
            Stmt::Let(statement) => {
                context.dims.statement = Some(statement.span);
                check_let(statement, program, context, reporter)
            }
            Stmt::Expr(expr) => {
                context.dims.statement = Some(expr_span(expr));
                finishes &= infer_expr(expr, program, context, reporter) != Type::Never;
                todo::expect(expr, &Type::Unit, program);
            }
            Stmt::Item(_) => {}
        }
    }
    let without_tail = if finishes { Type::Unit } else { Type::Never };
    let result = block.tail.as_ref().map_or(without_tail, |expr| {
        context.dims.statement = Some(expr_span(expr));
        infer_expr(expr, program, context, reporter)
    });
    context.scopes.pop();
    named::end_scope(result, program, context)
}

/// A numeric literal has no width of its own: it takes the one the context
/// expects (a `let` annotation, an argument, a field, an operand, a return
/// type, ...), and is `i64` when nothing does. An integer that does not fit
/// the width it gets is an error.
fn infer_int_literal(
    expr: &Expr,
    value: i128,
    span: Span,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let width = match named::peek_hint(expr, context) {
        Some(Type::Int(width)) => width,
        _ => IntWidth::I64,
    };
    check_int_literal_range(value, width, span, reporter);
    Type::Int(width)
}

/// A float literal is `f64` unless the context expects another float width.
/// One that would round to infinity is an error.
fn infer_float_literal(
    expr: &Expr,
    value: f64,
    span: Span,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let width = match named::peek_hint(expr, context) {
        Some(Type::Float(width)) => width,
        _ => FloatWidth::F64,
    };
    if !width.round(value).is_finite() {
        let name = if width == FloatWidth::F64 { "f64" } else { width.name() };
        let message = format!("this float literal is too large for `{name}`");
        reporter.push(Diagnostic::error("PACO-E0329", span, message));
    }
    Type::Float(width)
}

/// Passes a tuple's expected element types on to its elements.
fn forward_tuple_hints(tuple: &Expr, items: &[Expr], context: &mut FunctionContext<'_>) {
    if let Some(Type::Tuple(expected)) = named::peek_hint(tuple, context)
        && expected.len() == items.len()
    {
        for (item, ty) in items.iter().zip(expected) {
            named::set_hint(item, ty, context);
        }
    }
}

/// Types a tuple. A `self` the method takes by borrow has its declared type as
/// an element, `&Self`, like any other parameter, unless the tuple is expected
/// to hold the value itself.
fn infer_tuple(
    tuple: &Expr,
    items: &[Expr],
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    forward_tuple_hints(tuple, items, context);
    let expected = match named::peek_hint(tuple, context) {
        Some(Type::Tuple(expected)) if expected.len() == items.len() => expected,
        _ => Vec::new(),
    };
    let mut types = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut ty = infer_expr(item, program, context, reporter);
        let borrowed_self = context.borrows_self && matches!(item, Expr::Ident(name, _) if name == "self");
        if borrowed_self && !matches!(ty, Type::Borrow { .. } | Type::Error) && expected.get(index) != Some(&ty) {
            let mutable = lookup(program, &context.scopes, item).is_some_and(|binding| binding.mutable);
            ty = Type::Borrow { mutable, ty: Box::new(ty) };
            program.types.borrow_mut().insert(item, ty.clone());
        }
        if let (Type::Never, Some(expected)) = (&ty, expected.get(index)) {
            ty = coerce(item, expected, ty, program, context, reporter);
        }
        types.push(separate_open_params(ty, program, context));
    }
    Type::Tuple(types)
}

/// Passes the type an `if` is expected to have on to both branches.
fn forward_if_hints(expr: &Expr, then_branch: &Block, else_branch: Option<&Expr>, context: &mut FunctionContext<'_>) {
    if let Some(hint) = named::peek_hint(expr, context) {
        if let Some(tail) = &then_branch.tail {
            named::set_hint(tail, hint.clone(), context);
        }
        if let Some(else_branch) = else_branch {
            named::set_hint(else_branch, hint, context);
        }
    }
}

/// Whether the value of `expr`, or a part it is built from (`Some(Vec::new())`),
/// has a type that still names a callee's parameter.
fn leaves_open(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    if program.types.borrow().get(expr).is_some_and(|ty| type_has_foreign_generic(ty, &context.generics)) {
        return true;
    }
    let open = |part: &Expr| leaves_open(part, program, context);
    match expr {
        Expr::Block(block) | Expr::Unsafe(block, _) => block.tail.as_deref().is_some_and(open),
        Expr::Comptime { expr, .. } => open(expr),
        Expr::If { then_branch, else_branch, .. } => {
            then_branch.tail.as_deref().is_some_and(open) || else_branch.as_deref().is_some_and(open)
        }
        Expr::Match { arms, .. } => arms.iter().any(|arm| open(&arm.body)),
        Expr::Tuple(items, _) => items.iter().any(open),
        Expr::Call { args, .. } | Expr::AssociatedCall { args, .. } => args.iter().any(open),
        Expr::StructLiteral { fields, .. } => fields.iter().any(|(_, value)| open(value)),
        _ => false,
    }
}

fn check_int_literal_range(value: i128, width: IntWidth, span: Span, reporter: &mut Reporter) {
    let (min, max) = width.range();
    if value < min || value > max {
        reporter.push(Diagnostic::error(
            "PACO-E0329",
            span,
            format!("integer literal `{value}` does not fit in `{}` (range {min}..={max})", width.name()),
        ));
    }
}

fn is_numeric_primitive(ty: &Type) -> bool {
    matches!(ty, Type::Int(_) | Type::Float(_) | Type::Char)
}

fn check_let(statement: &LetStmt, program: &Program, context: &mut FunctionContext<'_>, reporter: &mut Reporter) {
    let declared_ty = match &statement.ty {
        Some(ty) => Some(program.ty_from_ast(ty, &context.generics, reporter)),
        None => context.open_lets.solved.get(statement).cloned(),
    };
    let mut value_ty = statement.value.as_ref().map_or(Type::Unknown, |value| {
        seed_closure_params(value, declared_ty.as_ref(), context);
        if let Some(declared_ty) = &declared_ty {
            named::set_hint(value, declared_ty.clone(), context);
        }
        infer_expr(value, program, context, reporter)
    });

    if let Some(ref declared_ty) = declared_ty {
        value_ty = resolve_against_expected(declared_ty, value_ty, context);
        if let Some(value) = &statement.value {
            recache(program, value, &value_ty);
            value_ty = coerce(value, declared_ty, value_ty, program, context, reporter);
        }
    }

    let binding_ty = declared_ty.clone().unwrap_or_else(|| open_let(statement, &value_ty, program, context));
    if let Some(declared_ty) = declared_ty
        && !named::decays_to(&value_ty, &declared_ty)
    {
        if let Some((axis, name)) = named::dyn_escape(&declared_ty, &value_ty, program) {
            let diagnostic = named::escape_diagnostic(statement.span, axis, &name, "annotated as `Dyn`");
            reporter.push(named::escape_fixes(diagnostic, statement.value.as_ref(), axis, &name, None, program));
        } else {
            reporter.push(mismatch_diagnostic(statement.span, "", &declared_ty, &value_ty));
        }
    }
    let reported = reporter.diagnostics().len();
    bind_let_pattern(&statement.pattern, &binding_ty, statement.mutable, program, context, reporter);
    if reporter.diagnostics().len() == reported {
        check_irrefutable(&statement.pattern, &binding_ty, "`let`", program, reporter);
    }
    if let (Pat::Ident(_, span), false) = (&statement.pattern, statement.mutable)
        && let Some(id) = program.locals.pat(&statement.pattern)
        && let Some(binding) = context.scopes.last_mut().and_then(|scope| scope.get_mut(&id))
    {
        binding.named_at = Some(*span);
    }
    named::bind_witness(statement, program, context);
    if let Some(id) = program.locals.pat(&statement.pattern)
        && let Some(binding) = context.scopes.last().and_then(|scope| scope.get(&id))
    {
        named::record_shape(&statement.pattern, &binding.ty, program);
    }
    if let (Pat::Ident(..), Some(value @ Expr::Closure { .. })) = (&statement.pattern, &statement.value)
        && let Some(id) = program.locals.pat(&statement.pattern)
        && let Some(binding) =
            context.scopes.last_mut().expect("every construct that binds names pushes a scope first").get_mut(&id)
    {
        binding.closure = value.node();
    }
}

/// `name`'s bare-name value, when it names a foreign function or a Paco
/// `extern "<abi>" fn` item — the only two things a C function pointer type
/// coerces from. An ordinary Paco `fn` item has no such value form (its
/// name only resolves when called), matching a closure, which never
/// coerces either.
fn c_function_pointer_value(name: &str, program: &Program) -> Option<Type> {
    let signature = program.functions.get(name)?;
    let extern_abi = signature.extern_abi.clone()?;
    Some(Type::Fn(
        signature.params.clone(),
        Box::new(signature.return_ty.clone()),
        Some(extern_abi),
        signature.requires_unsafe,
        false,
    ))
}

/// The value a `fn` item's name has where it is not called: a `move fn` that
/// captured nothing.
fn fn_item_value(name: &str, span: Span, program: &Program, reporter: &mut Reporter) -> Option<Type> {
    let signature = program.functions.get(name)?;
    if program.builtin_grad.contains(name) || program.builtin_test_asserts.contains(name) {
        return None;
    }
    let reason = if signature.requires_comptime {
        "runs only at compile time"
    } else if !program.own_generics.contains_key(name) {
        "is built into the compiler"
    } else if signature.requires_unsafe {
        "is `unsafe`"
    } else if program.iter_functions.contains(name) {
        "is an `iter fn`"
    } else if !signature.generics.is_empty() {
        "is generic"
    } else {
        let ret = Box::new(signature.return_ty.clone());
        return Some(Type::Fn(signature.params.clone(), ret, None, false, true));
    };
    reporter.push(
        Diagnostic::error("PACO-E0306", span, format!("`{name}` cannot be used as a value: it {reason}"))
            .with_note(format!("write a closure that calls it, such as `|x| {name}(x)`")),
    );
    Some(Type::Error)
}

fn seed_closure_params(value: &Expr, expected: Option<&Type>, context: &mut FunctionContext<'_>) {
    if let (Expr::Closure { params, .. }, Some(Type::Fn(expected_params, ..))) = (value, expected)
        && params.len() == expected_params.len()
    {
        context.closure_params.get_or_insert_with(value, || expected_params.clone());
        context.dims.hints.insert(value, expected.expect("matched above").clone());
    }
}

/// Deeper than any tree the parser accepts: only code built by a `comptime`
/// function gets here.
const MAX_DEPTH: usize = MAX_CHAIN + 4 * MAX_NESTING;

fn infer_expr(expr: &Expr, program: &Program, context: &mut FunctionContext<'_>, reporter: &mut Reporter) -> Type {
    let depth = program.depth.get();
    if depth == MAX_DEPTH {
        reporter.push(Diagnostic::error("PACO-E0117", expr_span(expr), "nesting is too deep"));
        return Type::Error;
    }
    program.depth.set(depth + 1);
    let reported = reporter.diagnostics().len();
    let ty = infer_expr_uncached(expr, program, context, reporter);
    program.depth.set(depth);
    if matches!(expr, Expr::If { .. } | Expr::Match { .. })
        && ty != Type::Never
        && !type_has_foreign_generic(&ty, &context.generics)
    {
        todo::expect(expr, &ty, program);
    }
    check_arg_names(expr, reported, program, reporter);
    program.see_through.borrow_mut().remove(expr);
    program.seen_through.borrow_mut().remove(expr);
    program.types.borrow_mut().insert(expr, ty.clone());
    ty
}

/// Reports type arguments on a method call that recorded none.
fn check_takes_type_args(
    call: &Expr,
    method: &str,
    type_args: &[Ty],
    span: Span,
    program: &Program,
    reporter: &mut Reporter,
) {
    if !type_args.is_empty() && !program.call_generics.borrow().contains_key(call) {
        let found = type_args.len();
        let message = format!("generic arity mismatch for `{method}`: expected 0, found {found}");
        reporter.push(Diagnostic::error("PACO-E0316", span, message));
    }
}

fn infer_loop(
    expr: &Expr,
    body: &Block,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    // The loop that `for` and `while let` become starts where its body does.
    let takes_value = body.span.start() != span.start();
    let expected = named::take_hint(expr, context);
    context.loops.push(LoopFrame { takes_value, expected, value: None });
    infer_block(body, program, context, reporter);
    let ty = context.loops.pop().and_then(|frame| frame.value).unwrap_or(Type::Never);
    refine_breaks(program, body, &ty);
    ty
}

fn infer_spawn(expr: &Expr, program: &Program, context: &mut FunctionContext<'_>, reporter: &mut Reporter) -> Type {
    warn_blocking_calls_on_worker(expr, program, reporter);
    // It runs in a task: no loop out here is its own.
    let loops = std::mem::take(&mut context.loops);
    let inner = infer_expr(expr, program, context, reporter);
    context.loops = loops;
    Type::Struct("JoinHandle".to_string(), vec![inner])
}

/// Gives the values that leave a `loop` through `break` the type of the loop.
fn refine_breaks(program: &Program, body: &Block, target: &Type) {
    struct Breaks<'a>(&'a Program, &'a Type);
    impl ast::Visit for Breaks<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            match expr {
                Expr::Break(Some(value), _) => refine_branch(self.0, value, self.1),
                Expr::Loop { .. } | Expr::While { .. } | Expr::Closure { .. } => {}
                _ => ast::walk_expr(self, expr),
            }
        }
    }
    ast::walk_block(&mut Breaks(program, target), body);
}

fn infer_expr_uncached(
    expr: &Expr,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    match expr {
        Expr::Tuple(items, _) if items.is_empty() => Type::Unit,
        Expr::Tuple(items, _) => infer_tuple(expr, items, program, context, reporter),
        Expr::Array(items, span) => arrays::infer_literal(expr, items, *span, program, context, reporter),
        Expr::ArrayRepeat { value, len, .. } => arrays::infer_repeat(expr, value, len, program, context, reporter),
        Expr::Literal(Literal::Int(value), span) => infer_int_literal(expr, *value, *span, context, reporter),
        Expr::Literal(Literal::Float(value), span) => infer_float_literal(expr, *value, *span, context, reporter),
        Expr::Literal(Literal::Bool(_), _) => Type::Bool,
        Expr::Literal(Literal::String(_), _) => Type::String,
        Expr::Literal(Literal::Char(_), _) => Type::Char,
        Expr::Ident(name, span) => infer_ident(expr, name, *span, program, context, reporter),
        Expr::Block(block) => {
            if let Some(tail) = &block.tail {
                named::forward_hint(expr, tail, context);
            }
            infer_block(block, program, context, reporter)
        }
        Expr::Unsafe(block, _) => infer_unsafe(expr, block, program, context, reporter),
        Expr::If { .. } | Expr::Match { .. } => infer_branches(expr, program, context, reporter),
        Expr::Loop { body, span } => infer_loop(expr, body, *span, program, context, reporter),
        Expr::While { condition, body, span, .. } => infer_while(condition, body, *span, program, context, reporter),
        Expr::Call { callee, type_args, args, span, .. } => {
            infer_call(expr, callee, type_args, args, *span, program, context, reporter)
        }
        Expr::MethodCall { receiver, method, type_args, args, span, .. } => {
            let ty = infer_method_call(expr, receiver, method, args, *span, program, context, reporter);
            if ty != Type::Error {
                check_takes_type_args(expr, method, type_args, *span, program, reporter);
            }
            ty
        }
        Expr::AssociatedCall { ty, function, args, span, .. } => {
            infer_associated_call(expr, ty, function, args, *span, program, context, reporter)
        }
        Expr::StructLiteral { ty, fields, span } => {
            infer_struct_literal(expr, ty, fields, *span, program, context, reporter)
        }
        Expr::Field { base, field, span } => infer_field(base, field, *span, program, context, reporter),
        Expr::Binary { op, left, right, span } => {
            infer_binary(expr, *op, left, right, *span, program, context, reporter)
        }
        Expr::Unary { op, expr: operand, span } => infer_unary(expr, *op, operand, *span, program, context, reporter),
        Expr::Assign { target, value, span, .. } => infer_assign(target, value, *span, program, context, reporter),
        Expr::Return(value, span) => infer_return(value.as_deref(), *span, program, context, reporter),
        Expr::Break(value, span) => infer_break(value.as_deref(), *span, program, context, reporter),
        Expr::Continue(span) => {
            if context.loops.is_empty() {
                reporter.push(Diagnostic::error("PACO-E0308", *span, "continue cannot be used outside of a loop"));
            }
            Type::Never
        }
        Expr::Try { expr: inner, span } => {
            named::forward_hint(expr, inner, context);
            infer_try(expr, inner, *span, program, context, reporter)
        }
        Expr::Cast { expr, ty, span } => infer_cast(expr, ty, *span, program, context, reporter),
        Expr::Index { base, index, span } => {
            infer_index(expr, base, index, "Index", *span, false, program, context, reporter)
        }
        Expr::Closure { is_move, params, body, .. } => {
            infer_closure(expr, *is_move, params, body, program, context, reporter)
        }
        Expr::Spawn { expr, .. } => infer_spawn(expr, program, context, reporter),
        Expr::Select { arms, default, span } => infer_select(arms, default.as_ref(), *span, program, context, reporter),
        Expr::Comptime { expr: block, .. } => {
            named::forward_hint(expr, block, context);
            let was_comptime = context.in_comptime;
            context.in_comptime = true;
            let loops = std::mem::take(&mut context.loops);
            let ty = infer_expr(block, program, context, reporter);
            context.in_comptime = was_comptime;
            context.loops = loops;
            ty
        }
        Expr::Splice(expr, _) => infer_expr(expr, program, context, reporter),
        Expr::Quote(body, span) => {
            require_comptime(reporter, *span, context.in_comptime, "`quote`");
            infer_quote_splices(body, program, context, reporter);
            Type::Code
        }
        Expr::Yield(expr, span) => infer_yield(expr, *span, program, context, reporter),
        Expr::Borrow { mutable, expr: operand, span } => {
            infer_borrow(expr, *mutable, operand, *span, program, context, reporter)
        }
    }
}

fn infer_ident(
    expr: &Expr,
    name: &str,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    lookup(program, &context.scopes, expr)
        .map(|binding| binding.ty)
        .or_else(|| program.consts.get(name).map(|info| info.ty.clone()))
        .or_else(|| context.const_values.get(name).cloned())
        .or_else(|| {
            let variant = find_zero_field_variant_enum(name, program)?;
            Some(expected_variant(expr, variant, context))
        })
        .or_else(|| c_function_pointer_value(name, program))
        .or_else(|| fn_item_value(name, span, program, reporter))
        .unwrap_or_else(|| {
            reporter.push(Diagnostic::error("PACO-E0319", span, format!("unresolved identifier `{name}`")));
            Type::Error
        })
}

fn infer_unsafe(
    expr: &Expr,
    block: &Block,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if let Some(tail) = &block.tail {
        named::forward_hint(expr, tail, context);
    }
    let was_unsafe = context.in_unsafe;
    context.in_unsafe = true;
    let ty = infer_block(block, program, context, reporter);
    context.in_unsafe = was_unsafe;
    ty
}

/// The type of an expression that has to be a `bool`.
fn infer_condition(
    condition: &Expr,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    match infer_expr(condition, program, context, reporter) {
        Type::Never => coerce(condition, &Type::Bool, Type::Never, program, context, reporter),
        ty => ty,
    }
}

fn infer_while(
    condition: &Expr,
    body: &Block,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let condition_ty = infer_condition(condition, program, context, reporter);
    if !compatible(&condition_ty, &Type::Bool) {
        reporter.push(Diagnostic::error(
            "PACO-E0303",
            span,
            format!("while condition must be bool, found {}", condition_ty.name()),
        ));
    }
    context.loops.push(LoopFrame::default());
    infer_block(body, program, context, reporter);
    context.loops.pop();
    Type::Unit
}

fn infer_return(
    value: Option<&Expr>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let actual = value.map_or(Type::Unit, |value| {
        let expected_return = context.expected_return.clone();
        seed_closure_params(value, Some(&expected_return), context);
        named::set_hint(value, expected_return, context);
        infer_expr(value, program, context, reporter)
    });
    // `closure_return` checks it, once the closure's body has a type.
    if *context.expected_return == Type::Unknown {
        return Type::Never;
    }
    let mut actual = resolve_against_expected(context.expected_return, actual, context);
    if let Some(value) = value {
        recache(program, value, &actual);
        actual = coerce(value, context.expected_return, actual, program, context, reporter);
    }
    named::check_return(span, value, context.expected_return, &actual, program, context, reporter);
    Type::Never
}

fn infer_break(
    value: Option<&Expr>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let expected = context.loops.last().and_then(|frame| frame.expected.clone());
    let given = value.map_or(Type::Unit, |value| {
        if let Some(expected) = expected {
            named::set_hint(value, expected, context);
        }
        infer_expr(value, program, context, reporter)
    });
    let Some(frame) = context.loops.last_mut() else {
        reporter.push(Diagnostic::error("PACO-E0308", span, "break cannot be used outside of a loop"));
        return Type::Never;
    };
    if !frame.takes_value && value.is_some() {
        let message = "break with a value cannot be used outside of a `loop`";
        reporter.push(
            Diagnostic::error("PACO-E0308", span, message)
                .with_note("a `while` or a `for` can end without a `break`, so it has no value to give"),
        );
        return Type::Never;
    }
    let joined = match frame.value.take() {
        None => given,
        Some(first) => join_branch_types(&first, &given, &context.generics).unwrap_or_else(|| {
            let message = format!("`break` values have incompatible types: {} and {}", first.name(), given.name());
            reporter.push(Diagnostic::error("PACO-E0304", span, message));
            Type::Error
        }),
    };
    frame.value = Some(joined);
    Type::Never
}

fn infer_cast(
    expr: &Expr,
    ty: &Ty,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let source_ty = infer_expr(expr, program, context, reporter);
    let target_ty = program.ty_from_ast(ty, &context.generics, reporter);

    // A borrow converts to a raw pointer of the same pointee type,
    // safely (spec: "converting a borrow to a raw pointer is
    // safe") -- except a shared borrow can't become a mutable
    // pointer, since it never had exclusive access to promise.
    if let (
        Type::Borrow { mutable: source_mutable, ty: source_pointee },
        Type::RawPointer { mutable: target_mutable, ty: target_pointee },
    ) = (&source_ty, &target_ty)
    {
        if *target_mutable && !source_mutable {
            reporter.push(Diagnostic::error(
                "PACO-E0330",
                span,
                format!(
                    "cannot cast {} to {}: a shared borrow has no exclusive access to promise",
                    source_ty.name(),
                    target_ty.name()
                ),
            ));
            return Type::Error;
        }
        if !compatible(source_pointee, target_pointee) {
            reporter.push(Diagnostic::error(
                "PACO-E0330",
                span,
                format!("cannot cast {} to {}: pointee types differ", source_ty.name(), target_ty.name()),
            ));
            return Type::Error;
        }
        return target_ty;
    }

    // A pointer casts to a pointer of any other pointee and either
    // mutability -- narrowing to the wrong pointee is a misuse of
    // the resulting pointer's `unsafe` dereference, not of the
    // cast itself.
    if matches!(&source_ty, Type::RawPointer { .. }) && matches!(&target_ty, Type::RawPointer { .. }) {
        return target_ty;
    }
    // A pointer's address is representable as `u64` and back.
    if (matches!(&source_ty, Type::RawPointer { .. }) && matches!(&target_ty, Type::Int(IntWidth::U64)))
        || (matches!(&source_ty, Type::Int(IntWidth::U64)) && matches!(&target_ty, Type::RawPointer { .. }))
    {
        return target_ty;
    }

    if source_ty == Type::Bool && matches!(&target_ty, Type::Int(_)) {
        return target_ty;
    }
    // Any other number may not be a Unicode scalar value.
    if target_ty == Type::Char
        && matches!(&source_ty, Type::Int(_) | Type::Float(_) | Type::Generic(_))
        && source_ty != Type::Int(IntWidth::U8)
    {
        reporter.push(
            Diagnostic::error(
                "PACO-E0330",
                span,
                format!("cannot cast {} to char: only a `u8` converts to `char`", source_ty.name()),
            )
            .with_note("`char::from_u32(x as u32)` gives an `Option<char>`; what fits in a `u8` is `x as u8 as char`"),
        );
        return Type::Error;
    }
    // The reverse is a `match`: an integer need not name a variant.
    if let (Some(width), Type::Int(target)) = (program.reprs.enum_width(&source_ty), &target_ty)
        && width == *target
    {
        return target_ty;
    }

    let castable = |ty: &Type| {
        is_numeric_primitive(ty) || (matches!(ty, Type::Generic(_)) && satisfies(ty, "Numeric", program, Some(context)))
    };
    if !castable(&source_ty) || !castable(&target_ty) {
        reporter.push(Diagnostic::error(
            "PACO-E0330",
            span,
            format!(
                "cannot cast {} to {}: `as` only converts between numeric primitive types, a borrow to a raw pointer of the same type, between raw pointer types, between a raw pointer and `u64`, or an enum with a `#[repr]` to its integer type",
                source_ty.name(),
                target_ty.name()
            ),
        ));
        return Type::Error;
    }
    target_ty
}

fn infer_yield(
    expr: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if !context.in_iter {
        reporter.push(Diagnostic::error("PACO-E0326", span, "`yield` is only allowed inside an `iter fn` body"));
        return Type::Error;
    }
    named::set_hint(expr, context.expected_return.clone(), context);
    let yielded_ty = infer_expr(expr, program, context, reporter);
    if !compatible(&yielded_ty, context.expected_return) {
        reporter.push(mismatch_diagnostic(span, "", context.expected_return, &yielded_ty));
    }
    Type::Unit
}

fn infer_borrow(
    borrow: &Expr,
    mutable: bool,
    expr: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    // `&value` where a `&dyn Trait` is expected says nothing about the value.
    if let Some(Type::Borrow { ty, .. }) = named::peek_hint(borrow, context)
        && !matches!(*ty, Type::Dyn(_))
    {
        named::set_hint(expr, *ty, context);
    }
    // First the type: it says whether the place is inside an `Rc` or `Arc`.
    let ty = match expr {
        Expr::Index { base, index, span } => {
            let trait_id = if mutable { "IndexMut" } else { "Index" };
            let ty = infer_index(expr, base, index, trait_id, *span, true, program, context, reporter);
            program.types.borrow_mut().insert(expr, ty.clone());
            ty
        }
        _ => infer_expr(expr, program, context, reporter),
    };
    if mutable && !is_mutable_place(expr, program, context) && !is_new_value(expr) {
        let message = match place_name(expr) {
            Some(name) => format!("cannot take a mutable borrow of immutable `{name}`"),
            None => "cannot take a mutable borrow of a value that is not in a `mut` variable".to_string(),
        };
        let diagnostic = Diagnostic::error("PACO-E0307", span, message);
        reporter.push(immutable_place(diagnostic, expr, program, context));
    }
    Type::Borrow { mutable, ty: Box::new(ty) }
}

fn is_slice_or_view(ty: &Type) -> bool {
    match ty {
        Type::Borrow { ty, .. } => is_slice_or_view(ty),
        ty => matches!(ty, Type::Slice(_) | Type::Array(_)),
    }
}

/// `PACO-E0307` for a write that would replace a whole `[]T` through a borrow.
fn replaces_view(span: Span, instead: &str) -> Diagnostic {
    Diagnostic::error(
        "PACO-E0307",
        span,
        format!("cannot replace a `[]T` through a `&mut` borrow: a `&mut []T` only changes elements; {instead}"),
    )
}

/// A `string`, or a borrow of one: what `+` joins and the comparisons read.
fn is_text(ty: &Type) -> bool {
    match ty {
        Type::Borrow { ty, .. } => is_text(ty),
        ty => *ty == Type::String,
    }
}

/// The type of the bounds of a prelude `Range`, what `a..b` makes.
pub fn range_bound(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Struct(name, args) if name == "Range" => args.first(),
        _ => None,
    }
}

fn infer_try(
    expr: &Expr,
    inner: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let operand_ty = infer_expr(inner, program, context, reporter);
    if operand_ty == Type::Error {
        return Type::Error;
    }
    if let Some(payload) = option_type_arg(&operand_ty) {
        if *context.expected_return != Type::Unknown && option_type_arg(context.expected_return).is_none() {
            reporter.push(try_return_mismatch(span, "an `Option`", "Option<U>", context.expected_return));
            return Type::Error;
        }
        return payload;
    }
    let Some((ok_ty, src_error)) = result_type_args(&operand_ty) else {
        reporter.push(Diagnostic::error(
            "PACO-E0322",
            span,
            format!("`?` requires a `Result<T, E>` or `Option<T>` operand, found {}", operand_ty.name()),
        ));
        return Type::Error;
    };

    // `closure_return` checks it, once the closure's body has a type.
    if *context.expected_return == Type::Unknown {
        return ok_ty;
    }
    let Some((_, dst_error)) = result_type_args(context.expected_return) else {
        reporter.push(try_return_mismatch(span, "a `Result`", "Result<U, E>", context.expected_return));
        return Type::Error;
    };

    if src_error == dst_error {
        return ok_ty;
    }

    let from = Bound { args: vec![src_error.clone()], ..Bound::plain("From") };
    if let Err(note) = program.unmet(&dst_error, &from, Some(context)) {
        let (dst, src) = (dst_error.name(), src_error.name());
        let diagnostic = Diagnostic::error("PACO-E0324", span, format!("no conversion from {src} to {dst} exists"));
        reporter.push(match note {
            Some(note) => diagnostic.with_note(note),
            None => diagnostic,
        });
        return Type::Error;
    }
    let target = program.impl_method(&dst_error, &from, "from");
    record_method_call(expr, &dst_error, "from", span, program, context);
    program.record_trait_call(
        expr,
        TraitCall {
            trait_id: from.id,
            args: from.args,
            method: "from".to_string(),
            target,
            receiver_is_argument: false,
            inherits: None,
        },
    );

    ok_ty
}

/// `PACO-E0323`. The note says how to turn one of `Option` and `Result` into
/// the other, which `?` never does.
fn try_return_mismatch(span: Span, operand: &str, required: &str, expected_return: &Type) -> Diagnostic {
    let message = format!("`?` on {operand} can only be used in a function returning `{required}`");
    let diagnostic = Diagnostic::error("PACO-E0323", span, message);
    if result_type_args(expected_return).is_some() {
        diagnostic.with_note("`ok_or(err)` turns an `Option` into a `Result`")
    } else if option_type_arg(expected_return).is_some() {
        diagnostic.with_note("`ok()` turns a `Result` into an `Option` and discards the error")
    } else {
        diagnostic
    }
}

fn option_type_arg(ty: &Type) -> Option<Type> {
    match ty {
        Type::Enum(name, args) if name == "Option" => args.first().cloned(),
        _ => None,
    }
}

fn result_type_args(ty: &Type) -> Option<(Type, Type)> {
    let Type::Enum(name, args) = ty else {
        return None;
    };
    if name == "Result" && args.len() == 2 { Some((args[0].clone(), args[1].clone())) } else { None }
}

/// An `if` or a `match`. What is expected of the whole is expected of each
/// branch, and one that leaves its type open takes it from the others.
fn infer_branches(expr: &Expr, program: &Program, context: &mut FunctionContext<'_>, reporter: &mut Reporter) -> Type {
    if named::peek_hint(expr, context).is_none()
        && let Some(ty) = context.open_lets.solved.get(expr).cloned()
    {
        named::set_hint(expr, ty, context);
    }
    let (ty, open) = match expr {
        Expr::If { condition, then_branch, else_branch, span } => {
            let else_branch = else_branch.as_deref();
            forward_if_hints(expr, then_branch, else_branch, context);
            let ty = infer_if(condition, then_branch, else_branch, *span, program, context, reporter);
            let mut branches = then_branch.tail.as_deref().into_iter().chain(else_branch);
            (ty, branches.any(|branch| leaves_open(branch, program, context)))
        }
        Expr::Match { scrutinee, arms, span } => {
            if let Some(hint) = named::take_hint(expr, context) {
                for arm in arms {
                    named::set_hint(&arm.body, hint.clone(), context);
                }
            }
            let ty = infer_match(scrutinee, arms, *span, program, context, reporter);
            (ty, arms.iter().any(|arm| leaves_open(&arm.body, program, context)))
        }
        _ => unreachable!("only an `if` and a `match` have branches"),
    };
    if open && ty != Type::Error {
        context.open_lets.branches.push((expr.node(), ty.clone()));
    }
    ty
}

fn infer_if(
    condition: &Expr,
    then_branch: &Block,
    else_branch: Option<&Expr>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let condition_ty = infer_condition(condition, program, context, reporter);
    if !compatible(&condition_ty, &Type::Bool) {
        reporter.push(Diagnostic::error(
            "PACO-E0303",
            span,
            format!("if condition must be bool, found {}", condition_ty.name()),
        ));
    }
    let then_ty = infer_block(then_branch, program, context, reporter);
    let else_ty = else_branch.map_or(Type::Unit, |else_branch| infer_expr(else_branch, program, context, reporter));
    if let Some(joined) = join_branch_types(&then_ty, &else_ty, &context.generics) {
        if let Some(tail) = &then_branch.tail {
            refine_branch(program, tail, &joined);
        }
        if let Some(else_branch) = else_branch {
            refine_branch(program, else_branch, &joined);
        }
    }
    join_branch_types(&then_ty, &else_ty, &context.generics).unwrap_or_else(|| {
        reporter.push(Diagnostic::error(
            "PACO-E0304",
            span,
            format!("if branches have incompatible types: {} and {}", then_ty.name(), else_ty.name()),
        ));
        Type::Error
    })
}

fn infer_match(
    scrutinee: &Expr,
    arms: &[MatchArm],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let mut scrutinee_ty = infer_expr(scrutinee, program, context, reporter);
    if program.rejects_union(&scrutinee_ty, span, reporter) {
        scrutinee_ty = Type::Error;
    }
    let scrutinee_ty = match_subject(scrutinee, scrutinee_ty, arms, program, context);

    let mut result_ty = None;
    for arm in arms {
        context.scopes.push(HashMap::new());
        bind_pattern_types(&arm.pattern, &scrutinee_ty, program, context, reporter);
        if let Some(guard) = &arm.guard {
            let guard_ty = infer_condition(guard, program, context, reporter);
            if !compatible(&guard_ty, &Type::Bool) {
                reporter.push(Diagnostic::error(
                    "PACO-E0303",
                    arm.span,
                    format!("match guard must be bool, found {}", guard_ty.name()),
                ));
            }
        }
        let arm_ty = infer_expr(&arm.body, program, context, reporter);
        context.scopes.pop();
        result_ty = Some(match result_ty {
            None => arm_ty,
            Some(previous) => join_branch_types(&previous, &arm_ty, &context.generics).unwrap_or_else(|| {
                reporter.push(Diagnostic::error(
                    "PACO-E0304",
                    arm.span,
                    format!("match arms have incompatible types: {} and {}", previous.name(), arm_ty.name()),
                ));
                Type::Error
            }),
        });
    }

    if !reporter.has_errors() {
        // A pattern that failed to type-check is covered by its own error; a
        // second "missing arm" diagnostic would point at a case the source
        // already wrote.
        check_match_coverage(&scrutinee_ty, arms, span, program, reporter);
    }
    if let Some(joined) = &result_ty {
        for arm in arms {
            refine_branch(program, &arm.body, joined);
        }
    }
    result_ty.unwrap_or_else(|| {
        reporter.push(Diagnostic::error("PACO-E0401", span, "non-exhaustive match: no arms were provided"));
        Type::Error
    })
}

/// The type a `match`'s arms see: the scrutinee's own, or a borrow of it when
/// it is a place that holds a value which neither copies nor can be moved out
/// (`self.state` with `&self`, `v[i]`, `*r`). Records both kinds of match on
/// a borrow for the later passes.
fn match_subject(
    scrutinee: &Expr,
    scrutinee_ty: Type,
    arms: &[MatchArm],
    program: &Program,
    context: &FunctionContext<'_>,
) -> Type {
    if matches!(scrutinee_ty, Type::Borrow { .. }) {
        let referent = strip_borrows(&scrutinee_ty);
        if arms.iter().any(|arm| inspects(&arm.pattern, referent, program)) {
            program.referent_matches.borrow_mut().insert(scrutinee);
        }
        return scrutinee_ty;
    }
    // `self` in a `&self` method has its referent's type here, but is a borrow.
    let borrowed_self = context.borrows_self && matches!(scrutinee, Expr::Ident(name, _) if name == "self");
    if scrutinee_ty == Type::Error
        || is_movable_place(scrutinee, program, context)
        || !borrowed_self && satisfies(&scrutinee_ty, "Copy", program, Some(context))
    {
        return scrutinee_ty;
    }
    // What a closure captures it only reads here, unless a `&mut` leads to the place.
    let mutable = is_mutable_place(scrutinee, program, context)
        && (!starts_from_capture(scrutinee, program, context) || behind_mutable_borrow(scrutinee, program, context));
    program.borrowed_matches.borrow_mut().insert(scrutinee, mutable);
    Type::Borrow { mutable, ty: Box::new(scrutinee_ty) }
}

/// Whether a value that does not copy can be moved out of `expr`: a local, a
/// field path of an owned local with no `drop` on the way, or anything that is
/// not a place at all.
fn is_movable_place(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    match expr {
        Expr::Field { base, .. } => {
            let base_ty = program.types.borrow().get(base.as_ref()).cloned();
            let owned = base_ty.is_none_or(|ty| {
                !matches!(ty, Type::Borrow { .. } | Type::RawPointer { .. })
                    && target_type_name(&ty).is_none_or(|name| !program.has_drop(&name))
            });
            // The recorded type of a borrowed `self` may already be its referent's.
            let through_borrow = matches!(base.as_ref(), Expr::Ident(..))
                && lookup(program, &context.scopes, base)
                    .is_some_and(|binding| matches!(binding.ty, Type::Borrow { .. } | Type::RawPointer { .. }));
            let through_box = program.see_through.borrow().contains_key(base.as_ref());
            owned && !through_borrow && !through_box && is_movable_place(base, program, context)
        }
        Expr::Unary { op: UnaryOp::Deref, expr: pointer, .. } => {
            boxed_place(pointer, program, context) && is_movable_place(pointer, program, context)
        }
        Expr::Index { .. } => false,
        Expr::Ident(name, _) => {
            !starts_from_capture(expr, program, context) && (name != "self" || !context.borrows_self)
        }
        _ => true,
    }
}

/// Whether `expr`, already checked, is a `Box` itself and not a borrow of one.
fn boxed_place(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    let borrowed = lookup(program, &context.scopes, expr).map(|binding| binding.ty);
    let ty = borrowed.or_else(|| program.types.borrow().get(expr).cloned());
    ty.is_some_and(|ty| program.boxed(&ty).is_some())
}

/// Whether the place `expr` is behind a `&mut` borrow or a `*mut` pointer, so
/// that a closure that captures it binds its parts as code outside one does.
fn behind_mutable_borrow(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    let is_mutable =
        |ty: &Type| matches!(ty, Type::Borrow { mutable: true, .. } | Type::RawPointer { mutable: true, .. });
    let leads = |base: &Expr| {
        program.types.borrow().get(base).is_some_and(is_mutable) || behind_mutable_borrow(base, program, context)
    };
    match expr {
        Expr::Ident(name, _) => lookup(program, &context.scopes, expr).is_some_and(|binding| {
            // The `self` of a `&mut self` method has its referent's type.
            is_mutable(&binding.ty) || name == "self" && context.borrows_self && binding.mutable
        }),
        Expr::Field { base, .. } | Expr::Index { base, .. } => leads(base),
        Expr::Unary { op: UnaryOp::Deref, expr: pointer, .. } => leads(pointer),
        _ => false,
    }
}

/// Whether the place `expr` belongs to a local the closure being checked
/// captures.
fn starts_from_capture(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    match expr {
        Expr::Ident(..) => program
            .locals
            .expr(expr)
            .is_some_and(|id| context.scopes[..context.captured_scopes].iter().any(|scope| scope.contains_key(&id))),
        Expr::Field { base, .. } | Expr::Index { base, .. } => starts_from_capture(base, program, context),
        Expr::Unary { expr, .. } => starts_from_capture(expr, program, context),
        _ => false,
    }
}

fn strip_borrows(ty: &Type) -> &Type {
    match ty {
        Type::Borrow { ty, .. } => strip_borrows(ty),
        _ => ty,
    }
}

/// Whether what `ty` borrows, through every layer, can be changed through it.
fn borrows_mutably(ty: &Type) -> bool {
    match ty {
        Type::Borrow { mutable, ty } => *mutable && borrows_mutably(ty),
        _ => true,
    }
}

/// What `pattern` matches a value of type `ty` as. A pattern that looks inside
/// a borrow matches the referent, and what it binds there is borrowed in turn:
/// the second value is that borrow's mutability.
fn pattern_subject<'t>(pattern: &Pat, ty: &'t Type, program: &Program) -> (&'t Type, Option<bool>) {
    let referent = strip_borrows(ty);
    if !matches!(ty, Type::Borrow { .. }) || !inspects(pattern, referent, program) {
        return (ty, None);
    }
    (referent, Some(borrows_mutably(ty)))
}

/// The type a part of a matched value is bound as (see `pattern_subject`).
fn bound_part(ty: Type, borrowed: Option<bool>) -> Type {
    match borrowed {
        Some(mutable) if ty != Type::Error => Type::Borrow { mutable, ty: Box::new(ty) },
        _ => ty,
    }
}

/// Whether `pattern` looks inside a `referent` value rather than naming it.
/// A reference pattern (`&pat`) names the borrow itself; a splice outside a
/// quote matches nothing and is already PACO-E0365.
fn inspects(pattern: &Pat, referent: &Type, program: &Program) -> bool {
    match pattern {
        Pat::Ident(name, _) => is_zero_field_variant(referent, name, program),
        Pat::Wildcard(_) | Pat::Reference { .. } | Pat::Splice(..) => false,
        Pat::Binding { pattern, .. } => inspects(pattern, referent, program),
        Pat::Or(alternatives, _) => alternatives.iter().any(|alternative| inspects(alternative, referent, program)),
        Pat::Literal(..) | Pat::Range { .. } | Pat::Enum { .. } | Pat::Struct { .. } | Pat::Tuple(..) => true,
    }
}

fn find_zero_field_variant_enum(name: &str, program: &Program) -> Option<Type> {
    let candidates = program.enums.iter().filter(|(_, info)| {
        info.variants.iter().any(|variant| {
            variant.name == name
                && (matches!(&variant.fields, VariantFields::Unit)
                    || matches!(&variant.fields, VariantFields::Tuple(tys) if tys.is_empty()))
        })
    });
    let mut candidates: Vec<_> = candidates.collect();
    candidates.sort_by_key(|(enum_name, _)| enum_name.contains("::"));
    candidates.first().map(|(enum_name, info)| {
        let args = info.generics.iter().cloned().map(Type::Generic).collect();
        fresh_params(Type::Enum((*enum_name).clone(), args))
    })
}

/// The type of a bare variant such as `None`: the enum with the type arguments
/// the context expects, when it expects that enum.
fn expected_variant(expr: &Expr, variant: Type, context: &FunctionContext<'_>) -> Type {
    let mut substitutions = HashMap::new();
    match named::peek_hint(expr, context) {
        Some(hint)
            if !type_has_foreign_generic(&hint, &context.generics)
                && unify_type(&variant, &hint, &mut substitutions) =>
        {
            substitute_generics(&variant, &substitutions)
        }
        _ => variant,
    }
}

fn is_zero_field_variant(expected: &Type, name: &str, program: &Program) -> bool {
    let Type::Enum(enum_name, _) = expected else {
        return false;
    };
    program.enums.get(enum_name).is_some_and(|info| {
        info.variants.iter().any(|variant| {
            variant.name == name
                && (matches!(&variant.fields, VariantFields::Unit)
                    || matches!(&variant.fields, VariantFields::Tuple(tys) if tys.is_empty()))
        })
    })
}

fn bind_pattern_types(
    pattern: &Pat,
    expected: &Type,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let (subject, borrowed) = pattern_subject(pattern, expected, program);
    match pattern {
        Pat::Ident(name, _) if is_zero_field_variant(subject, name, program) => {}
        Pat::Ident(..) => {
            bind_local(pattern, expected.clone(), false, program, context);
        }
        Pat::Binding { name, pattern: inner, .. } => {
            bind_local(pattern, expected.clone(), false, program, context);
            bind_pattern_types(inner, expected, program, context, reporter);
            if !satisfies(expected, "Copy", program, Some(context)) {
                let holder = format!("`{name}` already holds the whole value");
                report_moves_in_pattern(inner, &holder, program, context, reporter);
            }
        }
        Pat::Reference { mutable, pattern: inner, span } => {
            let referent = reference_pattern_referent(*mutable, *span, expected, reporter);
            bind_pattern_types(inner, &referent, program, context, reporter);
            report_moves_in_pattern(inner, "it is behind a borrow", program, context, reporter);
        }
        // The parser rejects a splice outside a `quote`.
        Pat::Wildcard(_) | Pat::Splice(..) => {}
        Pat::Literal(literal, span) => {
            let actual = match (literal, subject) {
                (Literal::Int(_), Type::Int(width)) => Type::Int(*width),
                _ => literal_type(literal),
            };
            if !compatible(&actual, subject) {
                reporter.push(mismatch_diagnostic(*span, "pattern ", subject, &actual));
            } else if let (Literal::Int(value), Type::Int(width)) = (literal, subject) {
                check_int_literal_range(*value, *width, *span, reporter);
            }
        }
        Pat::Range { start, end, span, .. } => {
            if !matches!(subject, Type::Int(_) | Type::Char | Type::Error) {
                reporter.push(Diagnostic::error(
                    "PACO-E0302",
                    *span,
                    format!("range pattern requires an integer type or `char`, found {}", subject.name()),
                ));
            }
            if !is_scalar_literal_pattern(start) || !is_scalar_literal_pattern(end) {
                reporter.push(Diagnostic::error(
                    "PACO-E0306",
                    *span,
                    "range pattern bounds must be integer or character literals",
                ));
                return;
            }
            bind_pattern_types(start, subject, program, context, reporter);
            bind_pattern_types(end, subject, program, context, reporter);
            if let Some(range) = empty_range(pattern) {
                reporter.push(Diagnostic::error(
                    "PACO-E0402",
                    *span,
                    format!("range pattern `{range}` matches no value"),
                ));
            }
        }
        Pat::Enum { path, fields, span } => {
            bind_enum_pattern_types(path, fields, *span, subject, borrowed, program, context, reporter);
        }
        Pat::Or(patterns, span) => {
            bind_or_pattern_types(patterns, *span, expected, program, context, reporter);
        }
        Pat::Tuple(elements, span) => {
            bind_tuple_pattern(elements, *span, expected, false, program, context, reporter);
        }
        Pat::Struct { .. } => {
            bind_struct_pattern_types(pattern, subject, borrowed, program, context, reporter);
        }
    }
}

fn bind_struct_pattern_types(
    pattern: &Pat,
    expected: &Type,
    borrowed: Option<bool>,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let Pat::Struct { path, fields, rest, span } = pattern else {
        return;
    };
    let (rest, span) = (*rest, *span);
    let expected = if program.rejects_union(expected, span, reporter) { &Type::Error } else { expected };
    let struct_name = path.join("::");
    let expected_fields = match expected {
        Type::Enum(..) => {
            let Some(variant) = pattern_variant(path, span, expected, program, reporter) else { return };
            if !matches!(variant.fields, VariantFields::Struct(_)) {
                report_wrong_variant_form(variant, span, reporter);
                for (_, pattern) in fields {
                    bind_pattern_types(pattern, &Type::Error, program, context, reporter);
                }
                return;
            }
            let types = variant_field_types(variant, expected, program, reporter);
            Some(variant.fields.names().into_iter().map(str::to_string).zip(types).collect())
        }
        Type::Struct(name, _) if name.rsplit("::").next() == path.last().map(String::as_str) => {
            instantiated_struct_fields(expected, program, reporter)
        }
        _ => None,
    };
    let Some(expected_fields) = expected_fields else {
        if *expected == Type::Error {
            // The scrutinee's own error is reported; bind the fields so their uses add none.
            for (_, pattern) in fields {
                bind_pattern_types(pattern, &Type::Error, program, context, reporter);
            }
            return;
        }
        reporter.push(Diagnostic::error(
            "PACO-E0302",
            span,
            format!("struct pattern `{struct_name}` does not match {}", expected.name()),
        ));
        return;
    };
    let expected_fields = named::open_pattern_fields(expected_fields, fields, span, program, context);
    let expected_name = match expected {
        Type::Struct(name, _) => name.as_str(),
        _ => "",
    };
    for (field, pattern) in fields {
        let Some(field_ty) = expected_fields.get(field) else {
            reporter.push(Diagnostic::error("PACO-E0311", pattern_span(pattern), format!("unknown field `{field}`")));
            continue;
        };
        // A variant's fields are as visible as its enum.
        if matches!(expected, Type::Struct(..)) && !field_is_visible(program, expected_name, field) {
            report_private_field(expected_name, field, pattern_span(pattern), reporter);
            bind_pattern_types(pattern, &Type::Error, program, context, reporter);
            continue;
        }
        bind_pattern_types(pattern, &bound_part(field_ty.clone(), borrowed), program, context, reporter);
    }
    if !rest {
        let mut missing: Vec<&String> =
            expected_fields.keys().filter(|name| !fields.iter().any(|(field, _)| field == *name)).collect();
        missing.sort();
        if let Some(first) = missing.first() {
            reporter.push(Diagnostic::error(
                "PACO-E0305",
                span,
                format!(
                    "{} pattern `{struct_name}` does not mention field `{first}`; list it or add `..`",
                    if matches!(expected, Type::Enum(..)) { "variant" } else { "struct" }
                ),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn bind_enum_pattern_types(
    path: &[String],
    fields: &[Pat],
    span: Span,
    expected: &Type,
    borrowed: Option<bool>,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    if *expected == Type::Error {
        // The scrutinee's own error is reported; bind the fields so their uses add none.
        for field in fields {
            bind_pattern_types(field, &Type::Error, program, context, reporter);
        }
        return;
    }
    let Some(variant) = pattern_variant(path, span, expected, program, reporter) else { return };
    if matches!(variant.fields, VariantFields::Struct(_)) {
        report_wrong_variant_form(variant, span, reporter);
        for field in fields {
            bind_pattern_types(field, &Type::Error, program, context, reporter);
        }
        return;
    }
    let expected_fields = variant_field_types(variant, expected, program, reporter);
    if fields.len() != expected_fields.len() {
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("variant `{}` expects {} fields, found {}", variant.name, expected_fields.len(), fields.len()),
        ));
    }
    for (field, field_ty) in fields.iter().zip(expected_fields) {
        bind_pattern_types(field, &bound_part(field_ty, borrowed), program, context, reporter);
    }
}

/// The variant of `expected` that a pattern's `path` names.
fn pattern_variant<'a>(
    path: &[String],
    span: Span,
    expected: &Type,
    program: &'a Program,
    reporter: &mut Reporter,
) -> Option<&'a VariantInfo> {
    let Type::Enum(enum_name, _) = expected else {
        reporter.push(Diagnostic::error(
            "PACO-E0302",
            span,
            format!("enum pattern requires enum value, found {}", expected.name()),
        ));
        return None;
    };
    // The segment before the variant names the enum; any before it name its
    // module, as in `io::ErrorKind::AddrInUse`.
    let short_name = enum_name.rsplit("::").next().unwrap_or(enum_name);
    if path.len() >= 2 && path[path.len() - 2] != short_name {
        reporter.push(Diagnostic::error("PACO-E0302", span, format!("enum pattern does not match `{enum_name}`")));
        return None;
    }
    let variant_name = path.last().expect("the parser never builds an enum pattern with an empty path");
    let variant = program
        .enums
        .get(enum_name)
        .and_then(|info| info.variants.iter().find(|variant| &variant.name == variant_name));
    if variant.is_none() {
        reporter.push(Diagnostic::error(
            "PACO-E0314",
            span,
            format!("variant `{variant_name}` not found for `{enum_name}`"),
        ));
    }
    variant
}

fn bind_tuple_pattern(
    elements: &[Pat],
    span: Span,
    expected: &Type,
    mutable: bool,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let borrowed = match expected {
        Type::Borrow { .. } if matches!(strip_borrows(expected), Type::Tuple(_)) => Some(borrows_mutably(expected)),
        _ => None,
    };
    let expected = if borrowed.is_some() { strip_borrows(expected) } else { expected };
    let Type::Tuple(expected_items) = expected else {
        if elements.is_empty() && *expected == Type::Unit {
            return;
        }
        if *expected == Type::Error {
            // The value's own error is reported; bind the elements so their uses add none.
            for element in elements {
                bind_let_pattern(element, &Type::Error, mutable, program, context, reporter);
            }
            return;
        }
        reporter.push(Diagnostic::error(
            "PACO-E0302",
            span,
            format!("tuple pattern requires a tuple value, found {}", expected.name()),
        ));
        return;
    };
    if elements.len() != expected_items.len() {
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("tuple pattern expects {} elements, found {}", expected_items.len(), elements.len()),
        ));
        return;
    }
    for (element, element_ty) in elements.iter().zip(expected_items) {
        bind_let_pattern(element, &bound_part(element_ty.clone(), borrowed), mutable, program, context, reporter);
    }
}

fn bind_let_pattern(
    pattern: &Pat,
    expected: &Type,
    mutable: bool,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    match pattern {
        Pat::Ident(..) => bind_local(pattern, expected.clone(), mutable, program, context),
        Pat::Tuple(elements, span) => {
            bind_tuple_pattern(elements, *span, expected, mutable, program, context, reporter);
        }
        Pat::Reference { mutable: reference_mutable, pattern: inner, span } => {
            let referent = reference_pattern_referent(*reference_mutable, *span, expected, reporter);
            bind_let_pattern(inner, &referent, mutable, program, context, reporter);
            report_moves_in_pattern(inner, "it is behind a borrow", program, context, reporter);
        }
        _ => bind_pattern_types(pattern, expected, program, context, reporter),
    }
}

/// Reports each name `pattern` has just bound to a value that does not copy,
/// where the matched value can't be moved out of.
fn report_moves_in_pattern(
    pattern: &Pat,
    reason: &str,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    if let Pat::Ident(name, span) | Pat::Binding { name, span, .. } = pattern
        && let Some(id) = program.locals.pat(pattern)
        && let Some(binding) = context.scopes.iter().rev().find_map(|scope| scope.get(&id))
        && !matches!(binding.ty, Type::Error | Type::Unknown)
        && !satisfies(&binding.ty, "Copy", program, Some(context))
    {
        reporter.push(Diagnostic::error(
            "PACO-E0504",
            *span,
            format!("cannot move out of `{name}`: {reason}; borrow it or `clone()` it"),
        ));
        return;
    }
    let inner: Vec<&Pat> = match pattern {
        Pat::Tuple(patterns, _) | Pat::Enum { fields: patterns, .. } => patterns.iter().collect(),
        // The alternatives bind the same names.
        Pat::Or(patterns, _) => patterns.first().into_iter().collect(),
        Pat::Struct { fields, .. } => fields.iter().map(|(_, pattern)| pattern).collect(),
        Pat::Binding { pattern, .. } => vec![pattern],
        // An inner `&pat` has reported its own names.
        Pat::Reference { .. }
        | Pat::Ident(..)
        | Pat::Wildcard(_)
        | Pat::Literal(..)
        | Pat::Range { .. }
        | Pat::Splice(..) => Vec::new(),
    };
    for pattern in inner {
        report_moves_in_pattern(pattern, reason, program, context, reporter);
    }
}

/// The type `&pat` (`&mut pat`) matches its inner pattern against: what a
/// `&T` (`&mut T`) value borrows. Anything else is reported, and the inner
/// pattern is bound to the error type so its names add no errors of their own.
fn reference_pattern_referent(mutable: bool, span: Span, expected: &Type, reporter: &mut Reporter) -> Type {
    match expected {
        Type::Borrow { mutable: borrow_mutable, ty } if *borrow_mutable == mutable => (**ty).clone(),
        // The value's own error is reported, and a closure parameter's type may not be inferred yet.
        Type::Error | Type::Unknown => expected.clone(),
        _ => {
            let (pattern, borrow) =
                if mutable { ("&mut", "a mutable borrow `&mut T`") } else { ("&", "a shared borrow `&T`") };
            reporter.push(Diagnostic::error(
                "PACO-E0302",
                span,
                format!("`{pattern}` pattern requires {borrow}, found {}", expected.name()),
            ));
            Type::Error
        }
    }
}

fn bind_or_pattern_types(
    patterns: &[Pat],
    span: Span,
    expected: &Type,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let mut alternatives = Vec::new();
    for pattern in patterns {
        context.scopes.push(HashMap::new());
        bind_pattern_types(pattern, expected, program, context, reporter);
        alternatives.push(context.scopes.pop().unwrap_or_default());
    }
    let Some(first) = alternatives.first() else {
        return;
    };
    let same_bindings = alternatives.iter().skip(1).all(|alternative| {
        alternative.len() == first.len()
            && first
                .iter()
                .all(|(id, binding)| alternative.get(id).is_some_and(|other| compatible(&binding.ty, &other.ty)))
    });
    if !same_bindings {
        reporter.push(Diagnostic::error(
            "PACO-E0306",
            span,
            "or-pattern alternatives must bind the same names with compatible types",
        ));
        return;
    }
    context
        .scopes
        .last_mut()
        .expect("every construct that binds names pushes a scope first")
        .extend(first.iter().map(|(id, binding)| (*id, binding.clone())));
}

/// Reports a pattern some value of type `ty` doesn't match, in a `place` that
/// has nowhere else to go when that happens.
fn check_irrefutable(pattern: &Pat, ty: &Type, place: &str, program: &Program, reporter: &mut Reporter) {
    if matches!(ty, Type::Unknown | Type::Error) {
        return;
    }
    if let Some(witness) = missed_by(pattern, ty, &TypeShapes { program }) {
        // A value of an open type (a number, a string) has no pattern to show.
        let missed = if witness == "_" { "doesn't".to_string() } else { format!("misses `{witness}`") };
        let message = format!("the pattern of {place} must match every value, and this one {missed}");
        reporter.push(
            Diagnostic::error("PACO-E0403", pattern_span(pattern), message)
                .with_note("use `if let` to run code only when it matches, or `match` to handle the other cases"),
        );
    }
}

fn check_match_coverage(
    scrutinee_ty: &Type,
    arms: &[MatchArm],
    span: Span,
    program: &Program,
    reporter: &mut Reporter,
) {
    let shapes = TypeShapes { program };
    if matches!(shapes.shape(scrutinee_ty), Shape::Unknown) {
        return;
    }
    let report = analyze_match(arms, scrutinee_ty, &shapes);
    for unreachable in report.unreachable_arms {
        let message = unreachable.witness.map_or_else(
            || "unreachable match arm".to_string(),
            |witness| format!("unreachable match arm: `{witness}` is already covered"),
        );
        reporter.push(Diagnostic::error("PACO-E0402", pattern_span(&arms[unreachable.index].pattern), message));
    }
    if let Some(witness) = report.missing_witness {
        let error = Diagnostic::error("PACO-E0401", span, format!("non-exhaustive match: missing `{witness}`"));
        reporter.push(fixes::missing_arms(error, arms, &report.missing));
    }
}

/// The types `paco-match` splits patterns by: what a value of each is built
/// from, so a pattern nested in a variant is checked like the outermost one.
struct TypeShapes<'a> {
    program: &'a Program,
}

impl Signature for TypeShapes<'_> {
    type Ty = Type;

    fn shape(&self, ty: &Type) -> Shape<Type> {
        match ty {
            Type::Bool => Shape::Closed(
                ["true", "false"]
                    .map(|name| Constructor { name: name.to_string(), fields: Vec::new(), names: Vec::new() })
                    .to_vec(),
            ),
            Type::Enum(name, _) => self.program.enums.get(name).map_or(Shape::Unknown, |info| {
                // The enum's own diagnostics come from binding its patterns.
                let mut ignored = Reporter::new();
                Shape::Closed(
                    info.variants
                        .iter()
                        .map(|variant| Constructor {
                            name: format!("{name}::{}", variant.name),
                            fields: variant_field_types(variant, ty, self.program, &mut ignored),
                            names: variant.fields.names().into_iter().map(str::to_string).collect(),
                        })
                        .collect(),
                )
            }),
            Type::Struct(name, _) => {
                let mut ignored = Reporter::new();
                let Some((info, types)) =
                    self.program.structs.get(name).zip(instantiated_struct_fields(ty, self.program, &mut ignored))
                else {
                    return Shape::Unknown;
                };
                let names: Vec<String> = info.fields.iter().map(|(field, ..)| field.clone()).collect();
                let fields = names.iter().map(|field| types.get(field).cloned().unwrap_or(Type::Unknown)).collect();
                Shape::Closed(vec![Constructor { name: name.clone(), fields, names }])
            }
            Type::Tuple(items) => {
                Shape::Closed(vec![Constructor { name: String::new(), fields: items.clone(), names: Vec::new() }])
            }
            Type::Unit => {
                Shape::Closed(vec![Constructor { name: String::new(), fields: Vec::new(), names: Vec::new() }])
            }
            // `&pat` matches what the borrow points to, so a borrow has its referent's constructors.
            Type::Borrow { ty, .. } => self.shape(ty),
            Type::Int(width) => {
                let (min, max) = width.range();
                Shape::Ints { min, max }
            }
            Type::Char => Shape::Chars,
            Type::Float(_) | Type::String => Shape::Open,
            _ => Shape::Unknown,
        }
    }
}

fn is_scalar_literal_pattern(pattern: &Pat) -> bool {
    matches!(pattern, Pat::Literal(Literal::Int(_) | Literal::Char(_), _))
}

fn variant_field_types(variant: &VariantInfo, enum_ty: &Type, program: &Program, reporter: &mut Reporter) -> Vec<Type> {
    variant.fields.types().into_iter().map(|ty| instantiate_ty(ty, enum_ty, program, reporter)).collect()
}

/// Reports a variant written with the fields of the other kind: `V(..)` for one
/// that names its fields, `V { .. }` for one that doesn't.
fn report_wrong_variant_form(variant: &VariantInfo, span: Span, reporter: &mut Reporter) {
    let name = &variant.name;
    let message = match &variant.fields {
        VariantFields::Struct(fields) => {
            let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
            format!("variant `{name}` names its fields: write `{name} {{ {} }}`", names.join(", "))
        }
        VariantFields::Tuple(_) => format!("variant `{name}` has no field names: write `{name}(..)`"),
        VariantFields::Unit => format!("variant `{name}` has no fields: write `{name}`"),
    };
    reporter.push(Diagnostic::error("PACO-E0311", span, message));
}

fn require_unsafe(program: &Program, reporter: &mut Reporter, span: Span, in_unsafe: bool, what: &str) {
    program.unsafe_operations.borrow_mut().push(span);
    if !in_unsafe {
        reporter.push(Diagnostic::error("PACO-E0325", span, format!("{what} requires an `unsafe` block")));
    }
}

/// `#[link(name = "...", kind = "static" | "dylib")]` on an extern block:
/// every argument must be `key = "string"`, `key` must be `name` or
/// `kind`, and `kind`'s value, when given, must be `"static"` or
/// `"dylib"`. Collecting the requests this describes for the linker is a
/// separate, later concern -- this only validates the attribute's own
/// shape, the same way `check_derived_copy` validates `#[derive(Copy)]`
/// without itself doing anything with a `Copy` type.
fn check_link_attributes(attrs: &[ast::Attribute], reporter: &mut Reporter) {
    for attr in attrs.iter().filter(|attr| attr.name == "link") {
        for arg in &attr.args {
            let ast::AttributeArg::AssignLiteral(key, literal, span) = arg else {
                reporter.push(Diagnostic::error(
                    "PACO-E0356",
                    attr.span,
                    "`#[link]` arguments must be `key = \"value\"`",
                ));
                continue;
            };
            match key.as_str() {
                "name" => {
                    if !matches!(literal, Literal::String(_)) {
                        reporter.push(Diagnostic::error("PACO-E0356", *span, "`#[link]`'s `name` must be a string"));
                    }
                }
                "kind" => {
                    if !matches!(literal, Literal::String(value) if value == "static" || value == "dylib") {
                        reporter.push(Diagnostic::error(
                            "PACO-E0357",
                            *span,
                            "`#[link]`'s `kind` must be `\"static\"` or `\"dylib\"`",
                        ));
                    }
                }
                other => {
                    reporter.push(Diagnostic::error(
                        "PACO-E0356",
                        *span,
                        format!("`#[link]` has no `{other}` argument; expected `name` or `kind`"),
                    ));
                }
            }
        }
    }
}

/// `phase-9-comptime` Decision 5: a `comptime fn` has no runtime
/// representation once compilation finishes (it may use `Value::Type`/
/// `Code`, neither of which exist outside comptime evaluation), so
/// calling one is only valid while already inside a comptime context —
/// mirrors `require_unsafe`.
fn require_comptime(reporter: &mut Reporter, span: Span, in_comptime: bool, what: &str) {
    if !in_comptime {
        reporter.push(Diagnostic::error(
            "PACO-E0352",
            span,
            format!("{what} is a `comptime fn` and can only be called from inside a comptime context"),
        ));
    }
}

/// The type of a `select`: what its arms' bodies have in common (spec §8). An
/// arm binds the `Result` its operation gives, since a closed channel makes
/// it ready too.
fn infer_select(
    arms: &[ast::SelectArm],
    default: Option<&Block>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if arms.is_empty() && default.is_none() {
        reporter.push(Diagnostic::error("PACO-E0327", span, "select must have at least one arm"));
        return Type::Error;
    }
    let mut result_ty = None;
    let mut join = |ty: Type, span: Span, context: &FunctionContext<'_>, reporter: &mut Reporter| {
        result_ty = Some(match result_ty.take() {
            None => ty,
            Some(previous) => join_branch_types(&previous, &ty, &context.generics).unwrap_or_else(|| {
                if previous != Type::Error && ty != Type::Error {
                    reporter.push(Diagnostic::error(
                        "PACO-E0304",
                        span,
                        format!("select arms have incompatible types: {} and {}", previous.name(), ty.name()),
                    ));
                }
                Type::Error
            }),
        });
    };
    let mut timeout: Option<Span> = None;
    for arm in arms {
        context.scopes.push(HashMap::new());
        let operation_ty = infer_select_operation(arm, program, context, reporter);
        if let Some(binding) = &arm.binding {
            bind_pattern_types(binding, &operation_ty, program, context, reporter);
        }
        if matches!(arm.waits_for(), Some(ast::SelectOperation::Timeout { .. })) {
            let span = expr_span(&arm.operation);
            if let Some(first) = timeout {
                reporter.push(
                    Diagnostic::error("PACO-E0327", span, "a select has at most one `timeout` arm")
                        .with_secondary(first, "the first one is here"),
                );
            } else if default.is_some() {
                reporter.push(Diagnostic::error(
                    "PACO-E0327",
                    span,
                    "a select with a `default` arm never waits, so it can't have a `timeout` arm",
                ));
            }
            timeout.get_or_insert(span);
        }
        let ty = infer_block(&arm.body, program, context, reporter);
        context.scopes.pop();
        join(ty, arm.span, context, reporter);
    }
    if let Some(default) = default {
        let ty = infer_block(default, program, context, reporter);
        join(ty, default.span, context, reporter);
    }
    let result_ty = result_ty.expect("the select has an arm");
    for body in arms.iter().map(|arm| &arm.body).chain(default) {
        if let Some(tail) = &body.tail {
            refine_branch(program, tail, &result_ty);
        }
    }
    result_ty
}

/// The type of what a `select` arm waits for: the operation's own `Result`, or
/// unit for `timeout(limit)`.
fn infer_select_operation(
    arm: &ast::SelectArm,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let span = expr_span(&arm.operation);
    let (channel, wanted) = match arm.waits_for() {
        Some(ast::SelectOperation::Timeout { limit }) => {
            let ty = infer_expr(limit, program, context, reporter);
            if ty != Type::Error && !matches!(&ty, Type::Struct(name, _) if name == "time::Duration") {
                reporter.push(Diagnostic::error(
                    "PACO-E0303",
                    expr_span(limit),
                    format!("`timeout` takes a `time::Duration`, found {}", ty.name()),
                ));
            }
            return Type::Unit;
        }
        Some(ast::SelectOperation::Recv { receiver }) => (receiver, "Receiver"),
        Some(ast::SelectOperation::Send { sender, .. }) => (sender, "Sender"),
        None => {
            reporter.push(Diagnostic::error(
                "PACO-E0327",
                span,
                "a select arm waits for `rx.recv()`, `tx.send(value)` or `timeout(duration)`",
            ));
            return Type::Error;
        }
    };
    let ty = infer_expr(&arm.operation, program, context, reporter);
    let channel_ty = program.types.borrow().get(channel).cloned();
    if ty != Type::Error
        && let Some(channel_ty) = channel_ty
        && !matches!(strip_borrows(&channel_ty), Type::Struct(name, _) if name == wanted)
    {
        reporter.push(Diagnostic::error(
            "PACO-E0327",
            span,
            format!("a select arm waits on a channel's `{wanted}`, found {}", channel_ty.name()),
        ));
        return Type::Error;
    }
    ty
}

/// Type-checks a `quote { .. }` template's splice points only
/// (`phase-9-comptime` Decision 7) — never the template's own literal
/// structure (method/field names, `self`, the struct being derived
/// for's own not-yet-existing fields, ...), which belongs to the
/// *generated* method's own future scope and is checked for real once
/// re-entry (task 5.5) splices it in and it passes through the ordinary
/// pipeline — checking it here, before that, would reject valid
/// templates for referencing things that only exist after splicing.
fn infer_quote_splices(
    body: &QuoteBody,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    struct SpliceChecker<'p, 'c, 'f, 'r> {
        program: &'p Program,
        context: &'c mut FunctionContext<'f>,
        reporter: &'r mut Reporter,
    }
    impl Visit for SpliceChecker<'_, '_, '_, '_> {
        fn visit_expr(&mut self, expr: &Expr) {
            if let Expr::Splice(inner, _) = expr {
                infer_expr(inner, self.program, self.context, self.reporter);
                return;
            }
            if let Expr::Call { callee, args, .. } = expr
                && matches!(callee.as_ref(), Expr::Ident(name, _) if name == "splice_field")
                && let [base, name] = args.as_slice()
            {
                self.visit_expr(base);
                infer_expr(name, self.program, self.context, self.reporter);
                return;
            }
            walk_expr(self, expr);
        }

        fn visit_item(&mut self, item: &Item) {
            if let Item::Methods(block) = item
                && let Ty::Splice(inner, _) = &block.target
            {
                infer_expr(inner, self.program, self.context, self.reporter);
            }
            ast::walk_item(self, item);
        }
    }
    let mut checker = SpliceChecker { program, context, reporter };
    paco_syntax::ast::walk_quote_body(&mut checker, body);
    ast::visit_template_ty_splices(body, &mut |splice| {
        infer_expr(splice, program, context, reporter);
    });
}

fn infer_closure(
    expr: &Expr,
    is_move: bool,
    params: &[ast::ClosureParam],
    body: &Expr,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    // A closure whose expected type returns a function has one as its body.
    let expected_return = match named::take_hint(expr, context) {
        Some(Type::Fn(_, ret, ..)) if !type_has_foreign_generic(&ret, &context.generics) => *ret,
        _ => Type::Unknown,
    };
    let expected_body = matches!(expected_return, Type::Fn(..)).then(|| expected_return.clone());
    let mut inner = FunctionContext {
        captured_scopes: context.scopes.len(),
        frozen_scopes: if is_move { context.scopes.len() } else { context.frozen_scopes },
        borrows_self: context.borrows_self,
        scopes: context.scopes.clone(),
        expected_return: &expected_return,
        loops: Vec::new(),
        in_unsafe: context.in_unsafe,
        in_iter: false,
        in_comptime: context.in_comptime,
        generics: context.generics.clone(),
        const_values: context.const_values.clone(),
        item: context.item.clone(),
        bounds: context.bounds.clone(),
        closure_params: std::mem::take(&mut context.closure_params),
        unresolved_closure_params: std::mem::take(&mut context.unresolved_closure_params),
        open_lets: std::mem::take(&mut context.open_lets),
        dims: Default::default(),
    };
    if is_move {
        inner.scopes.iter_mut().flat_map(|scope| scope.values_mut()).for_each(|binding| binding.mutable = false);
    }
    inner.scopes.push(HashMap::new());
    let inferred = inner.closure_params.get(expr).cloned().unwrap_or_default();
    let param_types: Vec<Type> = params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            let ty = match &param.ty {
                Some(ty) => program.ty_from_ast(ty, &inner.generics, reporter),
                None => match inferred.get(index) {
                    Some(ty) if *ty != Type::Unknown => ty.clone(),
                    _ => {
                        inner.unresolved_closure_params.push(param.span);
                        Type::Unknown
                    }
                },
            };
            let reported = reporter.diagnostics().len();
            bind_pattern_types(&param.pattern, &ty, program, &mut inner, reporter);
            if reporter.diagnostics().len() == reported {
                check_irrefutable(&param.pattern, &ty, "a closure's parameter", program, reporter);
            }
            ty
        })
        .collect();
    if let Some(expected) = &expected_body {
        named::set_hint(body, expected.clone(), &mut inner);
    }
    let mut ret = infer_expr(body, program, &mut inner, reporter);
    if let Some(expected) = &expected_body {
        ret = coerce(body, expected, ret, program, &inner, reporter);
    }
    if expected_return == Type::Unknown {
        ret = closure_return(body, ret, program, &inner, reporter);
    } else if ret == Type::Never {
        for_each_exit(body, &mut |_| ret = expected_return.clone());
    } else if has_unbound_variant_param(&ret) || type_has_foreign_generic(&ret, &inner.generics) {
        let open = separate_open_params(ret.clone(), program, &mut inner);
        let settled = resolve_against_expected(&expected_return, open.clone(), &inner);
        if settled != open {
            recache(program, body, &settled);
            ret = settled;
        }
    }
    let captures = captures::of_closure(body, is_move, program, &inner);
    program.captures.borrow_mut().insert(expr, captures);
    context.closure_params = inner.closure_params;
    context.unresolved_closure_params = inner.unresolved_closure_params;
    context.open_lets = inner.open_lets;
    Type::Fn(param_types, Box::new(ret), None, false, is_move || program.is_scoped_task(expr))
}

/// Calls `visit` with each `return` and each `?` that leaves the closure with
/// this body, so not with those of the closures inside it.
fn for_each_exit(body: &Expr, visit: &mut dyn FnMut(&Expr)) {
    struct Exits<'v>(&'v mut dyn FnMut(&Expr));
    impl Visit for Exits<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            match expr {
                Expr::Closure { .. } => return,
                Expr::Return(..) | Expr::Try { .. } => (self.0)(expr),
                _ => {}
            }
            walk_expr(self, expr);
        }
    }
    Exits(visit).visit_expr(body);
}

/// What the closure returns at `exit`, as far as that place alone says.
fn exit_type(exit: &Expr, program: &Program) -> Type {
    let type_of = |expr: &Expr| program.types.borrow().get(expr).cloned().unwrap_or(Type::Error);
    let open = || Type::Generic("T#exit".to_string());
    match exit {
        Expr::Return(value, _) => value.as_deref().map_or(Type::Unit, type_of),
        Expr::Try { expr, .. } => match type_of(expr) {
            Type::Enum(name, args) if name == "Result" && args.len() == 2 => {
                Type::Enum(name, vec![open(), args[1].clone()])
            }
            Type::Enum(name, _) if name == "Option" => Type::Enum(name, vec![open()]),
            _ => Type::Error,
        },
        _ => Type::Error,
    }
}

/// What a closure returns when nothing around it says: the type of its body,
/// completed by what it returns early. Every way out has to agree on it.
fn closure_return(
    body: &Expr,
    body_ty: Type,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let mut ret = body_ty;
    let mut has_exits = false;
    for_each_exit(body, &mut |exit| {
        has_exits = true;
        let ty = exit_type(exit, program);
        if matches!(ty, Type::Never | Type::Error) {
            return;
        }
        if ret == Type::Never {
            ret = ty;
        } else if has_unbound_variant_param(&ret) {
            let mut substitutions = HashMap::new();
            if unify_type(&ret, &ty, &mut substitutions) {
                ret = substitute_generics(&ret, &substitutions);
            }
        }
    });
    if !has_exits || ret == Type::Error {
        return ret;
    }
    recache(program, body, &ret);
    for_each_exit(body, &mut |exit| check_exit(exit, &ret, program, context, reporter));
    ret
}

fn check_exit(exit: &Expr, ret: &Type, program: &Program, context: &FunctionContext<'_>, reporter: &mut Reporter) {
    let ty = exit_type(exit, program);
    if ty == Type::Error {
        return;
    }
    match exit {
        Expr::Return(value, span) => {
            let actual = resolve_against_expected(ret, ty, context);
            if let Some(value) = value {
                recache(program, value, &actual);
            }
            named::check_return(*span, value.as_deref(), ret, &actual, program, context, reporter);
        }
        Expr::Try { span, .. } => match (result_type_args(ret), result_type_args(&ty)) {
            (Some((_, dst)), Some((_, src))) if !compatible(&src, &dst) => {
                let message = format!("no conversion from {} to {} happens here", src.name(), dst.name());
                let note = "`?` converts an error in a closure only when the closure is written where its type is \
                            known, as in an argument";
                reporter.push(Diagnostic::error("PACO-E0324", *span, message).with_note(note));
            }
            (Some(_), Some(_)) => {}
            (None, Some(_)) => reporter.push(try_return_mismatch(*span, "a `Result`", "Result<U, E>", ret)),
            (_, None) if option_type_arg(ret).is_none() => {
                reporter.push(try_return_mismatch(*span, "an `Option`", "Option<U>", ret));
            }
            _ => {}
        },
        _ => {}
    }
}

fn infer_closure_call(
    binding: &Binding,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Type::Fn(params, ret, extern_abi, ..) = fn_behind(&binding.ty) else {
        return Type::Error;
    };
    if extern_abi.is_some() {
        require_unsafe(program, reporter, span, context.in_unsafe, "calling a C function pointer");
    }
    if let Some(closure) = binding.closure
        && params.contains(&Type::Unknown)
        && args.len() == params.len()
    {
        let arg_types = args.iter().map(|arg| infer_expr(arg, program, context, reporter)).collect();
        context.closure_params.get_or_insert_with(closure, || arg_types);
        return (**ret).clone();
    }
    if args.len() != params.len() {
        let noun = if params.len() == 1 { "argument" } else { "arguments" };
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("closure expects {} {noun}, found {}", params.len(), args.len()),
        ));
    }
    for (arg, param) in args.iter().zip(params) {
        named::set_hint(arg, param.clone(), context);
        let actual = infer_expr(arg, program, context, reporter);
        let actual = resolve_against_expected(param, actual, context);
        recache(program, arg, &actual);
        let actual = boxes::lend_shared(arg, param, actual, program);
        let actual = coerce(arg, param, actual, program, context, reporter);
        if actual != Type::Never && !compatible(&actual, param) {
            reporter.push(mismatch_diagnostic(paco_syntax::parse::expr_span(arg), "", param, &actual));
        }
    }
    (**ret).clone()
}

/// `ty`, or what it borrows, when that is a function type.
fn fn_behind(ty: &Type) -> &Type {
    match strip_borrows(ty) {
        function @ Type::Fn(..) => function,
        _ => ty,
    }
}

/// Reports a call of a `fn` value that is reached through a shared borrow. A
/// closure may change what it captured, so calling one needs exclusive access.
fn check_exclusive_call(
    callee: &Expr,
    ty: &Type,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    if !fn_behind(ty).is_exclusive_fn() || borrows_mutably(ty) && !is_shared_place(callee, program, context) {
        return;
    }
    let name = paco_syntax::fmt::format_expr(callee);
    reporter.push(
        Diagnostic::error(
            "PACO-E0608",
            expr_span(callee),
            format!("cannot call `{name}` through a shared borrow: a `fn` value may change what it captured"),
        )
        .with_note("reach it through `&mut`, or declare its type `move fn`, which any borrow can call"),
    );
}

/// Whether the place `expr` is a part of something behind a shared borrow.
fn is_shared_place(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    let base = match expr {
        Expr::Field { base, .. } | Expr::Index { base, .. } => base,
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => expr,
        _ => return false,
    };
    let borrowed_self = captures::is_borrowed_self(base, context)
        && !lookup(program, &context.scopes, base).is_some_and(|binding| binding.mutable);
    let shared = program.types.borrow().get(base.as_ref()).is_some_and(|ty| !borrows_mutably(ty));
    borrowed_self || shared || is_shared_place(base, program, context)
}

/// Adds to an error about a change of `place` why a `move` closure can't make
/// it, or the `mut` that allows it.
fn immutable_place(
    diagnostic: Diagnostic,
    place: &Expr,
    program: &Program,
    context: &FunctionContext<'_>,
) -> Diagnostic {
    let mut root = place;
    while let Expr::Field { base: inner, .. }
    | Expr::Index { base: inner, .. }
    | Expr::Unary { op: UnaryOp::Deref, expr: inner, .. } = root
    {
        root = inner;
    }
    let frozen = program
        .locals
        .expr(root)
        .is_some_and(|id| context.scopes[..context.frozen_scopes].iter().any(|scope| scope.contains_key(&id)));
    if frozen {
        return diagnostic.with_note("a `move` closure cannot change what it captured; keep the state in a `Mutex`");
    }
    match fixes::named_at(place, program, context) {
        Some((name, at)) => {
            let edit = Edit::new(at.with_range(at.start(), at.start()), "mut ");
            diagnostic.with_fix(Applicability::Review, format!("declare `{name}` as `mut`"), vec![edit])
        }
        None => diagnostic,
    }
}

/// Notes that calling a method borrows `receiver` itself, not only what it
/// already borrows.
fn record_receiver(receiver: &Expr, borrow: Option<bool>, signature: &FunctionSig, program: &Program) {
    let Some(by) = &signature.receiver else { return };
    if !by.by_value && (by.mutable || borrow.is_none()) {
        program.receivers.borrow_mut().insert(receiver, by.mutable);
    }
}

fn infer_spawn_blocking(
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let [closure] = args else {
        reporter.push(Diagnostic::error(
            "PACO-E0305",
            span,
            format!("spawn_blocking expects 1 argument, found {}", args.len()),
        ));
        return Type::Error;
    };
    match infer_expr(closure, program, context, reporter) {
        Type::Fn(params, ret, None, _, is_move) if params.is_empty() => {
            if !is_move {
                let expected = Type::Fn(params.clone(), ret.clone(), None, false, true);
                let actual = Type::Fn(params, ret.clone(), None, false, false);
                reporter.push(mismatch_diagnostic(expr_span(closure), "", &expected, &actual));
            }
            Type::Struct("JoinHandle".to_string(), vec![*ret])
        }
        Type::Error => Type::Error,
        other => {
            reporter.push(Diagnostic::error(
                "PACO-E0302",
                paco_syntax::parse::expr_span(closure),
                format!("spawn_blocking expects a closure taking no arguments, found {}", other.name()),
            ));
            Type::Error
        }
    }
}

/// `value(args)` where `value` is not a function: `value.call(args)`.
fn infer_value_call(
    call: &Expr,
    callee: &Expr,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    program.value_calls.borrow_mut().insert(call);
    infer_method_call(call, callee, ast::CALL_METHOD, args, span, program, context, reporter)
}

/// The error of calling a method that `receiver_ty` doesn't have, which for
/// `value(..)` is that the value cannot be called.
/// A method of `Iter` called on a generator that lends its items.
fn lending_generator_as_iter(receiver_ty: &Type, method: &str, span: Span, program: &Program) -> Option<Diagnostic> {
    let is_lending = matches!(receiver_ty, Type::Struct(name, _) if name == LENDING_GENERATOR);
    let iter = is_lending.then(|| program.trait_info(&Bound::plain("Iter").id)).flatten()?;
    iter.method_sigs.contains_key(method).then(|| {
        let message = format!("`{}` does not satisfy `Iter`", receiver_ty.name());
        Diagnostic::error("PACO-E0340", span, message).with_note(
            "it lends each item only until the next one: use `for` or `next`, or have the `iter fn` yield values",
        )
    })
}

fn no_method_of(owner: &str, call: &Expr, ty: &Type, method: &str, span: Span, program: &Program) -> Diagnostic {
    if let Some(diagnostic) = lending_generator_as_iter(ty, method, span, program) {
        return diagnostic;
    }
    let is_elsewhere = program.templates.contains_key(&(owner.to_string(), method.to_string()));
    let name = if is_elsewhere { ty.name() } else { owner.to_string() };
    let diagnostic = method_not_found(call, ty, format!("method `{method}` not found for `{name}`"), span);
    with_declaring_instance(diagnostic, owner, method, program)
}

/// `diagnostic`, with the instance of `owner` that has the method, if one does.
fn with_declaring_instance(diagnostic: Diagnostic, owner: &str, method: &str, program: &Program) -> Diagnostic {
    match program.templates.get(&(owner.to_string(), method.to_string())) {
        Some(other) => diagnostic.with_note(format!("only `{}` has the `{method}` of `{owner}`", other.name())),
        None => diagnostic,
    }
}

fn method_not_found(call: &Expr, receiver_ty: &Type, message: String, span: Span) -> Diagnostic {
    let Expr::Call { callee, .. } = call else { return Diagnostic::error("PACO-E0314", span, message) };
    let ty = receiver_ty.name();
    let message = match callee.as_ref() {
        Expr::Ident(name, _) => format!("`{name}` has type {ty} and cannot be called"),
        _ => format!("a value of type {ty} cannot be called"),
    };
    Diagnostic::error("PACO-E0302", span, message)
}

#[allow(clippy::too_many_arguments)]
fn infer_call(
    call: &Expr,
    callee: &Expr,
    type_args: &[Ty],
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Expr::Ident(name, _) = callee else {
        return match infer_expr(callee, program, context, reporter) {
            ty if matches!(fn_behind(&ty), Type::Fn(..)) => {
                check_exclusive_call(callee, &ty, program, context, reporter);
                let binding = Binding { ty, mutable: false, closure: None, named_at: None };
                infer_closure_call(&binding, args, span, program, context, reporter)
            }
            Type::Error | Type::Unknown => Type::Error,
            _ => infer_value_call(call, callee, args, span, program, context, reporter),
        };
    };
    if let Some(binding) = lookup(program, &context.scopes, callee) {
        if matches!(fn_behind(&binding.ty), Type::Fn(..)) {
            check_exclusive_call(callee, &binding.ty, program, context, reporter);
            program.types.borrow_mut().insert(callee, binding.ty.clone());
            return infer_closure_call(&binding, args, span, program, context, reporter);
        }
        if !matches!(binding.ty, Type::Unknown | Type::Error) {
            return infer_value_call(call, callee, args, span, program, context, reporter);
        }
    } else if name == "spawn_blocking" && !program.functions.contains_key(name) {
        return infer_spawn_blocking(args, span, program, context, reporter);
    } else if (name == "panic" || name == todo::TODO) && !program.functions.contains_key(name) {
        if name == todo::TODO {
            todo::record(call, args, span, program, context);
        }
        if args.len() > 1 {
            let message = format!("{name} expects at most 1 argument, found {}", args.len());
            reporter.push(Diagnostic::error("PACO-E0305", span, message));
        }
        infer_displayed_args(name, args, span, program, context, reporter);
        return Type::Never;
    }

    if name == "print" && !program.functions.contains_key(name) {
        if args.len() != 1 {
            reporter.push(Diagnostic::error(
                "PACO-E0305",
                span,
                format!("print expects 1 argument, found {}", args.len()),
            ));
        }
        infer_displayed_args(name, args, span, program, context, reporter);
        return Type::Unit;
    }

    if layout_queries::is_layout_query(name) && !program.functions.contains_key(name) {
        return layout_queries::infer(call, name, type_args, args, span, program, context, reporter);
    }
    infer_function_signature_call(call, name, type_args, args, span, program, context, reporter)
}

/// The error of `name(..)` where `name` is a type or a constant.
fn not_a_function(name: &str, span: Span, program: &Program) -> Option<Diagnostic> {
    let error = |message: String| Diagnostic::error("PACO-E0302", span, message);
    if let Some(constant) = program.consts.get(name) {
        return Some(error(format!("`{name}` has type {} and cannot be called", constant.ty.name())));
    }
    if let Some(info) = program.structs.get(name) {
        let written = if program.is_union(&Type::Struct(name.to_string(), Vec::new())) { 1 } else { info.fields.len() };
        let fields = info.fields.iter().take(written).map(|(field, ..)| format!("{field}: .."));
        let fields = fields.collect::<Vec<_>>().join(", ");
        let written = if fields.is_empty() { format!("{name} {{}}") } else { format!("{name} {{ {fields} }}") };
        return Some(error(format!("`{name}` is a type and cannot be called")).with_note(format!("write `{written}`")));
    }
    let is_enum = program.enums.contains_key(name);
    is_enum.then(|| {
        error(format!("`{name}` is a type and cannot be called"))
            .with_note(format!("name the variant to build: `{name}::Variant`"))
    })
}

/// The arguments of `print` and `panic`, which `callee` shows as text.
fn infer_displayed_args(
    callee: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    for arg in args {
        let ty = infer_expr(arg, program, context, reporter);
        // A struct or an enum is shown through its `display`.
        let ty = strip_borrows(&ty);
        if let Type::Struct(type_name, _) | Type::Enum(type_name, _) = ty
            && !program.methods.contains_key(&(type_name.clone(), "display".to_string()))
        {
            let message = format!("method `display` not found for `{type_name}`; `{callee}` requires one");
            let note = if program.is_union(ty) {
                format!("read one field of a union, in an `unsafe` block, and {callee} that")
            } else {
                format!("`#[derive(Display)]` on `{type_name}` generates it")
            };
            reporter.push(Diagnostic::error("PACO-E0314", span, message).with_note(note));
        } else if !matches!(
            ty,
            Type::Error | Type::Unknown | Type::Never | Type::TypeValue(_) | Type::Code | Type::Float(_)
        ) && !matches!(ty, Type::Struct(_, args) | Type::Enum(_, args) if args.is_empty())
            && let Err(reason) = program.unmet(ty, &Bound::plain("Display"), Some(context))
        {
            let message = format!("`{}` does not satisfy `Display`; `{callee}` requires it", ty.name());
            let diagnostic = Diagnostic::error("PACO-E0340", span, message);
            reporter.push(match reason {
                Some(reason) => diagnostic.with_note(reason),
                None => diagnostic,
            });
        }
    }
}

fn infer_bare_variant_construction(
    call: &Expr,
    name: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let mut candidates: Vec<_> = program
        .enums
        .iter()
        .filter_map(|(enum_name, info)| {
            info.variants
                .iter()
                .find(|variant| variant.name == name)
                .map(|variant| (enum_name.clone(), info.generics.clone(), variant.clone()))
        })
        .collect();
    candidates.sort_by_key(|(enum_name, ..)| enum_name.contains("::"));
    let Some((enum_name, generics, variant)) = candidates.into_iter().next() else {
        let Some(diagnostic) = not_a_function(name, span, program) else { return Type::Unknown };
        for arg in args {
            infer_expr(arg, program, context, reporter);
        }
        reporter.push(diagnostic);
        return Type::Error;
    };
    let target_ty = fresh_params(Type::Enum(enum_name, generics.into_iter().map(Type::Generic).collect()));
    let mut substitutions = HashMap::new();
    if let Some(hint) = named::peek_hint(call, context)
        && !type_has_foreign_generic(&hint, &context.generics)
    {
        unify_type(&target_ty, &hint, &mut substitutions);
    }
    let enum_ty = substitute_generics(&target_ty, &substitutions);
    check_variant_args(&variant, args, &enum_ty, span, program, context, reporter, &mut substitutions);
    let built = substitute_generics(&enum_ty, &substitutions);
    check_built_bounds(&built, span, program, context, reporter);
    built
}

#[allow(clippy::too_many_arguments)]
fn infer_function_signature_call(
    call: &Expr,
    name: &str,
    type_args: &[Ty],
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some(signature) = program.functions.get(name).cloned() else {
        return infer_bare_variant_construction(call, name, args, span, program, context, reporter);
    };
    if program.builtin_grad.contains(name) {
        return infer_grad_call(args, span, program, context, reporter);
    }
    if program.builtin_test_asserts.contains(name) {
        return infer_test_assert_call(call, name, args, span, program, context, reporter);
    }
    program.note_scope_body(name, args);
    if signature.requires_unsafe {
        require_unsafe(program, reporter, span, context.in_unsafe, &format!("calling `{name}`"));
    }
    if signature.requires_comptime {
        require_comptime(reporter, span, context.in_comptime, &format!("`{name}`"));
    }
    let mut substitutions = call_substitutions(&signature.generics);
    bind_type_args(name, type_args, &signature.generics, &mut substitutions, span, program, context, reporter);
    hint_literal_args(call, args, &signature.return_ty, &mut substitutions, context);
    // The expected type of the call settles its own type parameters before
    // its arguments are inferred, so a nested `Mutex::new(Map::new())` hands
    // the inner call a concrete `Map<string, i64>` instead of an open `K, V`.
    named::solve_from_hint(call, name, &signature.return_ty, &mut substitutions, program, context);
    let bounds = program.bounds.get(name).map_or(&[][..], Vec::as_slice);
    check_args_with_secondary(
        args,
        signature.params_for(args, program),
        span,
        program,
        context,
        reporter,
        &mut substitutions,
        Some((name, &signature.generics)),
        None,
        bounds,
    );
    check_lending_callbacks(name, &signature, args, &substitutions, program, reporter);
    named::solve_from_hint(call, name, &signature.return_ty, &mut substitutions, program, context);
    settle_params(&mut substitutions);
    named::check_const_params(name, &substitutions, span, program, reporter);
    record_instantiation(call, name, &substitutions, span, program, context);
    record_call_generics(call, &signature.generics, &substitutions, program);
    boxes::check_sized(&substitutions, name, span, reporter);
    check_bounds(bounds, &substitutions, name, span, program, Some(context), reporter);
    let item_ty = substitute_generics(&signature.return_ty, &substitutions);
    named::open_existentials(item_ty, name, span, program, context)
}

/// A callback declared `fn(&A) -> R` is given a borrow that lasts only for its
/// call, so the `R` it returns can't hold one.
fn check_lending_callbacks(
    callee: &str,
    signature: &FunctionSig,
    args: &[Expr],
    substitutions: &HashMap<String, Type>,
    program: &Program,
    reporter: &mut Reporter,
) {
    for (param, arg) in signature.params.iter().zip(args) {
        let Type::Fn(lent, ret, None, ..) = param else { continue };
        if program.is_scope_body(arg) || !lent.iter().any(|ty| matches!(ty, Type::Borrow { .. })) {
            continue;
        }
        let may_borrow = signature.generics.iter().any(|name| {
            type_names_generic(ret, name)
                && substitutions.get(name).is_some_and(|ty| program.task_types.holds_borrow_or_fn(ty))
        });
        let result = substitute_generics(ret, substitutions);
        if may_borrow {
            reporter.push(
                Diagnostic::error(
                    "PACO-E0602",
                    expr_span(arg),
                    format!(
                        "the callback of `{callee}` returns `{}`, which would outlive what it borrows",
                        result.name()
                    ),
                )
                .with_note(format!(
                    "`{callee}` lends the argument only for the call; return an owned value, such as a `clone()`"
                )),
            );
        }
    }
}

/// `f.clone()` on a function value: only a `move fn` owns what it captured.
fn infer_fn_clone(
    receiver: &Expr,
    ty: Type,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    check_args(args, &[], span, program, context, reporter, &mut HashMap::new(), None);
    if ty.is_exclusive_fn() {
        reporter.push(
            Diagnostic::error("PACO-E0314", span, format!("method `clone` not found for `{}`", ty.name()))
                .with_note("only a `move fn` value has `clone`: write `move` on the closure"),
        );
        return Type::Error;
    }
    program.receivers.borrow_mut().insert(receiver, false);
    ty
}

/// The receiver a method call sees once the boxes around it are looked through,
/// and the method it names. `Err` is the type of a call that needs neither.
fn open_receiver<'a>(
    receiver: &Expr,
    ty: Type,
    method: &'a str,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Result<(Type, &'a str), Type> {
    if method == offered::CURSOR {
        let inner = cells::field_base(receiver, program.see_through_all(receiver, ty.clone()), program);
        program.offer(offered::of_value(&ty, &inner, program, context));
        return Err(Type::Error);
    }
    if method != ast::FOR_ITER_METHOD {
        let boxes = program.peel_while(&ty, &mut |ty| {
            program.has_member(ty, method) || !program.inherited(ty, method, true, context, &mut Vec::new).is_empty()
        });
        return Ok((program.see_through(receiver, ty, boxes), method));
    }
    let boxes = program.peel_while(&ty, &mut |ty| checked_for_iter_method(ty, program).is_ok());
    let ty = program.see_through(receiver, ty, boxes);
    match checked_for_iter_method(&ty, program) {
        Ok(None) => Err(ty),
        Ok(Some(method)) => Ok((ty, method)),
        Err(diagnostic) => {
            reporter.push(diagnostic(span));
            Err(Type::Error)
        }
    }
}

/// A method call on a trait object, borrowed or owned.
#[allow(clippy::too_many_arguments)]
fn infer_object_call(
    receiver: &Expr,
    receiver_ty: &Type,
    receiver_borrow: Option<bool>,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    if let Some((trait_name, mutable)) = dyn_receiver(receiver_ty, receiver_borrow) {
        return Some(infer_dyn_method_call(
            receiver,
            &trait_name,
            "&",
            mutable,
            method,
            args,
            span,
            program,
            context,
            reporter,
        ));
    }
    let (owner, trait_name) = dyn_owner(receiver_ty)?;
    if owner != BOX && matches!(method, "clone" | "strong_count") {
        return None;
    }
    let declares = program.traits.get(trait_name).is_some_and(|info| info.methods.contains(method));
    if !declares && program.has_member(receiver_ty, method) {
        for arg in args {
            infer_expr(arg, program, context, reporter);
        }
        reporter.push(
            boxes::unsized_dyn(trait_name, span)
                .with_note(format!("`{owner}::{method}` handles the value itself, whose size is not known here")),
        );
        return Some(Type::Error);
    }
    let mutable = owner == BOX && receiver_borrow.unwrap_or_else(|| is_mutable_place(receiver, program, context));
    Some(infer_dyn_method_call(receiver, trait_name, owner, mutable, method, args, span, program, context, reporter))
}

/// Native methods of `[]T`: `len`, `as_ptr` and `as_mut_ptr` (spec §18).
#[allow(clippy::too_many_arguments)]
fn infer_slice_method(
    receiver: &Expr,
    elem: &Type,
    receiver_borrow: Option<bool>,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    match method {
        "len" if args.is_empty() => Some(Type::Int(IntWidth::I64)),
        "as_ptr" | "as_mut_ptr" => {
            let mutable = method == "as_mut_ptr";
            if mutable || receiver_borrow.is_none() {
                program.receivers.borrow_mut().insert(receiver, mutable);
            }
            if mutable
                && !receiver_borrow
                    .unwrap_or_else(|| is_temporary(receiver) || is_mutable_place(receiver, program, context))
            {
                let message = "mutable method receiver requires a mutable binding";
                let diagnostic = Diagnostic::error("PACO-E0307", span, message);
                reporter.push(immutable_place(diagnostic, receiver, program, context));
            }
            check_args(args, &[], span, program, context, reporter, &mut HashMap::new(), None);
            Some(Type::RawPointer { mutable, ty: Box::new(elem.clone()) })
        }
        _ => None,
    }
}

/// Checks the arguments of a call on a value whose type is already an error.
/// What it would give a closure went with that type.
fn infer_args_of_unknown(
    args: &[Expr],
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    for arg in args {
        if let Expr::Closure { params, .. } = arg {
            context.closure_params.get_or_insert_with(arg, || vec![Type::Error; params.len()]);
        }
        infer_expr(arg, program, context, reporter);
    }
    Type::Error
}

#[allow(clippy::too_many_arguments)]
fn infer_method_call(
    call: &Expr,
    receiver: &Expr,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if matches!(method, "unwrap" | "expect") {
        named::forward_hint(call, receiver, context);
    }
    let receiver_ty = infer_expr(receiver, program, context, reporter);
    let (receiver_ty, method) = match open_receiver(receiver, receiver_ty, method, span, program, context, reporter) {
        Ok(opened) => opened,
        Err(ty) => return ty,
    };
    let (receiver_ty, receiver_borrow) = cells::method_receiver(receiver, receiver_ty, method, program);
    if let Type::Slice(elem) = &receiver_ty
        && let Some(ty) =
            infer_slice_method(receiver, elem, receiver_borrow, method, args, span, program, context, reporter)
    {
        return ty;
    }
    if matches!(receiver_ty, Type::Fn(_, _, None, ..)) && method == "clone" {
        return infer_fn_clone(receiver, receiver_ty, args, span, program, context, reporter);
    }
    if let Some(ty) =
        infer_object_call(receiver, &receiver_ty, receiver_borrow, method, args, span, program, context, reporter)
            .or_else(|| scopes::check_spawn(&receiver_ty, method, args, span, program, context, reporter))
    {
        return ty;
    }
    if let Type::RawPointer { mutable, ty: pointee } = &receiver_ty {
        return infer_pointer_method(&receiver_ty, *mutable, pointee, method, args, span, program, context, reporter);
    }
    if receiver_ty == Type::Error {
        return infer_args_of_unknown(args, program, context, reporter);
    }
    let Some(type_name) = target_type_name(&receiver_ty) else {
        if let Type::Generic(name) = &receiver_ty {
            record_method_call(call, &receiver_ty, method, span, program, context);
            return infer_bound_method_call(
                call,
                name,
                method,
                args,
                receiver,
                receiver_borrow,
                span,
                program,
                context,
                reporter,
            );
        }
        if let Some(ty) = infer_primitive_method(receiver_ty.clone(), method, args, span, program, context, reporter) {
            return ty;
        }
        reporter.push(method_not_found(call, &receiver_ty, format!("method `{method}` not found"), span));
        return Type::Error;
    };
    let mut arg_types = || scratch_types(args, program, context);
    let member = program.member(&receiver_ty, &type_name, method, true, &mut arg_types);
    if let Member::Ambiguous(definers) = &member {
        return report_ambiguous(&type_name, method, definers, args, span, program, context, reporter);
    }
    let Member::Found(key, trait_call) = member else {
        if let Some(ty) = infer_inherited_call(
            call,
            &receiver_ty,
            receiver_borrow,
            method,
            args,
            receiver,
            span,
            program,
            context,
            reporter,
        ) {
            return ty;
        }
        if let Some(ty) = named::infer_intrinsic(call, &receiver_ty, method, args, span, program, context, reporter) {
            return ty;
        }
        let owner = if receiver_ty.as_array().is_some() { receiver_ty.name() } else { type_name };
        if let Some(ty) = infer_primitive_method(receiver_ty.clone(), method, args, span, program, context, reporter) {
            return ty;
        }
        reporter.push(no_method_of(&owner, call, &receiver_ty, method, span, program));
        return Type::Error;
    };
    if let Some(trait_call) = trait_call {
        program.record_trait_call(call, trait_call);
    }
    infer_member_call(
        call,
        receiver,
        &receiver_ty,
        receiver_borrow,
        &type_name,
        &key,
        args,
        span,
        program,
        context,
        reporter,
    )
}

/// Binds the type arguments a call of `name` writes, `name<A, B>(..)`.
#[allow(clippy::too_many_arguments)]
fn bind_type_args(
    name: &str,
    type_args: &[Ty],
    generics: &[String],
    substitutions: &mut HashMap<String, Type>,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    if type_args.is_empty() {
        return;
    }
    if type_args.len() != generics.len() {
        let (expected, found) = (generics.len(), type_args.len());
        let message = format!("generic arity mismatch for `{name}`: expected {expected}, found {found}");
        reporter.push(Diagnostic::error("PACO-E0316", span, message));
        return;
    }
    for (generic, type_arg) in generics.iter().zip(type_args) {
        let resolved = match type_arg {
            Ty::Const(..) | Ty::DynDim(_) => program.const_arg_from_ast(type_arg, &context.generics, reporter),
            _ => program.ty_from_ast(type_arg, &context.generics, reporter),
        };
        substitutions.insert(generic.clone(), resolved);
    }
}

/// `bind_type_args` of a method call. Where the method has no type parameters
/// `infer_expr` reports them, as for a method the compiler supplies.
fn bind_method_type_args(
    call: &Expr,
    method: &str,
    generics: &[String],
    substitutions: &mut HashMap<String, Type>,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    if let Expr::MethodCall { type_args, span, .. } = call
        && !generics.is_empty()
    {
        let name = ast::base_method_name(method);
        bind_type_args(name, type_args, generics, substitutions, *span, program, context, reporter);
    }
}

/// `receiver.method(args)` where the type has no such method and a trait it
/// satisfies gives one a body.
#[allow(clippy::too_many_arguments)]
fn infer_inherited_call(
    call: &Expr,
    receiver_ty: &Type,
    receiver_borrow: Option<bool>,
    method: &str,
    args: &[Expr],
    receiver: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    let bounds = program.inherited(receiver_ty, method, true, context, &mut Vec::new);
    let bounds = if bounds.len() > 1 {
        let types = scratch_types(args, program, context);
        program.inherited(receiver_ty, method, true, context, &mut || types.clone())
    } else {
        bounds
    };
    match bounds.as_slice() {
        [] => None,
        [bound] => infer_default_call(
            call,
            bound,
            receiver_ty,
            receiver_borrow,
            method,
            args,
            receiver,
            span,
            program,
            context,
            reporter,
        ),
        _ => {
            let traits = Definers::Traits(bounds.iter().map(Bound::text).collect());
            Some(report_ambiguous(&receiver_ty.name(), method, &traits, args, span, program, context, reporter))
        }
    }
}

/// A call of the body the trait `bound` names gives `method`, on a type that
/// satisfies it; `None` when the trait gives it none.
#[allow(clippy::too_many_arguments)]
fn infer_default_call(
    call: &Expr,
    bound: &Bound,
    receiver_ty: &Type,
    receiver_borrow: Option<bool>,
    method: &str,
    args: &[Expr],
    receiver: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    let (owner, key, _) = program.default_method(receiver_ty, bound, method)?;
    let by_value =
        program.methods.get(&(owner.clone(), key.clone()))?.receiver.as_ref().is_some_and(|receiver| receiver.by_value);
    // `self` of `(&mut it).take(2)` is the borrow, which satisfies `Iter` too.
    let borrowed = Type::Borrow { mutable: true, ty: Box::new(receiver_ty.clone()) };
    let absorbs = by_value && receiver_borrow == Some(true) && program.unmet(&borrowed, bound, Some(context)).is_ok();
    let (this, borrow) = if absorbs { (&borrowed, None) } else { (receiver_ty, receiver_borrow) };
    let (_, _, trait_call) = program.default_method(this, bound, method)?;
    let is_argument = program.trait_calls.borrow().get(call).is_some_and(|c| c.receiver_is_argument);
    program.record_trait_call(call, TraitCall { receiver_is_argument: is_argument, ..trait_call });
    Some(infer_member_call(call, receiver, this, borrow, &owner, &key, args, span, program, context, reporter))
}

/// The types of `args`, inferred to choose between several methods; the
/// chosen one's own check reports what is wrong with them.
fn scratch_types(args: &[Expr], program: &Program, context: &mut FunctionContext<'_>) -> Vec<Type> {
    args.iter().map(|arg| infer_expr(arg, program, context, &mut Reporter::new())).collect()
}

/// `PACO-E0369`: `definers` all give `type_name` a `method`, and nothing in the
/// call says which is meant.
#[allow(clippy::too_many_arguments)]
fn report_ambiguous(
    type_name: &str,
    method: &str,
    definers: &Definers,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    for arg in args {
        infer_expr(arg, program, context, reporter);
    }
    let (names, note) = match definers {
        Definers::Traits(names) => {
            let first = names.first().map_or("Trait", String::as_str);
            (names, format!("name the trait: `{first}::{method}(value, ..)`"))
        }
        Definers::Modules(names) => (names, "these modules each add it to the type: rename it in one".to_string()),
    };
    let listed = names.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
    reporter.push(
        Diagnostic::error(
            "PACO-E0369",
            span,
            format!("`{method}` on `{type_name}` is ambiguous: {listed} each define it"),
        )
        .with_note(note),
    );
    Type::Error
}

/// A call of the method `method`, the key `type_name`'s methods are kept
/// under: the name of an inherent one, or the qualified name of a block's.
#[allow(clippy::too_many_arguments)]
fn infer_member_call(
    call: &Expr,
    receiver: &Expr,
    receiver_ty: &Type,
    receiver_borrow: Option<bool>,
    type_name: &str,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some(signature) = program.methods.get(&(type_name.to_string(), method.to_string())).cloned() else {
        return Type::Error;
    };
    record_receiver(receiver, receiver_borrow, &signature, program);
    if signature.receiver.as_ref().is_some_and(|receiver| receiver.mutable)
        && !receiver_borrow.unwrap_or_else(|| is_temporary(receiver) || is_mutable_place(receiver, program, context))
    {
        let message = "mutable method receiver requires a mutable binding";
        let diagnostic = Diagnostic::error("PACO-E0307", span, message);
        reporter.push(immutable_place(diagnostic, receiver, program, context));
    }
    let mut substitutions = call_substitutions(&signature.generics);
    substitutions.insert("Self".to_string(), receiver_ty.clone());
    if let Some(expected_receiver) = signature.body_params.first() {
        unify_type(
            expected_receiver,
            &named::subsume_dyn(expected_receiver, receiver_ty.clone(), program),
            &mut substitutions,
        );
    }
    bind_method_type_args(call, method, &signature.generics, &mut substitutions, program, context, reporter);
    let callee = format!("{type_name}::{method}");
    named::solve_from_hint(call, &callee, &signature.return_ty, &mut substitutions, program, context);
    let bounds = program.bounds.get(&callee).map_or(&[][..], Vec::as_slice);
    check_args_with_secondary(
        args,
        signature.params_for(args, program),
        span,
        program,
        context,
        reporter,
        &mut substitutions,
        None,
        None,
        bounds,
    );
    if let Some(expected_receiver) = signature.body_params.first() {
        let receiver = named::subsume_dyn(expected_receiver, receiver_ty.clone(), program);
        check_type_params(&[(expected_receiver, receiver)], &substitutions, span, reporter);
    }
    check_lending_callbacks(method, &signature, args, &substitutions, program, reporter);
    named::solve_from_hint(call, &callee, &signature.return_ty, &mut substitutions, program, context);
    settle_params(&mut substitutions);
    named::check_const_params(&callee, &substitutions, span, program, reporter);
    named::check_broadcast(&callee, receiver, &substitutions, span, method, program, reporter);
    record_instantiation(call, &callee, &substitutions, span, program, context);
    record_call_generics(call, &signature.generics, &substitutions, program);
    program.refine_trait_call(call, &substitutions);
    if dyn_owner(receiver_ty).is_none() {
        boxes::check_sized(&substitutions, &callee, span, reporter);
    }
    check_bounds(bounds, &substitutions, &callee, span, program, Some(context), reporter);
    let result = substitute_generics(&signature.return_ty, &substitutions);
    named::open_existentials(result, ast::base_method_name(method), span, program, context)
}

/// The method a `for` calls on a collection of type `ty` for its iterator
/// (spec §3, "Iterating with `for`").
pub fn for_iter_method(ty: &Type) -> &'static str {
    match ty {
        Type::Borrow { mutable: false, .. } => "iter",
        Type::Borrow { mutable: true, .. } => "iter_mut",
        _ => "into_iter",
    }
}

/// `Ok(None)` when a value of type `ty` is itself an iterator, with `next`;
/// otherwise the method `for` calls on it, or an error when it has none.
fn checked_for_iter_method(
    ty: &Type,
    program: &Program,
) -> Result<Option<&'static str>, Box<dyn FnOnce(Span) -> Diagnostic>> {
    let method = for_iter_method(ty);
    let ty = match ty {
        Type::Borrow { ty, .. } => ty.as_ref(),
        other => other,
    };
    // An error is already reported; a generic's `next` comes from its bounds.
    if matches!(ty, Type::Error | Type::Generic(_)) {
        return Ok(None);
    }
    let name = target_type_name(ty);
    let has = |method: &str| {
        name.as_ref()
            .is_some_and(|name| !matches!(program.member(ty, name, method, true, &mut Vec::new), Member::Missing))
    };
    if has("next") {
        return Ok(None);
    }
    if has(method) {
        return Ok(Some(method));
    }
    let name = name.clone().unwrap_or_else(|| ty.name());
    let other_form = [("iter", "&"), ("iter_mut", "&mut "), ("into_iter", "")]
        .into_iter()
        .find(|(other, _)| has(other))
        .map(|(other, form)| format!("it has `{other}`, so write `for x in {form}value`"));
    Err(Box::new(move |span| {
        let message = format!("method `next` or `{method}` not found for `{name}`: `for` needs one of them");
        let diagnostic = Diagnostic::error("PACO-E0314", span, message);
        match other_form {
            Some(note) => diagnostic.with_note(note),
            None => diagnostic,
        }
    }))
}

/// `to_string`, `clone` (a copy), `hash`, `eq`, `cmp`, the explicit
/// integer-overflow family, and the float math methods on a primitive receiver,
/// and the ones a tuple has; `None` when `method` is none of them.
fn infer_primitive_method(
    receiver_ty: Type,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    if matches!(receiver_ty, Type::Int(_) | Type::Float(_) | Type::Bool | Type::Char) && method == "to_string" {
        check_args(args, &[], span, program, context, reporter, &mut HashMap::new(), None);
        return Some(Type::String);
    }
    if matches!(receiver_ty, Type::Int(_) | Type::Float(_) | Type::Bool | Type::Char) && method == "clone" {
        check_args(args, &[], span, program, context, reporter, &mut HashMap::new(), None);
        return Some(receiver_ty);
    }
    if let Some(id) = traits::native_trait(&receiver_ty, method) {
        let bounds = [("Self".to_string(), vec![Bound::plain(id)])];
        let substitutions = HashMap::from([("Self".to_string(), receiver_ty.clone())]);
        check_bounds(&bounds, &substitutions, &format!("{id}::{method}"), span, program, Some(context), reporter);
        let params = match method {
            "eq" | "cmp" => vec![Type::Borrow { mutable: false, ty: Box::new(receiver_ty.clone()) }],
            "hash" => vec![Type::Int(IntWidth::U64)],
            _ => Vec::new(),
        };
        check_args(args, &params, span, program, context, reporter, &mut HashMap::new(), None);
        return Some(match method {
            "hash" => Type::Int(IntWidth::U64),
            "eq" => Type::Bool,
            "clone" => receiver_ty,
            "display" => Type::String,
            _ => Type::Int(IntWidth::I64),
        });
    }
    if let Type::Int(_) = receiver_ty
        && let Some((family, operation)) = int_overflow_method(method)
    {
        check_overflow_args(operation, &receiver_ty, args, span, program, context, reporter);
        return Some(match family {
            "checked" => Type::Enum("Option".to_string(), vec![receiver_ty]),
            "overflowing" => Type::Tuple(vec![receiver_ty, Type::Bool]),
            _ => receiver_ty,
        });
    }
    if let Type::Float(width) = receiver_ty
        && let Some(arity) = float_intrinsic_arity(method)
    {
        if !width.has_arithmetic() {
            for arg in args {
                infer_expr(arg, program, context, reporter);
            }
            reporter.push(fp8_arithmetic_diagnostic(span, width));
            return Some(Type::Error);
        }
        let expected = vec![receiver_ty.clone(); arity];
        check_args(args, &expected, span, program, context, reporter, &mut HashMap::new(), None);
        return Some(receiver_ty);
    }
    None
}

/// The arguments of an integer's explicit overflow method: none for `neg`, an
/// amount of any integer type for a shift, as `<<` takes, and otherwise a
/// value of the receiver's type.
fn check_overflow_args(
    operation: &str,
    receiver_ty: &Type,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let params = if operation == "neg" { &[][..] } else { std::slice::from_ref(receiver_ty) };
    if let (true, [amount]) = (is_shift(operation), args) {
        let ty = infer_expr(amount, program, context, reporter);
        if !matches!(ty, Type::Int(_) | Type::Error | Type::Unknown) {
            let message = format!("a shift amount must be an integer, found {}", ty.name());
            reporter.push(Diagnostic::error("PACO-E0302", expr_span(amount), message));
        }
        return;
    }
    check_args(args, params, span, program, context, reporter, &mut HashMap::new(), None);
}

/// `offset`/`add` (element-scaled pointer arithmetic), `is_null`, `read`
/// and `write` on a `*const T`/`*mut T` receiver. Computing a new pointer
/// or testing for null is always safe; `read`/`write` need `unsafe`, since
/// they touch the pointee, and `write` additionally needs a `*mut`
/// receiver. Scaling `offset`/`add` by `size_of(T)` and actually moving or
/// copying bytes through `read`/`write` are lowering's job, not checked
/// here.
#[allow(clippy::too_many_arguments)]
fn infer_pointer_method(
    receiver_ty: &Type,
    mutable: bool,
    pointee: &Type,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    match method {
        "offset" | "add" => {
            check_args(args, &[Type::Int(IntWidth::I64)], span, program, context, reporter, &mut HashMap::new(), None);
            receiver_ty.clone()
        }
        "is_null" => {
            for arg in args {
                infer_expr(arg, program, context, reporter);
            }
            if !args.is_empty() {
                reporter.push(Diagnostic::error(
                    "PACO-E0305",
                    span,
                    format!("expected 0 arguments, found {}", args.len()),
                ));
            }
            Type::Bool
        }
        "read" => {
            require_unsafe(program, reporter, span, context.in_unsafe, "reading through a raw pointer");
            for arg in args {
                infer_expr(arg, program, context, reporter);
            }
            if !args.is_empty() {
                reporter.push(Diagnostic::error(
                    "PACO-E0305",
                    span,
                    format!("expected 0 arguments, found {}", args.len()),
                ));
            }
            pointee.clone()
        }
        "write" => {
            require_unsafe(program, reporter, span, context.in_unsafe, "writing through a raw pointer");
            if !mutable {
                reporter.push(Diagnostic::error(
                    "PACO-E0330",
                    span,
                    format!("cannot write through {}: it is not `*mut`", receiver_ty.name()),
                ));
            }
            check_args(
                args,
                std::slice::from_ref(pointee),
                span,
                program,
                context,
                reporter,
                &mut HashMap::new(),
                None,
            );
            Type::Unit
        }
        _ => {
            for arg in args {
                infer_expr(arg, program, context, reporter);
            }
            reporter.push(Diagnostic::error("PACO-E0314", span, format!("method `{method}` not found")));
            Type::Error
        }
    }
}

/// A method call on a generic-parameter receiver (`x.method()` where
/// `x: T` and `T` is bounded by one or more traits in the current generic
/// scope) resolves through the bounding traits' resolved signatures
/// (`TraitInfo.method_sigs`) instead of `target_type_name`'s concrete-type
/// lookup, with `Self` substituted to the generic parameter itself — calls
/// through a bound stay symbolic here, checked once per generic body
/// rather than per concrete instantiation. Checking that a concrete type
/// argument actually satisfies its bounds, and monomorphized dispatch, are
/// not done here. A method absent from every bound is a compile error
/// naming the parameter and its bounds.
#[allow(clippy::too_many_arguments)]
fn infer_bound_method_call(
    call: &Expr,
    name: &str,
    method: &str,
    args: &[Expr],
    receiver: &Expr,
    receiver_borrow: Option<bool>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let member = infer_bound_member(call, name, method, true, args, span, program, context, reporter);
    let Some((bound, signature)) = member else {
        return Type::Error;
    };
    let ty = Type::Generic(name.to_string());
    if let Some(ty) =
        infer_default_call(call, &bound, &ty, receiver_borrow, method, args, receiver, span, program, context, reporter)
    {
        return ty;
    }
    infer_bound_signature_call(
        call,
        &bound,
        &signature,
        name,
        method,
        args,
        receiver,
        receiver_borrow,
        span,
        program,
        context,
        reporter,
    )
}

#[allow(clippy::too_many_arguments)]
fn infer_bound_signature_call(
    call: &Expr,
    bound: &Bound,
    signature: &FunctionSig,
    name: &str,
    method: &str,
    args: &[Expr],
    receiver: &Expr,
    receiver_borrow: Option<bool>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    record_receiver(receiver, receiver_borrow, signature, program);
    if signature.receiver.as_ref().is_some_and(|receiver| receiver.mutable)
        && !receiver_borrow.unwrap_or_else(|| is_temporary(receiver) || is_mutable_place(receiver, program, context))
    {
        let message = "mutable method receiver requires a mutable binding";
        let diagnostic = Diagnostic::error("PACO-E0307", span, message);
        reporter.push(immutable_place(diagnostic, receiver, program, context));
    }
    let mut substitutions = call_substitutions(&signature.generics);
    substitutions.insert("Self".to_string(), Type::Generic(name.to_string()));
    bind_method_type_args(call, method, &signature.generics, &mut substitutions, program, context, reporter);
    let bounds = program.method_bounds(name, bound, method, context);
    check_bound_args(call, signature, method, args, &bounds, &mut substitutions, span, program, context, reporter);
    let result = substitute_generics(&signature.return_ty, &substitutions);
    named::open_existentials(result, method, span, program, context)
}

/// The arguments and the method's own type arguments of a call that reaches a
/// trait's method through a bound.
#[allow(clippy::too_many_arguments)]
fn check_bound_args(
    call: &Expr,
    signature: &FunctionSig,
    method: &str,
    args: &[Expr],
    bounds: &Bounds,
    substitutions: &mut HashMap<String, Type>,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let params = signature.params_for(args, program);
    check_args_with_secondary(args, params, span, program, context, reporter, substitutions, None, None, bounds);
    record_call_generics(call, &signature.generics, substitutions, program);
    check_bounds(bounds, substitutions, method, span, program, Some(context), reporter);
}

/// The signature `method` has in the one trait among the bounds of the
/// parameter `name` that declares it, for `name` itself. `None` once the
/// reason there is not exactly one has been reported.
#[allow(clippy::too_many_arguments)]
fn infer_bound_member(
    call: &Expr,
    name: &str,
    method: &str,
    has_receiver: bool,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<(Bound, FunctionSig)> {
    let bounds = context.bounds.get(name).cloned().unwrap_or_default();
    let mut found = program.bound_members(name, &bounds, method, has_receiver, context);
    if found.len() > 1 && found.iter().all(|(bound, _)| bound.id == found[0].0.id) {
        let args = scratch_types(args, program, context);
        let fits =
            |signature: &FunctionSig| {
                signature.params.len() == args.len()
                    && signature.params.iter().zip(&args).all(|(param, arg)| {
                        same_type(param, arg, program) || match_open(param, arg, signature, program)
                    })
            };
        let matching: Vec<_> = found.iter().filter(|(_, signature)| fits(signature)).cloned().collect();
        if matching.len() == 1 {
            found = matching;
        }
    }
    match found.len() {
        1 => {
            let (bound, signature) = found.remove(0);
            record_method_call(call, &Type::Generic(name.to_string()), method, span, program, context);
            program.record_trait_call(
                call,
                TraitCall {
                    trait_id: bound.id.clone(),
                    args: bound.args.clone(),
                    method: method.to_string(),
                    target: None,
                    receiver_is_argument: false,
                    inherits: None,
                },
            );
            Some((bound, signature))
        }
        0 => {
            for arg in args {
                infer_expr(arg, program, context, reporter);
            }
            let bounds: Vec<String> = bounds.iter().map(Bound::text).collect();
            reporter.push(Diagnostic::error(
                "PACO-E0314",
                span,
                if bounds.is_empty() {
                    format!("method `{method}` not found")
                } else {
                    format!("method `{method}` is not provided by the bounds of `{name}` ({})", bounds.join(" + "))
                },
            ));
            None
        }
        _ => {
            let traits: Vec<String> = found.iter().map(|(bound, _)| bound.text()).collect();
            report_ambiguous(name, method, &Definers::Traits(traits), args, span, program, context, reporter);
            None
        }
    }
}

/// Whether `arg` fits `param` for some value of the method's own parameters.
fn match_open(param: &Type, arg: &Type, signature: &FunctionSig, program: &Program) -> bool {
    signature.generics.iter().any(|name| type_references_param(param, name))
        && match_template(param, arg, &mut HashMap::new(), program)
}

/// `Trait<Args>::method(value, ..)`: the method the trait `id` declares, on
/// the type of `value`, whatever else defines one of that name.
#[allow(clippy::too_many_arguments)]
fn infer_trait_path_call(
    call: &Expr,
    bound: Bound,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let trait_text = bound.text();
    let mut fail = |code: &'static str, message: String, context: &mut FunctionContext<'_>| {
        for arg in args {
            infer_expr(arg, program, context, &mut Reporter::new());
        }
        reporter.push(Diagnostic::error(code, span, message));
        Type::Error
    };
    let Some(signature) = program.trait_info(&bound.id).and_then(|info| info.method_sigs.get(method)) else {
        return fail("PACO-E0314", format!("trait `{trait_text}` has no method `{method}`"), context);
    };
    if signature.receiver.is_none() {
        let message =
            format!("`{trait_text}::{method}` has no receiver to take a type from: call `Type::{method}(..)`");
        return fail("PACO-E0314", message, context);
    }
    let Some((receiver, rest)) = args.split_first() else {
        return fail("PACO-E0305", format!("`{trait_text}::{method}` takes the value it is called on first"), context);
    };
    let receiver_ty = infer_expr(receiver, program, context, reporter);
    let boxes = program.peel_while(&receiver_ty, &mut |ty| satisfies_bound(ty, &bound, program, context));
    let (receiver_ty, borrow) = match program.see_through(receiver, receiver_ty, boxes) {
        Type::Error => return Type::Error,
        Type::Borrow { mutable, ty } => (*ty, Some(mutable)),
        other => (other, None),
    };
    if let Err(note) = program.unmet(&receiver_ty, &bound, Some(context)) {
        let message = format!("`{}` does not satisfy `{trait_text}`", receiver_ty.name());
        let diagnostic = Diagnostic::error("PACO-E0340", span, message);
        reporter.push(match note {
            Some(note) => diagnostic.with_note(note),
            None => diagnostic,
        });
        return Type::Error;
    }
    let target = program.impl_method(&receiver_ty, &bound, method);
    record_method_call(call, &receiver_ty, method, span, program, context);
    program.record_trait_call(
        call,
        TraitCall {
            trait_id: bound.id.clone(),
            args: bound.args.clone(),
            method: method.to_string(),
            target: target.clone(),
            receiver_is_argument: true,
            inherits: None,
        },
    );
    let inherits =
        matches!(receiver_ty, Type::Generic(_)) || target.is_none() && program.inherits(&receiver_ty, &bound, method);
    if inherits
        && let Some(ty) = infer_default_call(
            call,
            &bound,
            &receiver_ty,
            borrow,
            method,
            rest,
            receiver,
            span,
            program,
            context,
            reporter,
        )
    {
        return ty;
    }
    if let Type::Generic(name) = &receiver_ty {
        let signature = program.bound_signature(name, &bound, method, context);
        let Some(signature) = signature else { return Type::Error };
        return infer_bound_signature_call(
            call, &bound, &signature, name, method, rest, receiver, borrow, span, program, context, reporter,
        );
    }
    let key = target.unwrap_or_else(|| method.to_string());
    match target_type_name(&receiver_ty) {
        Some(type_name) if program.methods.contains_key(&(type_name.clone(), key.clone())) => infer_member_call(
            call,
            receiver,
            &receiver_ty,
            borrow,
            &type_name,
            &key,
            rest,
            span,
            program,
            context,
            reporter,
        ),
        _ => infer_primitive_method(receiver_ty.clone(), method, rest, span, program, context, reporter)
            .unwrap_or_else(|| {
                let message = format!("method `{method}` not found for `{}`", receiver_ty.name());
                reporter.push(Diagnostic::error("PACO-E0314", span, message));
                Type::Error
            }),
    }
}

/// The trait of a `&dyn Trait` receiver behind any number of borrows, and
/// whether the innermost borrow is `&mut`.
fn dyn_receiver(ty: &Type, borrow: Option<bool>) -> Option<(String, bool)> {
    match ty {
        Type::Dyn(name) => Some((name.clone(), borrow.unwrap_or(false))),
        Type::Borrow { mutable, ty } => dyn_receiver(ty, Some(*mutable)),
        _ => None,
    }
}

/// A method call through a vtable: the trait's own signature is the
/// callee's, since the concrete type is known only at run time.
#[allow(clippy::too_many_arguments)]
fn infer_dyn_method_call(
    receiver: &Expr,
    trait_name: &str,
    pointer: &str,
    mutable: bool,
    method: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some(signature) = program.traits.get(trait_name).and_then(|info| info.method_sigs.get(method)).cloned() else {
        for arg in args {
            infer_expr(arg, program, context, reporter);
        }
        reporter.push(Diagnostic::error(
            "PACO-E0314",
            span,
            format!("method `{method}` not found for `dyn {trait_name}`"),
        ));
        return Type::Error;
    };
    if signature.receiver.as_ref().is_some_and(|receiver| receiver.mutable) && !mutable {
        let need = match pointer {
            "&" => format!("a `&mut dyn {trait_name}`"),
            BOX => format!("a `mut` binding of the `Box<dyn {trait_name}>`"),
            shared => format!("a `&mut dyn {trait_name}` or a `Box<dyn {trait_name}>`; `{shared}` shares its value"),
        };
        reporter.push(
            Diagnostic::error("PACO-E0307", span, "mutable method receiver requires a mutable binding")
                .with_note(format!("`{method}` takes `&mut self`, so it needs {need}")),
        );
    }
    if let Some(by) = signature.receiver.as_ref().filter(|by| !by.by_value) {
        program.receivers.borrow_mut().insert(receiver, by.mutable);
    }
    let mut substitutions = HashMap::new();
    check_args(args, signature.params_for(args, program), span, program, context, reporter, &mut substitutions, None);
    substitute_generics(&signature.return_ty, &substitutions)
}

/// `module::function(args)`, or `None` when `ty` names no imported function's module.
/// The type of the constant `ty::name` reads, `None` when there is none.
fn infer_constant_path(
    expr: &Expr,
    ty: &Ty,
    name: &str,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    if !program.const_names.contains(name) {
        return None;
    }
    let imported = |path: &str| program.imported_consts.get(path);
    let module_constant = match ty {
        Ty::Path(path, _) => imported(&format!("{}::{name}", path.join("::"))),
        _ => None,
    };
    let constant = match module_constant {
        Some(constant) => constant,
        None => {
            let target = program.ty_from_ast_omitted(ty, &context.generics, true, &mut Reporter::new());
            let owner = target_type_name(&target)?;
            if let Some(constant) = program.assoc_consts.get(&(owner.clone(), name.to_string())) {
                let path = ConstPath::Own(format!("{owner}::{name}"));
                program.const_paths.borrow_mut().insert(expr, path);
                return Some(constant.ty.clone());
            }
            imported(&format!("{owner}::{name}"))?
        }
    };
    if !constant.is_pub {
        let owner = constant.path.rsplit_once("::").map_or("", |(owner, _)| owner);
        reporter.push(Diagnostic::error("PACO-E0333", span, format!("`{name}` is private in `{owner}`")));
        return Some(Type::Error);
    }
    program.const_paths.borrow_mut().insert(expr, ConstPath::Imported(constant.path.clone()));
    Some(constant.ty.clone())
}

#[allow(clippy::too_many_arguments)]
fn infer_module_function_call(
    call: &Expr,
    ty: &Ty,
    function: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    let Ty::Path(path, _) = ty else { return None };
    let [module] = &path[..] else { return None };
    let qualified_name = format!("{module}::{function}");
    if program.functions.contains_key(&qualified_name) {
        return Some(infer_function_signature_call(call, &qualified_name, &[], args, span, program, context, reporter));
    }
    if program.is_private_import(&qualified_name) {
        reporter.push(Diagnostic::error("PACO-E0333", span, format!("`{function}` is private in `{module}`")));
        return Some(Type::Error);
    }
    None
}

/// Builds a variant of `target_ty` from the call's arguments.
#[allow(clippy::too_many_arguments)]
fn infer_variant_call(
    call: &Expr,
    variant: &VariantInfo,
    target_ty: &Type,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let mut substitutions = HashMap::new();
    if let Some(hint) = named::peek_hint(call, context)
        && !type_has_foreign_generic(&hint, &context.generics)
    {
        unify_type(target_ty, &hint, &mut substitutions);
    }
    let enum_ty = substitute_generics(target_ty, &substitutions);
    check_variant_args(variant, args, &enum_ty, span, program, context, reporter, &mut substitutions);
    let built = substitute_generics(&enum_ty, &substitutions);
    check_built_bounds(&built, span, program, context, reporter);
    built
}

#[allow(clippy::too_many_arguments)]
fn infer_associated_call(
    call: &Expr,
    ty: &Ty,
    function: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if matches!(call, Expr::AssociatedCall { called: false, .. })
        && let Some(constant) = infer_constant_path(call, ty, function, span, program, context, reporter)
    {
        return constant;
    }
    if function == offered::CURSOR {
        let ty = program.ty_from_ast_omitted(ty, &context.generics, true, &mut Reporter::new());
        program.offer(offered::of_type(&ty, program));
        return Type::Error;
    }
    if let Some(result) = infer_module_function_call(call, ty, function, args, span, program, context, reporter) {
        return result;
    }

    if let Some(bound) = program.trait_path(ty, &context.generics, reporter) {
        return infer_trait_path_call(call, bound, function, args, span, program, context, reporter);
    }

    let target_ty = program.ty_from_ast_omitted(ty, &context.generics, true, reporter);
    if let Type::Generic(name) = &target_ty {
        let member = infer_bound_member(call, name, function, false, args, span, program, context, reporter);
        let Some((bound, signature)) = member else { return Type::Error };
        if let Some(default) = program.default_method(&target_ty, &bound, function) {
            return infer_owned_call(call, ty, target_ty, function, default, args, span, program, context, reporter);
        }
        let mut substitutions = call_substitutions(&signature.generics);
        // What the method's `where Self: Bound` is checked against.
        substitutions.insert("Self".to_string(), target_ty.clone());
        let bounds = program.method_bounds(name, &bound, function, context);
        check_bound_args(
            call,
            &signature,
            function,
            args,
            &bounds,
            &mut substitutions,
            span,
            program,
            context,
            reporter,
        );
        return substitute_generics(&signature.return_ty, &substitutions);
    }
    let Some(type_name) = target_type_name(&target_ty) else {
        return Type::Error;
    };

    if let Some(enum_info) = program.enums.get(&type_name)
        && let Some(variant) = enum_info.variants.iter().find(|variant| variant.name == function)
    {
        let target_ty = if matches!(ty, Ty::Path(..)) { fresh_params(target_ty) } else { target_ty };
        return infer_variant_call(call, variant, &target_ty, args, span, program, context, reporter);
    }

    let mut arg_types = || scratch_types(args, program, context);
    let member = program.member(&target_ty, &type_name, function, false, &mut arg_types);
    if let Member::Ambiguous(definers) = &member {
        return report_ambiguous(&type_name, function, definers, args, span, program, context, reporter);
    }
    let (key, trait_call) = match member {
        Member::Found(key, trait_call) => (key, trait_call),
        _ => (function.to_string(), None),
    };
    let declared = (type_name.clone(), key.clone());
    if trait_call.is_none() && matches!(ty, Ty::Generic { .. }) && !program.is_on_instance(&declared, &target_ty) {
        let message = format!("associated function `{function}` not found for `{}`", target_ty.name());
        let diagnostic = Diagnostic::error("PACO-E0314", span, message);
        reporter.push(with_declaring_instance(diagnostic, &type_name, function, program));
        return Type::Error;
    }
    if let Some(trait_call) = trait_call {
        program.record_trait_call(call, trait_call);
    } else if !program.associated.contains_key(&(type_name.clone(), key.clone())) {
        let mut types = None;
        if program.inherited(&target_ty, function, false, context, &mut Vec::new).len() > 1 {
            types = Some(scratch_types(args, program, context));
        }
        let mut types = || types.clone().unwrap_or_default();
        match program.inherited(&target_ty, function, false, context, &mut types).as_slice() {
            [] => {}
            [bound] => {
                if let Some(default) = program.default_method(&target_ty, bound, function) {
                    return infer_owned_call(
                        call, ty, target_ty, function, default, args, span, program, context, reporter,
                    );
                }
            }
            bounds => {
                let traits = Definers::Traits(bounds.iter().map(Bound::text).collect());
                return report_ambiguous(&type_name, function, &traits, args, span, program, context, reporter);
            }
        }
    }
    infer_keyed_call(call, ty, target_ty, function, &type_name, &key, args, span, program, context, reporter)
}

/// `Type::function(args)` where the body is a trait's default one.
#[allow(clippy::too_many_arguments)]
fn infer_owned_call(
    call: &Expr,
    ty: &Ty,
    target_ty: Type,
    function: &str,
    (owner, key, trait_call): (String, String, TraitCall),
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    program.record_trait_call(call, trait_call);
    infer_keyed_call(call, ty, target_ty, function, &owner, &key, args, span, program, context, reporter)
}

/// A call of the function kept under `type_name` and `key`, on `target_ty`.
#[allow(clippy::too_many_arguments)]
fn infer_keyed_call(
    call: &Expr,
    ty: &Ty,
    target_ty: Type,
    function: &str,
    type_name: &str,
    key: &str,
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some(signature) = program.associated.get(&(type_name.to_string(), key.to_string())).cloned() else {
        reporter.push(Diagnostic::error(
            "PACO-E0314",
            span,
            format!("associated function `{function}` not found for `{type_name}`"),
        ));
        return Type::Error;
    };
    if signature.requires_comptime {
        require_comptime(reporter, span, context.in_comptime, &format!("`{type_name}::{function}`"));
    }
    let mut substitutions = call_substitutions(&signature.generics);
    let target_ty = own_omitted_params(ty, target_ty, &mut substitutions);
    substitutions.insert("Self".to_string(), target_ty.clone());
    if let Some(info) = program.structs.get(type_name) {
        // `Matrix<C, R>::new()` binds the type's parameters to those of the
        // function being checked, which may have the same names.
        for (name, arg) in info.generics.iter().zip(nominal_generic_args(&target_ty)) {
            let known = match arg {
                Type::Unknown => false,
                Type::Generic(param) => is_own_param(param),
                _ => true,
            };
            if known {
                substitutions.insert(name.clone(), arg.clone());
            }
        }
    }
    // A nested call whose own type arguments were omitted, such as
    // `Mutex::new(Map::new())`, takes the owner's type arguments from the
    // expected type before its arguments are inferred. The target of `T::get()`
    // is a type parameter, which the call can't infer.
    if !matches!(target_ty, Type::Generic(_))
        && let Some(hint) = named::peek_hint(call, context)
        && !type_has_foreign_generic(&hint, &context.generics)
    {
        unify_type(&target_ty, &hint, &mut substitutions);
        substitutions.insert("Self".to_string(), substitute_generics(&target_ty, &substitutions));
    }
    hint_literal_args(call, args, &signature.return_ty, &mut substitutions, context);
    let callee = format!("{type_name}::{key}");
    named::solve_from_hint(call, &callee, &signature.return_ty, &mut substitutions, program, context);
    let bounds = program.bounds.get(&callee).map_or(&[][..], Vec::as_slice);
    check_args_with_secondary(
        args,
        signature.params_for(args, program),
        span,
        program,
        context,
        reporter,
        &mut substitutions,
        None,
        None,
        bounds,
    );
    check_lending_callbacks(function, &signature, args, &substitutions, program, reporter);
    named::solve_from_hint(call, &callee, &signature.return_ty, &mut substitutions, program, context);
    settle_params(&mut substitutions);
    named::check_const_params(&callee, &substitutions, span, program, reporter);
    record_instantiation(call, &callee, &substitutions, span, program, context);
    record_call_generics(call, &signature.generics, &substitutions, program);
    program.refine_trait_call(call, &substitutions);
    if key != function {
        let target_ty = substitute_generics(&target_ty, &substitutions);
        program.call_targets.borrow_mut().insert(call, target_ty);
    } else if matches!(ty, Ty::Generic { .. }) {
        program.call_targets.borrow_mut().insert(call, target_ty.clone());
    } else if let Some(template) = program.templates.get(&(type_name.to_string(), key.to_string())) {
        // `Cells::size(&cells)`: only the arguments say which `Cells` it is.
        let target = substitute_generics(template, &substitutions);
        if !has_open_part(&target, &context.generics) {
            program.call_targets.borrow_mut().insert(call, target);
        }
    }
    boxes::check_sized(&substitutions, &callee, span, reporter);
    check_bounds(bounds, &substitutions, &callee, span, program, Some(context), reporter);
    let result = substitute_generics(&signature.return_ty, &substitutions);
    named::open_existentials(result, function, span, program, context)
}

/// Untyped literals alone (`id(4)`, `Range::new(1, 4)`) fix none of a call's
/// type parameters, so the type the context expects fixes them first, as for
/// a struct literal: `1..4` passed as a `Range<i32>` makes `T` `i32` before
/// the literals take a type.
fn hint_literal_args(
    call: &Expr,
    args: &[Expr],
    return_ty: &Type,
    substitutions: &mut HashMap<String, Type>,
    context: &FunctionContext<'_>,
) {
    if !args.is_empty()
        && args.iter().all(is_untyped_literal)
        && let Some(hint) = named::peek_hint(call, context)
        && !type_has_foreign_generic(&hint, &context.generics)
    {
        unify_type(return_ty, &hint, substitutions);
    }
}

fn infer_struct_literal(
    expr: &Expr,
    ty: &Ty,
    fields: &[(String, Expr)],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if let Ty::Path(path, _) = ty
        && path.len() > 1
        && program.is_private_import(&path.join("::"))
    {
        reporter.push(Diagnostic::error(
            "PACO-E0333",
            span,
            format!("`{}` is private in `{}`", path[path.len() - 1], path[..path.len() - 1].join("::")),
        ));
        return Type::Error;
    }
    let Some((struct_ty, name, expected_fields)) = literal_target(ty, fields, span, program, context, reporter) else {
        return Type::Error;
    };
    let name = name.as_str();
    let is_struct = matches!(struct_ty, Type::Struct(..));
    let mut substitutions = HashMap::new();
    // The type the context expects fixes what no field value does
    // (`let b: Box2<i64> = Box2 { items: Vec::new() }`).
    if let Some(hint) = named::peek_hint(expr, context)
        && !type_has_foreign_generic(&hint, &context.generics)
    {
        unify_type(&struct_ty, &hint, &mut substitutions);
    }
    let mut provided = HashSet::new();
    let bounds = program.open_type_bounds(&struct_ty);
    let mut conflicts = Vec::new();
    let mut inferred = Vec::new();
    let mut parts = Vec::new();
    for (field_name, value) in fields {
        conflicts.extend(program.solve_projections(&bounds, &mut substitutions, context));
        if !provided.insert(field_name.clone()) {
            reporter.push(Diagnostic::error("PACO-E0311", span, format!("duplicate field `{field_name}`")));
        }
        if is_struct && expected_fields.contains_key(field_name) && !field_is_visible(program, name, field_name) {
            report_private_field(name, field_name, paco_syntax::parse::expr_span(value), reporter);
            infer_expr(value, program, context, reporter);
            continue;
        }
        let Some(expected_ty) = expected_fields.get(field_name) else {
            reporter.push(Diagnostic::error("PACO-E0311", span, format!("unknown field `{field_name}` for `{name}`")));
            infer_expr(value, program, context, reporter);
            continue;
        };
        seed_closure_params(value, Some(expected_ty), context);
        let expected_now = substitute_generics(expected_ty, &substitutions);
        if !type_has_foreign_generic(&expected_now, &context.generics) {
            named::set_hint(value, expected_now.clone(), context);
        }
        let actual_ty = infer_expr(value, program, context, reporter);
        let actual_ty = separate_open_params(actual_ty, program, context);
        let actual_ty = coerce(value, &expected_now, actual_ty, program, context, reporter);
        take_unproved();
        if unify_type(expected_ty, &actual_ty, &mut substitutions) {
            parts.push((expected_ty, actual_ty.clone()));
        } else {
            let unproved = take_unproved();
            let expected_now = substitute_generics(expected_ty, &substitutions);
            reporter.push(unify_mismatch_diagnostic(
                span,
                "",
                &expected_now,
                &actual_ty,
                &substitutions,
                unproved,
                None,
            ));
        }
        // `actual_ty` alone can leave a callee's own generic unresolved
        // (e.g. `items: Vec::new()` against an expected `Vec<Pair<K, V>>`
        // field infers `Vec::new()` as `Vec<T>` in isolation, `T` being
        // `Vec`'s own, unrelated to this struct's `K`/`V`) — re-resolving
        // against `expected_ty` and re-caching, like `check_let` already
        // does for its own value expression, lets the field value's own
        // generic — however deep — pick up `K`/`V` from the field's
        // declared type instead of staying an unrelated bare `Generic`.
        // The field's type is read through what the literal fixed before
        // this value (its hint, earlier fields): the struct's own `T` and
        // `Vec`'s `T` share a name, and unifying with `actual_ty` would
        // rebind the struct's `T` to the callee's.
        let resolved_ty = resolve_against_expected(&expected_now, actual_ty, context);
        if !program.coercions.borrow().contains_key(value) {
            recache(program, value, &resolved_ty);
        }
        inferred.push((value, expected_ty, resolved_ty));
    }
    conflicts.extend(program.solve_projections(&bounds, &mut substitutions, context));
    report_projection_conflict(span, &conflicts, reporter);
    // A field after `value` may have said what its `I::Item` is.
    for (value, expected_ty, ty) in inferred {
        if !program.coercions.borrow().contains_key(value) {
            recache_resolved_arg(value, expected_ty, &ty, program, context, &substitutions);
        }
    }
    check_type_params(&parts, &substitutions, span, reporter);
    let mut missing: Vec<&String> = expected_fields.keys().filter(|field| !provided.contains(*field)).collect();
    missing.sort();
    if program.is_union(&struct_ty) {
        missing.clear();
        if fields.len() != 1 {
            let message = format!("a literal of the union `{name}` names exactly one field, found {}", fields.len());
            reporter.push(Diagnostic::error("PACO-E0311", span, message));
        }
    }
    for field_name in missing {
        reporter.push(Diagnostic::error("PACO-E0311", span, format!("missing field `{field_name}` for `{name}`")));
    }
    let built = substitute_generics(&struct_ty, &substitutions);
    check_built_bounds(&built, span, program, context, reporter);
    built
}

/// The type a literal builds, with its own parameters open, what to call it, and
/// the type of each of its fields; `None` when the error is already reported.
fn literal_target(
    ty: &Ty,
    fields: &[(String, Expr)],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<(Type, String, HashMap<String, Type>)> {
    let variant = match variant_literal_target(ty, span, program, context, reporter) {
        Some(Err(())) => {
            for (_, value) in fields {
                infer_expr(value, program, context, reporter);
            }
            return None;
        }
        Some(Ok(target)) => Some(target),
        None => None,
    };
    if let Some((enum_ty, variant)) = variant {
        let types = variant_field_types(variant, &enum_ty, program, reporter);
        let fields = variant.fields.names().into_iter().map(str::to_string).zip(types).collect();
        Some((enum_ty, variant.name.clone(), fields))
    } else {
        let struct_ty = program.ty_from_ast_omitted(ty, &context.generics, true, reporter);
        let struct_ty = if matches!(ty, Ty::Path(..)) { fresh_params(struct_ty) } else { struct_ty };
        let Type::Struct(name, _) = &struct_ty else {
            reporter.push(Diagnostic::error("PACO-E0311", span, "struct literal target must be a struct type"));
            return None;
        };
        let name = name.clone();
        let fields = instantiated_struct_fields(&struct_ty, program, reporter)?;
        Some((struct_ty, name, fields))
    }
}

/// Checks the arguments a value's fields gave `ty` against its bounds.
fn check_built_bounds(
    ty: &Type,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) {
    let (Type::Struct(key, args) | Type::Enum(key, args)) = ty else { return };
    let (Some(bounds), Some(names)) = (program.type_bounds.get(key), program.type_generics(key)) else { return };
    let known = names.iter().cloned().zip(args.iter().cloned());
    let known = known.filter(|(_, arg)| !type_has_foreign_generic(arg, &context.generics)).collect();
    check_bounds(bounds, &known, key, span, program, Some(context), reporter);
}

/// Reports the first `P::Name` that one argument or field gave another type
/// than the one `P` has.
fn report_projection_conflict(span: Span, conflicts: &[(String, Type, Type)], reporter: &mut Reporter) {
    let Some((name, projected, found)) = conflicts.first() else { return };
    // An enum's own parameter is `I#Enum` while a value of it is built.
    let (param, assoc) = name.split_once("::").unwrap_or((name, ""));
    let param = param.split('#').next().unwrap_or(param);
    reporter.push(
        mismatch_diagnostic(span, "", projected, found)
            .with_note(format!("`{param}::{assoc}` is `{}` here", projected.name())),
    );
}

/// The enum and the variant that a literal `Enum::Variant { .. }` builds, `None`
/// when `ty` names no enum's variant, and an error already reported when it
/// names one that has no named fields or doesn't exist.
fn variant_literal_target<'a>(
    ty: &Ty,
    span: Span,
    program: &'a Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Result<(Type, &'a VariantInfo), ()>> {
    let (Ty::Path(path, _) | Ty::Generic { path, .. }) = ty else { return None };
    let (variant_name, owner) = path.split_last().filter(|(_, owner)| !owner.is_empty())?;
    let owner = ty.with_path(owner.to_vec());
    // Most paths of several segments name a struct in a module, so a prefix that is no type is no error here.
    let enum_ty = program.ty_from_ast_omitted(&owner, &context.generics, true, &mut Reporter::new());
    let Type::Enum(enum_name, _) = &enum_ty else { return None };
    let info = program.enums.get(enum_name)?;
    let Some(variant) = info.variants.iter().find(|variant| variant.name == *variant_name) else {
        let message = format!("variant `{variant_name}` not found for `{enum_name}`");
        reporter.push(Diagnostic::error("PACO-E0314", span, message));
        return Some(Err(()));
    };
    if !matches!(variant.fields, VariantFields::Struct(_)) {
        report_wrong_variant_form(variant, span, reporter);
        return Some(Err(()));
    }
    Some(Ok((fresh_params(enum_ty), variant)))
}

fn infer_field(
    base: &Expr,
    field: &str,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let written_ty = infer_expr(base, program, context, reporter);
    let base_ty = cells::field_base(base, program.see_through_all(base, written_ty.clone()), program);
    if field == offered::CURSOR {
        program.offer(offered::of_value(&written_ty, &base_ty, program, context));
        return Type::Error;
    }
    if *strip_borrows(&base_ty) == Type::Error {
        return Type::Error;
    }
    let Some(fields) = instantiated_struct_fields(&base_ty, program, reporter) else {
        reporter.push(Diagnostic::error("PACO-E0311", span, format!("unknown field `{field}`")));
        return Type::Error;
    };
    if let Some(ty) = fields.get(field) {
        if let Type::Struct(name, _) = &base_ty
            && !field_is_visible(program, name, field)
        {
            report_private_field(name, field, span, reporter);
            return Type::Error;
        }
        if program.is_union(&base_ty) {
            program.note_union_field(base, span, context.in_unsafe, reporter);
        }
        return named::field_type(base, ty.clone(), field, span, program, context);
    }
    fields.get(field).cloned().unwrap_or_else(|| {
        reporter.push(Diagnostic::error("PACO-E0311", span, format!("unknown field `{field}`")));
        Type::Error
    })
}

/// Whether the module being checked may name `field`: a field of its own
/// struct, or a `pub` field of an imported one.
fn field_is_visible(program: &Program, struct_name: &str, field: &str) -> bool {
    program.own_structs.contains(struct_name)
        || program.prelude_types.contains(struct_name)
        || program.pub_fields.get(struct_name).is_some_and(|fields| fields.contains(field))
}

fn report_private_field(struct_name: &str, field: &str, span: Span, reporter: &mut Reporter) {
    let module = struct_name.rsplit_once("::").map_or(struct_name, |(module, _)| module);
    reporter.push(Diagnostic::error("PACO-E0333", span, format!("field `{field}` is private in `{module}`")));
}

/// Why a slice can't be indexed by `range`, whose bounds are `bound`, when the
/// index is `borrowed` or not.
fn range_problem(bound: &Type, range: &Type, borrowed: bool) -> Option<String> {
    match borrowed {
        true if compatible(bound, &Type::Int(IntWidth::I64)) => None,
        true => Some(format!("a slice range must be `Range<i64>`, found {}", range.name())),
        false => Some("a range of a slice must be borrowed: write `&` or `&mut` before it".to_string()),
    }
}

/// The type of `base[index]` on a `[]T`.
fn check_slice_index(
    elem: &Type,
    slice: &Type,
    index_tys: &[Type],
    borrowed: bool,
    span: Span,
    reporter: &mut Reporter,
) -> Type {
    if index_tys.len() != 1 {
        reporter.push(Diagnostic::error(
            "PACO-E0331",
            span,
            format!("`[]T` indexing takes exactly one index, found {}", index_tys.len()),
        ));
        return Type::Error;
    }
    if let Some(bound) = range_bound(&index_tys[0]) {
        let Some(problem) = range_problem(bound, &index_tys[0], borrowed) else { return slice.clone() };
        reporter.push(Diagnostic::error("PACO-E0331", span, problem));
        return Type::Error;
    }
    if !compatible(&index_tys[0], &Type::Int(IntWidth::I64)) {
        reporter.push(Diagnostic::error(
            "PACO-E0331",
            span,
            format!("slice index must be `i64`, found {}", index_tys[0].name()),
        ));
        return Type::Error;
    }
    elem.clone()
}

/// Type-checks `base[index...]`, read through `trait_id` `Index` or assigned
/// through `IndexMut`: a type may satisfy one without the other (a read-only
/// view, or a write-only sink). `[]T`/`&[]T`/`&mut []T` index natively; any
/// other type through its `methods T: Index<Idx>` block, the one whose `Idx`
/// is the index's type (spec §6).
///
/// `borrowed` says that a `&` or `&mut` is written right before the index: only
/// there may a slice be indexed by a range, which gives a `[]T`
/// place that exists only as the view.
#[allow(clippy::too_many_arguments)]
fn infer_index(
    expr: &Expr,
    base: &Expr,
    index: &[Expr],
    trait_id: &str,
    span: Span,
    borrowed: bool,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let base_ty = infer_expr(base, program, context, reporter);
    let boxes = program.peel_while(&base_ty, &mut |ty| !program.index_members(ty, trait_id).is_empty());
    let base_ty = program.see_through(base, base_ty, boxes);
    let receiver_ty = match &base_ty {
        Type::Borrow { ty, .. } => ty.as_ref().clone(),
        other => other.clone(),
    };
    let mut index_tys: Vec<Type> =
        index.iter().map(|index_expr| infer_expr(index_expr, program, context, reporter)).collect();
    if let ([index], [ty @ Type::Never]) = (index, index_tys.as_mut_slice()) {
        let expected = match program.index_members(&receiver_ty, trait_id).as_slice() {
            [only] => only.args.first().cloned(),
            _ => None,
        };
        let expected = expected.unwrap_or(Type::Int(IntWidth::I64));
        *ty = coerce(index, &expected, Type::Never, program, context, reporter);
    }

    if let Some((elem, len)) = receiver_ty.as_array() {
        return arrays::check_index((elem, len), index, &index_tys, borrowed, span, reporter);
    }
    if let Type::Slice(elem) = &receiver_ty {
        return check_slice_index(elem, &receiver_ty, &index_tys, borrowed, span, reporter);
    }
    if receiver_ty == Type::Error {
        return Type::Error;
    }

    let idx_ty = if index_tys.len() == 1 {
        index_tys.into_iter().next().expect("checked len == 1")
    } else {
        Type::Tuple(index_tys)
    };
    let mut candidates = program.index_members(&receiver_ty, trait_id);
    if candidates.len() > 1 {
        candidates.retain(|call| same_type(&call.args[0], &idx_ty, program));
        if candidates.len() != 1 {
            reporter.push(Diagnostic::error(
                "PACO-E0369",
                span,
                format!("`{}` has no single `{trait_id}<{}>`", receiver_ty.name(), idx_ty.name()),
            ));
            return Type::Error;
        }
    }
    let (Some(call), Some(type_name)) = (candidates.pop(), target_type_name(&receiver_ty)) else {
        let (code, what) =
            if trait_id == "Index" { ("PACO-E0332", "indexing") } else { ("PACO-E0355", "index assignment") };
        let name = receiver_ty.name();
        let diagnostic = Diagnostic::error(
            code,
            span,
            format!("`{name}` does not support {what}: it does not satisfy `{trait_id}`"),
        );
        reporter.push(match &receiver_ty {
            Type::Struct(name, _) if name == "Map" && trait_id == "Index" => {
                diagnostic.with_note("a key may be missing, so read it with `map.get(&key)`, which returns an `Option`")
            }
            Type::Struct(name, _) if name == "Map" => diagnostic.with_note("write a key with `map.insert(key, value)`"),
            Type::Struct(..) | Type::Enum(..) => {
                diagnostic.with_note(format!("write a `methods {name}: {trait_id}<{}> {{ .. }}` block", idx_ty.name()))
            }
            _ => diagnostic,
        });
        return Type::Error;
    };
    let key = call.target.clone().unwrap_or_default();
    let Some(signature) = program.methods.get(&(type_name.clone(), key.clone())).cloned() else { return Type::Error };

    let mut substitutions = call_substitutions(&signature.generics);
    substitutions.insert("Self".to_string(), receiver_ty.clone());
    if let Some(expected_receiver) = signature.body_params.first() {
        unify_type(expected_receiver, &receiver_ty, &mut substitutions);
    }
    let matched =
        signature.params.first().is_some_and(|expected_idx| unify_type(expected_idx, &idx_ty, &mut substitutions));
    if !matched {
        let expected = signature.params.first().map(Type::name).unwrap_or_default();
        reporter.push(Diagnostic::error(
            "PACO-E0301",
            span,
            format!("type mismatch: `{type_name}::{}` expects {expected}, found {}", call.method, idx_ty.name()),
        ));
        return Type::Error;
    }
    let callee = format!("{type_name}::{key}");
    if let Some(bounds) = program.bounds.get(&callee) {
        check_bounds(bounds, &substitutions, &callee, span, program, Some(context), reporter);
    }
    program.record_trait_call(expr, call);

    let return_ty = substitute_generics(&signature.return_ty, &substitutions);
    match return_ty {
        Type::Borrow { ty, .. } => *ty,
        other => other,
    }
}

fn operator_trait_name(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "Add",
        BinaryOp::Sub => "Sub",
        BinaryOp::Mul => "Mul",
        BinaryOp::Div => "Div",
        BinaryOp::Rem => "Rem",
        _ => "Ord",
    }
}

/// The trait whose `method` an operator calls.
fn operator_trait(method: &str) -> &'static str {
    match method {
        "add" => "Add",
        "sub" => "Sub",
        "mul" => "Mul",
        "div" => "Div",
        "rem" => "Rem",
        "neg" => "Neg",
        "eq" => "Eq",
        _ => "Ord",
    }
}

fn operator_method_name(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "add",
        BinaryOp::Sub => "sub",
        BinaryOp::Mul => "mul",
        BinaryOp::Div => "div",
        BinaryOp::Rem => "rem",
        other => panic!("`{other:?}` has no operator-overload method name"),
    }
}

fn missing_operator(type_name: &str, method_name: &str, operands: &[Option<&Type>], span: Span) -> Diagnostic {
    let diagnostic = Diagnostic::error(
        "PACO-E0334",
        span,
        format!("`{type_name}` has no `{method_name}` method; this operator requires one"),
    );
    let borrowed_primitive = operands.iter().copied().flatten().any(|ty| {
        matches!(ty, Type::Borrow { .. }) && matches!(strip_borrows(ty), Type::Int(_) | Type::Float(_) | Type::String)
    });
    if borrowed_primitive {
        diagnostic.with_note("read a borrowed operand through its borrow: `*x`")
    } else {
        diagnostic
    }
}

#[allow(clippy::too_many_arguments)]
fn infer_operator_method(
    call: &Expr,
    method_name: &str,
    operand_ty: &Type,
    arg_ty: Option<&Type>,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<Type> {
    let receiver_ty = match operand_ty {
        Type::Borrow { ty, .. } => ty.as_ref(),
        other => other,
    };
    let type_name = target_type_name(receiver_ty)?;
    let trait_id = operator_trait(method_name);
    let key = program.trait_member(receiver_ty, &type_name, trait_id, method_name);
    let signature = key.as_ref().and_then(|key| program.methods.get(&(type_name.clone(), key.clone())));
    let (Some(key), Some(signature)) = (&key, signature.cloned()) else {
        reporter.push(missing_operator(&type_name, method_name, &[Some(operand_ty), arg_ty], span));
        return Some(Type::Error);
    };

    let mut substitutions = call_substitutions(&signature.generics);
    substitutions.insert("Self".to_string(), receiver_ty.clone());
    if let Some(expected_receiver) = signature.body_params.first() {
        unify_type(
            expected_receiver,
            &named::subsume_dyn(expected_receiver, receiver_ty.clone(), program),
            &mut substitutions,
        );
    }

    if let Some(arg_ty) = arg_ty {
        take_unproved();
        let matched = signature.params.first().is_some_and(|expected| match expected {
            Type::Borrow { mutable: false, ty } if !matches!(arg_ty, Type::Borrow { .. }) => {
                unify_type(ty, arg_ty, &mut substitutions)
            }
            expected => unify_type(expected, arg_ty, &mut substitutions),
        });
        if let (false, Some(unproved), Some(expected)) = (matched, take_unproved(), signature.params.first()) {
            let expected_now = substitute_generics(expected, &substitutions);
            reporter.push(unify_mismatch_diagnostic(
                span,
                "",
                &expected_now,
                arg_ty,
                &substitutions,
                Some(unproved),
                None,
            ));
            return Some(Type::Error);
        }
        if !matched {
            if let Some(expected) = signature.params.first() {
                let expected_now = substitute_generics(expected, &substitutions);
                let diagnostic = unify_mismatch_diagnostic(span, "", &expected_now, arg_ty, &substitutions, None, None);
                if diagnostic.code() != "PACO-E0302" {
                    reporter.push(diagnostic);
                    return Some(Type::Error);
                }
            }
            let expected = signature
                .params
                .first()
                .map(|expected| substitute_generics(expected, &substitutions).name())
                .unwrap_or_default();
            reporter.push(Diagnostic::error(
                "PACO-E0301",
                span,
                format!("type mismatch: `{type_name}::{method_name}` expects {expected}, found {}", arg_ty.name()),
            ));
            return Some(Type::Error);
        }
    }

    if key != method_name {
        program.record_trait_call(
            call,
            TraitCall {
                trait_id: trait_id.to_string(),
                args: Vec::new(),
                method: method_name.to_string(),
                target: Some(key.clone()),
                receiver_is_argument: false,
                inherits: None,
            },
        );
    }
    let callee = format!("{type_name}::{key}");
    record_instantiation(call, &callee, &substitutions, span, program, context);
    record_call_generics(call, &signature.generics, &substitutions, program);
    if let Some(bounds) = program.bounds.get(&callee) {
        let mut bound_errors = Reporter::new();
        check_bounds(bounds, &substitutions, &callee, span, program, Some(context), &mut bound_errors);
        if bound_errors.has_errors() {
            for diagnostic in bound_errors.diagnostics() {
                reporter.push(diagnostic.clone());
            }
            return Some(Type::Error);
        }
    }
    Some(substitute_generics(&signature.return_ty, &substitutions))
}

/// Reports a function that has the name of another function or of a constant
/// of the module: a use of the name could only mean one of them. `declare_const`
/// reports two constants.
fn check_repeated_names(module: &Module, reporter: &mut Reporter) {
    let mut seen: HashMap<&str, (&str, Span)> = HashMap::new();
    let names = module.items.iter().filter_map(|item| match item {
        Item::Fn(function) => Some((function.name.as_str(), "function", function.span)),
        Item::Const(decl) => Some((decl.name.as_str(), "constant", decl.span)),
        _ => None,
    });
    for (name, kind, span) in names {
        let Some((first_kind, first)) = seen.get(name) else {
            seen.insert(name, (kind, span));
            continue;
        };
        if (*first_kind, kind) == ("constant", "constant") {
            continue;
        }
        let message = if *first_kind == kind {
            format!("duplicate {kind} `{name}`")
        } else {
            format!("duplicate name `{name}`: it is already a {first_kind}")
        };
        reporter.push(
            Diagnostic::error("PACO-E0317", span, message).with_secondary(*first, "the first one is declared here"),
        );
    }
}

/// Reports a type parameter with the name of a type of the module, which would
/// hide that type in part of the declaration.
fn check_type_parameter_names(module: &Module, reporter: &mut Reporter) {
    let types: HashMap<&str, Span> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(decl) => Some((decl.name.as_str(), decl.span)),
            Item::Enum(decl) => Some((decl.name.as_str(), decl.span)),
            _ => None,
        })
        .collect();
    if types.is_empty() {
        return;
    }
    let methods = |methods: &'_ [FnDecl]| -> Vec<ast::GenericParam> {
        methods.iter().flat_map(|method| method.generics.iter().cloned()).collect()
    };
    let generics = module.items.iter().flat_map(|item| match item {
        Item::Fn(function) => function.generics.clone(),
        Item::Struct(decl) => [decl.generics.clone(), methods(&decl.methods)].concat(),
        Item::Enum(decl) => [decl.generics.clone(), methods(&decl.methods)].concat(),
        Item::Methods(block) => [block.generics.clone(), methods(&block.methods)].concat(),
        Item::Trait(decl) => {
            decl.generics.iter().chain(decl.methods.iter().flat_map(|method| &method.generics)).cloned().collect()
        }
        Item::Use(_) | Item::Const(_) | Item::Extern(_) => Vec::new(),
    });
    for param in generics.filter(|param| !matches!(param.kind, ast::GenericParamKind::Lifetime)) {
        if let Some(declared) = types.get(param.name.as_str()) {
            let message = format!("type parameter `{}` has the name of a type of this module", param.name);
            reporter.push(
                Diagnostic::error("PACO-E0317", param.span, message)
                    .with_secondary(*declared, "the type is declared here")
                    .with_note("give the parameter another name"),
            );
        }
    }
}

/// The type of the variable `name`, which `target` assigns to.
fn infer_assigned_name(
    target: &Expr,
    name: &str,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some(binding) = lookup(program, &context.scopes, target) else {
        let kind = program.kind_of_name(name);
        let message = format!("cannot assign to `{name}`: it is {kind}, not a variable");
        reporter.push(Diagnostic::error("PACO-E0307", expr_span(target), message));
        return Type::Error;
    };
    if !binding.mutable {
        let diagnostic = Diagnostic::error("PACO-E0307", span, format!("cannot assign to immutable binding `{name}`"));
        reporter.push(immutable_place(diagnostic, target, program, context));
    }
    binding.ty
}

fn infer_assign(
    target: &Expr,
    value: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    program.note_written(target);
    let target_ty = match target {
        Expr::Ident(name, _) => infer_assigned_name(target, name, span, program, context, reporter),
        Expr::Field { base, field, .. } => {
            let field_ty = infer_field(base, field, expr_span(target), program, context, reporter);
            if !is_assignable_field_base(base, program, context) {
                let message = "cannot assign through immutable binding or shared borrow";
                let diagnostic = Diagnostic::error("PACO-E0307", span, message);
                reporter.push(immutable_place(diagnostic, target, program, context));
            }
            field_ty
        }
        Expr::Index { base, index, .. } => {
            let index_ty = infer_index(target, base, index, "IndexMut", span, false, program, context, reporter);
            if !is_assignable_field_base(base, program, context) {
                let message = "cannot assign through immutable binding or shared borrow";
                let diagnostic = Diagnostic::error("PACO-E0307", span, message);
                reporter.push(immutable_place(diagnostic, target, program, context));
            }
            // `infer_index` is called directly here rather than through
            // `infer_expr` (an assignment target isn't an ordinary
            // sub-expression), so it misses `infer_expr`'s own caching of
            // the node's type -- which paco-mir's
            // lowering needs for this same `Expr::Index` node when the
            // receiver isn't a native slice. Cache it the same way.
            program.types.borrow_mut().insert(target, index_ty.clone());
            let base_ty = program.types.borrow().get(base.as_ref()).cloned();
            if matches!(index_ty, Type::Slice(_)) && !base_ty.is_some_and(|ty| is_slice_or_view(&ty)) {
                reporter.push(replaces_view(span, "use a method that takes the new element, such as `Vec::set`"));
                return Type::Unit;
            }
            index_ty
        }
        Expr::Unary { op: UnaryOp::Deref, expr: pointer, .. } => {
            let pointee = match infer_expr(pointer, program, context, reporter) {
                Type::Borrow { mutable: true, ty } if matches!(*ty, Type::Slice(_)) => {
                    reporter.push(replaces_view(span, "assign to the owner instead"));
                    Type::Error
                }
                Type::Borrow { mutable: true, ty } => *ty,
                Type::RawPointer { mutable: true, ty } => {
                    require_unsafe(program, reporter, span, context.in_unsafe, "dereferencing a raw pointer");
                    *ty
                }
                Type::Error | Type::Unknown => Type::Error,
                ty if program.boxed(&ty).is_some() => {
                    if !is_mutable_place(pointer, program, context) {
                        reporter.push(Diagnostic::error(
                            "PACO-E0307",
                            span,
                            "cannot assign through immutable binding or shared borrow",
                        ));
                    }
                    program.boxed(&ty).cloned().unwrap_or(Type::Error)
                }
                Type::Struct(name, args) if dyn_owner(&Type::Struct(name.clone(), args.clone())).is_some() => {
                    reporter.push(boxes::unsized_dyn(&args[0].name()["dyn ".len()..], span));
                    Type::Error
                }
                other => {
                    reporter.push(Diagnostic::error(
                        "PACO-E0307",
                        span,
                        format!("cannot assign through {}: it is not a `&mut` borrow or `*mut` pointer", other.name()),
                    ));
                    Type::Error
                }
            };
            program.types.borrow_mut().insert(target, pointee.clone());
            pointee
        }
        _ => unsupported_expr(
            "assignment targets other than identifiers, fields, indexing, or dereferences",
            span,
            reporter,
        ),
    };
    // The assigned value is typed from the place it goes to (`x = 1`).
    named::set_hint(value, target_ty.clone(), context);
    let value_ty = infer_expr(value, program, context, reporter);
    let value_ty = coerce(value, &target_ty, value_ty, program, context, reporter);
    // Either side decides what an open `let` left out of the other
    // (`let mut x = None; x = Some(1);`, `let rows = Vec::new(); self.rows = rows;`).
    let mut names = Vec::new();
    unbound_generics(&target_ty, &context.generics, program, &mut names);
    unbound_generics(&value_ty, &context.generics, program, &mut names);
    let decided =
        names.iter().any(|name| is_open_var(name)) && unify_in_body(&target_ty, &value_ty, &mut HashMap::new());
    if let Some(diagnostic) = named::outlives(target, &value_ty, span, program, context) {
        reporter.push(diagnostic);
    } else if !decided && !named::decays_to(&value_ty, &target_ty) {
        if let Some((axis, name)) = named::dyn_escape(&target_ty, &value_ty, program) {
            let diagnostic = named::escape_diagnostic(span, axis, &name, "assigned to a `Dyn` place");
            reporter.push(named::escape_fixes(diagnostic, Some(value), axis, &name, None, program));
        } else {
            reporter.push(mismatch_diagnostic(span, "", &target_ty, &value_ty));
        }
    }
    Type::Unit
}

/// The types of two operands, where one that never gives a value has the type
/// that the other needs. `None` when neither gives one.
fn never_operands(
    (left, left_ty): (&Expr, Type),
    (right, right_ty): (&Expr, Type),
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Option<(Type, Type)> {
    match (left_ty, right_ty) {
        (Type::Never, Type::Never) => None,
        (Type::Never, ty) => Some((coerce(left, &ty, Type::Never, program, context, reporter), ty)),
        (ty, Type::Never) => {
            let given = coerce(right, &ty, Type::Never, program, context, reporter);
            Some((ty, given))
        }
        types => Some(types),
    }
}

#[allow(clippy::too_many_arguments)]
fn infer_binary(
    call: &Expr,
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let (left_ty, right_ty) = infer_operands(call, op, left, right, program, context, reporter);
    let types = never_operands((left, left_ty), (right, right_ty), program, context, reporter);
    let Some((left_ty, right_ty)) = types else { return Type::Never };
    // An operand that already failed to type-check (e.g. an unresolved
    // identifier) must not cascade into a second, misleading diagnostic here
    // — `compatible` treats `Error`/`Unknown` as a wildcard, but the arms
    // below need an exact `Type::Int(_)` match (to require equal widths),
    // which doesn't tolerate `Error` the way the old single-width check did.
    if matches!(&left_ty, Type::Error | Type::Unknown) || matches!(&right_ty, Type::Error | Type::Unknown) {
        return Type::Error;
    }
    match op {
        BinaryOp::Add if is_text(&left_ty) && is_text(&right_ty) => Type::String,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
            if let (Type::Float(width), Type::Float(_)) = (&left_ty, &right_ty)
                && left_ty == right_ty
                && !width.has_arithmetic()
            {
                reporter.push(fp8_arithmetic_diagnostic(span, *width));
                Type::Error
            } else if (matches!(&left_ty, Type::Int(_) | Type::Float(_)) && compatible(&left_ty, &right_ty))
                || (matches!(&left_ty, Type::Generic(_))
                    && left_ty == right_ty
                    && satisfies(&left_ty, operator_trait_name(op), program, Some(context)))
            {
                left_ty
            } else if matches!(&left_ty, Type::Int(_) | Type::Float(_))
                && matches!(&right_ty, Type::Int(_) | Type::Float(_))
            {
                reporter.push(Diagnostic::error(
                    "PACO-E0301",
                    span,
                    format!(
                        "type mismatch: expected compatible numeric types, found {} and {}; convert explicitly with `as`",
                        left_ty.name(),
                        right_ty.name()
                    ),
                ));
                Type::Error
            } else if op == BinaryOp::Add && is_text(&left_ty) {
                reporter.push(
                    Diagnostic::error(
                        "PACO-E0301",
                        span,
                        format!(
                            "type mismatch: `+` joins two strings, found {} and {}",
                            left_ty.name(),
                            right_ty.name()
                        ),
                    )
                    .with_note("convert the right operand first: `x.to_string()`"),
                );
                Type::Error
            } else if let Some(result) = {
                let before = reporter.diagnostics().len();
                let result = infer_operator_method(
                    call,
                    operator_method_name(op),
                    &left_ty,
                    Some(&right_ty),
                    span,
                    program,
                    context,
                    reporter,
                );
                if let Some(diagnostic) =
                    reporter.diagnostics_mut()[before..].iter_mut().find(|diagnostic| diagnostic.code() == "PACO-E0342")
                {
                    *diagnostic = named::operator_fixes(
                        diagnostic.clone(),
                        left,
                        right,
                        &left_ty,
                        operator_method_name(op),
                        span,
                        program,
                        context,
                    );
                }
                result
            } {
                result
            } else {
                reporter.push(Diagnostic::error(
                    "PACO-E0301",
                    span,
                    format!(
                        "type mismatch: expected compatible numeric types, found {} and {}",
                        left_ty.name(),
                        right_ty.name()
                    ),
                ));
                Type::Error
            }
        }
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => infer_bitwise(op, left_ty, right_ty, span, reporter),
        BinaryOp::Shl | BinaryOp::Shr => infer_shift(op, left_ty, right_ty, span, reporter),
        BinaryOp::Eq | BinaryOp::Ne => infer_equality(call, left_ty, right_ty, span, program, context, reporter),
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            infer_ordering(call, left_ty, right_ty, span, program, context, reporter)
        }
        BinaryOp::And | BinaryOp::Or => infer_logical(left_ty, right_ty, span, reporter),
    }
}

/// Whether `expr` may be a value of a generic type that says nothing about the
/// type arguments: `None`, `Option::None`, `Vec::new()`, or a borrow or a tuple
/// that holds one.
fn is_empty_value(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(name, _) => name.starts_with(char::is_uppercase),
        Expr::AssociatedCall { ty: Ty::Path(..), args, .. } => args.is_empty(),
        Expr::Borrow { expr, .. } => is_empty_value(expr),
        Expr::Tuple(items, _) => items.iter().any(is_empty_value),
        Expr::Array(items, _) => items.iter().all(is_empty_value),
        _ => false,
    }
}

/// Whether `expr` is a numeric literal, or arithmetic over them, and so has
/// no type of its own until its context gives it one.
fn is_untyped_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(Literal::Int(_) | Literal::Float(_), _) => true,
        Expr::Unary { op: UnaryOp::Neg, expr, .. } => is_untyped_literal(expr),
        Expr::Array(items, _) => !items.is_empty() && items.iter().all(is_untyped_literal),
        Expr::ArrayRepeat { value, .. } => is_untyped_literal(value),
        Expr::Binary { op, left, right, .. } => {
            matches!(
                op,
                BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::BitAnd
                    | BinaryOp::BitOr
                    | BinaryOp::BitXor
            ) && is_untyped_literal(left)
                && is_untyped_literal(right)
        }
        _ => false,
    }
}

/// Infers a binary operator's operands. The operands of an arithmetic,
/// bitwise or comparison operator share a type, so an untyped literal on one
/// side takes the type of the other (`x + 1` with `x: i32`); when both are
/// untyped, they take the type the whole expression is expected to have. A
/// shift's result has its left operand's type, and its right operand is
/// independent.
fn infer_operands(
    call: &Expr,
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> (Type, Type) {
    let numeric = |ty: Type| matches!(ty, Type::Int(_) | Type::Float(_)).then_some(ty);
    let hint = |expr: &Expr, ty: Option<Type>, context: &mut FunctionContext<'_>| {
        if let Some(ty) = ty {
            named::set_hint(expr, ty, context);
        }
    };
    let expected = named::peek_hint(call, context).and_then(numeric);
    match op {
        BinaryOp::Shl | BinaryOp::Shr => hint(left, expected, context),
        BinaryOp::And | BinaryOp::Or => {}
        _ => {
            let result_is_operand =
                !matches!(op, BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge);
            let expected = expected.filter(|_| result_is_operand);
            let (left_untyped, right_untyped) = (is_untyped_literal(left), is_untyped_literal(right));
            if left_untyped && !right_untyped {
                let right_ty = infer_expr(right, program, context, reporter);
                hint(left, numeric(right_ty.clone()).or(expected), context);
                let left_ty = infer_expr(left, program, context, reporter);
                return (left_ty, right_ty);
            }
            if left_untyped {
                hint(left, expected.clone(), context);
            }
            let left_ty = infer_expr(left, program, context, reporter);
            if right_untyped {
                hint(right, numeric(left_ty.clone()).or(expected), context);
            }
            if result_is_operand || !matches!(left_ty, Type::Struct(..) | Type::Enum(..)) {
                return (left_ty, infer_expr(right, program, context, reporter));
            }
            if !type_has_foreign_generic(&left_ty, &context.generics) {
                hint(right, Some(left_ty.clone()), context);
            }
            let right_ty = infer_expr(right, program, context, reporter);
            let left_ty = settle_operand(left, left_ty, &right_ty, program, context, reporter);
            let right_ty = settle_operand(right, right_ty, &left_ty, program, context, reporter);
            return (left_ty, right_ty);
        }
    }
    (infer_expr(left, program, context, reporter), infer_expr(right, program, context, reporter))
}

/// The type of a compared operand that says only part of it, like
/// `Option::None` or `Result::Ok(1)`, completed from the other operand's.
fn settle_operand(
    operand: &Expr,
    ty: Type,
    other: &Type,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if !type_has_foreign_generic(&ty, &context.generics) || !unify_in_body(other, &ty, &mut HashMap::new()) {
        return ty;
    }
    let settled = resolve_against_expected(other, ty, context);
    if !type_has_foreign_generic(&settled, &context.generics) {
        // Inferred again so that what is inside it, such as the `None` of
        // `Some(None)`, is typed too. Its errors are already reported.
        named::set_hint(operand, settled.clone(), context);
        infer_expr(operand, program, context, &mut Reporter::new());
        recache(program, operand, &settled);
        return settled;
    }
    let mut unknown = Vec::new();
    foreign_generics(&settled, &context.generics, &mut unknown);
    // An open `let` is solved, or reported, once the whole function is read.
    if unknown.iter().any(|name| is_open_var(name)) {
        return settled;
    }
    let blanks = unknown.into_iter().map(|name| (name, Type::Generic("_".to_string()))).collect();
    reporter.push(Diagnostic::error(
        "PACO-E0360",
        paco_syntax::parse::expr_span(operand),
        format!(
            "cannot infer the type of this operand (`{}`); bind it with a type annotation first",
            substitute_generics(&settled, &blanks).name()
        ),
    ));
    Type::Error
}

fn infer_bitwise(op: BinaryOp, left_ty: Type, right_ty: Type, span: Span, reporter: &mut Reporter) -> Type {
    if matches!(&left_ty, Type::Int(_)) && left_ty == right_ty {
        left_ty
    } else {
        reporter.push(Diagnostic::error(
            "PACO-E0301",
            span,
            format!(
                "type mismatch: `{}` requires two operands of the same integer type, found {} and {}",
                bitwise_symbol(op),
                left_ty.name(),
                right_ty.name()
            ),
        ));
        Type::Error
    }
}

fn infer_shift(op: BinaryOp, left_ty: Type, right_ty: Type, span: Span, reporter: &mut Reporter) -> Type {
    if matches!(&left_ty, Type::Int(_)) && matches!(&right_ty, Type::Int(_)) {
        left_ty
    } else {
        reporter.push(Diagnostic::error(
            "PACO-E0301",
            span,
            format!(
                "type mismatch: `{}` requires integer operands, found {} and {}",
                bitwise_symbol(op),
                left_ty.name(),
                right_ty.name()
            ),
        ));
        Type::Error
    }
}

/// `==`/`!=`: a struct or enum compares through its `eq` method (`!=`
/// negates it), as `<` orders through `cmp`; anything else compares two
/// values of compatible types natively.
fn infer_equality(
    call: &Expr,
    left_ty: Type,
    right_ty: Type,
    span: Span,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if matches!(&left_ty, Type::Struct(..) | Type::Enum(..) | Type::Array(..)) {
        return match infer_operator_method(call, "eq", &left_ty, Some(&right_ty), span, program, context, reporter) {
            Some(Type::Bool) => Type::Bool,
            Some(Type::Error) | None => Type::Error,
            Some(other) => {
                reporter.push(Diagnostic::error(
                    "PACO-E0301",
                    span,
                    format!("type mismatch: `eq` must return bool to compare values, found {}", other.name()),
                ));
                Type::Error
            }
        };
    }
    if matches!(&left_ty, Type::Tuple(_)) && compatible(&left_ty, &right_ty) {
        let Err(note) = program.unmet(&left_ty, &Bound::plain("Eq"), Some(context)) else { return Type::Bool };
        let message = format!("`{}` cannot be compared: it does not satisfy `Eq`", left_ty.name());
        let diagnostic = Diagnostic::error("PACO-E0334", span, message);
        reporter.push(match note {
            Some(note) => diagnostic.with_note(note),
            None => diagnostic,
        });
        return Type::Error;
    }
    let is_borrow = |ty: &Type| matches!(ty, Type::Borrow { .. });
    let borrowed = is_borrow(&left_ty) || is_borrow(&right_ty);
    // Two borrows of a primitive compare the values they point at.
    let both_borrow_primitives = is_borrow(&left_ty)
        && is_borrow(&right_ty)
        && matches!(
            strip_borrows(&left_ty),
            Type::Int(_) | Type::Float(_) | Type::Bool | Type::Char | Type::String | Type::Unknown | Type::Error
        )
        && compatible(strip_borrows(&left_ty), strip_borrows(&right_ty));
    let both_text = is_text(&left_ty) && is_text(&right_ty);
    if both_borrow_primitives || both_text || !borrowed && compatible(&left_ty, &right_ty) {
        return Type::Bool;
    }
    if left_ty == Type::Error || right_ty == Type::Error {
        return Type::Error;
    }
    let diagnostic = Diagnostic::error(
        "PACO-E0301",
        span,
        format!("type mismatch: cannot compare {} and {}", left_ty.name(), right_ty.name()),
    );
    reporter.push(if borrowed && compatible(strip_borrows(&left_ty), strip_borrows(&right_ty)) {
        diagnostic.with_note("compare the values, not the borrows: `*x`")
    } else {
        diagnostic
    });
    Type::Error
}

fn infer_ordering(
    call: &Expr,
    left_ty: Type,
    right_ty: Type,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if let Type::Float(width) = &left_ty
        && !width.has_arithmetic()
        && left_ty == right_ty
    {
        reporter.push(fp8_arithmetic_diagnostic(span, *width));
        Type::Error
    } else if is_text(&left_ty) && is_text(&right_ty)
        || (matches!(&left_ty, Type::Int(_) | Type::Char | Type::Float(_) | Type::Bool)
            && compatible(&left_ty, &right_ty))
        || (matches!(&left_ty, Type::Generic(_) | Type::Tuple(_))
            && compatible(&left_ty, &right_ty)
            && satisfies(&left_ty, "Ord", program, Some(context)))
    {
        Type::Bool
    } else if matches!(&left_ty, Type::Struct(..) | Type::Enum(..) | Type::Array(..)) {
        match infer_operator_method(call, "cmp", &left_ty, Some(&right_ty), span, program, context, reporter) {
            Some(Type::Int(IntWidth::I64)) => Type::Bool,
            Some(Type::Error) | None => Type::Error,
            Some(other) => {
                reporter.push(Diagnostic::error(
                    "PACO-E0301",
                    span,
                    format!("type mismatch: `cmp` must return i64 to order values, found {}", other.name()),
                ));
                Type::Error
            }
        }
    } else {
        reporter.push(Diagnostic::error(
            "PACO-E0301",
            span,
            format!(
                "type mismatch: expected compatible numeric types, found {} and {}",
                left_ty.name(),
                right_ty.name()
            ),
        ));
        Type::Error
    }
}

fn infer_logical(left_ty: Type, right_ty: Type, span: Span, reporter: &mut Reporter) -> Type {
    if compatible(&left_ty, &Type::Bool) && compatible(&right_ty, &Type::Bool) {
        Type::Bool
    } else {
        reporter.push(Diagnostic::error(
            "PACO-E0301",
            span,
            format!("type mismatch: expected bool and bool, found {} and {}", left_ty.name(), right_ty.name()),
        ));
        Type::Error
    }
}

fn bitwise_symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::Shl => "<<",
        _ => ">>",
    }
}

/// The method-table name of `[]T`, whose methods a `methods<T> []T` block
/// declares.
pub const SLICE_TYPE_NAME: &str = "[]";
/// The name the methods of `[T; N]` are registered under.
pub const ARRAY_TYPE_NAME: &str = "[T; N]";

/// Splits an explicit overflow method name such as `wrapping_add` into its
/// family (`wrapping`, `saturating`, `checked`, `overflowing`) and operation.
pub fn int_overflow_method(method: &str) -> Option<(&str, &str)> {
    let (family, operation) = method.split_once('_')?;
    let known = match family {
        "wrapping" | "checked" | "overflowing" => {
            is_shift(operation) || matches!(operation, "add" | "sub" | "mul" | "div" | "rem" | "neg")
        }
        // What overflows in a shift is the amount, so there is no bound to
        // clamp the result to.
        "saturating" => matches!(operation, "add" | "sub" | "mul" | "div" | "rem" | "neg"),
        _ => false,
    };
    known.then_some((family, operation))
}

fn is_shift(operation: &str) -> bool {
    matches!(operation, "shl" | "shr")
}

/// Operand count after the receiver of each float math method.
pub fn float_intrinsic_arity(method: &str) -> Option<usize> {
    match method {
        "sqrt" | "exp" | "ln" | "sin" | "cos" | "tanh" | "abs" => Some(0),
        "powf" | "min" | "max" => Some(1),
        _ => None,
    }
}

fn fp8_arithmetic_diagnostic(span: Span, width: FloatWidth) -> Diagnostic {
    Diagnostic::error(
        "PACO-E0339",
        span,
        format!("`{}` is a storage-only format with no arithmetic or ordering; convert with `as` first", width.name()),
    )
}

fn infer_unary(
    call: &Expr,
    op: UnaryOp,
    expr: &Expr,
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    if matches!(op, UnaryOp::Neg) {
        let hint = named::peek_hint(call, context);
        // `-128` is the one `i8` literal whose magnitude does not fit, so the
        // sign and the digits are checked as one value.
        if let Expr::Literal(Literal::Int(value), _) = expr {
            let width = match hint {
                Some(Type::Int(width)) if width.is_signed() => width,
                _ => IntWidth::I64,
            };
            check_int_literal_range(-*value, width, span, reporter);
            program.types.borrow_mut().insert(expr, Type::Int(width));
            return Type::Int(width);
        }
        match hint {
            Some(hint @ Type::Int(width)) if width.is_signed() => named::set_hint(expr, hint, context),
            Some(hint @ Type::Float(_)) => named::set_hint(expr, hint, context),
            _ => {}
        }
    }
    let ty = match op {
        UnaryOp::Not => infer_condition(expr, program, context, reporter),
        _ => infer_expr(expr, program, context, reporter),
    };
    match op {
        _ if ty == Type::Never => Type::Never,
        UnaryOp::Not if compatible(&ty, &Type::Bool) => Type::Bool,
        // Cascade-safe: an operand that already failed to type-check must
        // not trigger a second, misleading diagnostic here (see the same
        // guard in `infer_binary`).
        _ if matches!(&ty, Type::Error | Type::Unknown) => Type::Error,
        UnaryOp::Neg if matches!(&ty, Type::Int(width) if width.is_signed()) => ty,
        UnaryOp::Neg if matches!(&ty, Type::Float(width) if width.has_arithmetic()) => ty,
        UnaryOp::Neg if matches!(&ty, Type::Generic(_)) && satisfies(&ty, "Neg", program, Some(context)) => ty,
        UnaryOp::Neg if matches!(&ty, Type::Struct(..) | Type::Enum(..)) => {
            infer_operator_method(call, "neg", &ty, None, span, program, context, reporter)
                .expect("Struct/Enum receiver always resolves via target_type_name")
        }
        UnaryOp::Not => {
            reporter.push(Diagnostic::error(
                "PACO-E0301",
                span,
                format!("type mismatch: expected bool, found {}", ty.name()),
            ));
            Type::Error
        }
        UnaryOp::Neg => {
            reporter.push(Diagnostic::error(
                "PACO-E0301",
                span,
                format!("type mismatch: expected numeric, found {}", ty.name()),
            ));
            Type::Error
        }
        UnaryOp::BitNot if matches!(&ty, Type::Int(_)) => ty,
        UnaryOp::BitNot => {
            reporter.push(Diagnostic::error(
                "PACO-E0301",
                span,
                format!("type mismatch: `~` requires an integer operand, found {}", ty.name()),
            ));
            Type::Error
        }
        UnaryOp::Deref => match ty {
            Type::RawPointer { ty: pointee, .. } => {
                require_unsafe(program, reporter, span, context.in_unsafe, "dereferencing a raw pointer");
                *pointee
            }
            Type::Borrow { ty: pointee, .. } => *pointee,
            ty if program.boxed(&ty).is_some() => program.boxed(&ty).cloned().unwrap_or(Type::Error),
            ty if dyn_owner(&ty).is_some() => {
                let name = dyn_owner(&ty).map_or("", |(_, name)| name);
                reporter.push(boxes::unsized_dyn(name, span));
                Type::Error
            }
            _ => {
                reporter.push(Diagnostic::error(
                    "PACO-E0301",
                    span,
                    format!("type mismatch: expected a borrow or raw pointer, found {}", ty.name()),
                ));
                Type::Error
            }
        },
    }
}

impl FunctionSig {
    /// `params`, noting whose they are for `check_arg_names`.
    fn params_for(&self, args: &[Expr], program: &Program) -> &[Type] {
        if let Some(first) = args.first() {
            program.param_names.borrow_mut().insert(first, Rc::clone(&self.written.names));
        }
        &self.params
    }
}

fn written(params: &[ast::Param], return_ty: Option<&Ty>) -> Spelling {
    let receiver = usize::from(params.first().and_then(receiver_from_param).is_some());
    let name = |param: &ast::Param| match &param.pattern {
        Pat::Ident(name, _) => name.clone(),
        _ => "_".to_string(),
    };
    Spelling { names: params[receiver..].iter().map(name).collect(), lifetimes: Lifetimes::of(params, return_ty) }
}

/// Reports each named argument whose name is not its parameter's
/// (`PACO-E0384`). `reported` counts the diagnostics from before the call was
/// checked: one that failed may not have reached its parameters.
fn check_arg_names(call: &Expr, reported: usize, program: &Program, reporter: &mut Reporter) {
    let (Expr::Call { args, names, .. }
    | Expr::MethodCall { args, names, .. }
    | Expr::AssociatedCall { args, names, .. }) = call
    else {
        return;
    };
    if names.is_empty() {
        return;
    }
    // `Trait::method(value, args..)` checks the arguments after the receiver.
    let noted = program.param_names.borrow();
    let found = (0..2).find_map(|first| Some((first, noted.get(args.get(first)?)?)));
    let failed = reporter.diagnostics()[reported..].iter().any(|diagnostic| diagnostic.severity() == Severity::Error);
    for ast::ArgName { index, name, span } in names {
        let (message, note) = match found {
            Some((first, params)) if !params.is_empty() => {
                let expected = index.checked_sub(first).map(|index| params.get(index));
                match expected {
                    Some(Some(expected)) if expected == name => continue,
                    Some(None) => continue, // `PACO-E0305` counts the arguments.
                    Some(Some(expected)) => (
                        format!("this argument is for the parameter `{expected}`, not `{name}`"),
                        "arguments go in the order of the parameters; a name does not move one",
                    ),
                    None => (format!("the value a method is called on has no name, found `{name}`"), "remove the name"),
                }
            }
            _ if failed => continue,
            _ => (
                format!("this call has no parameter named `{name}`"),
                "built-in functions, enum variants and function values take their arguments by position only",
            ),
        };
        reporter.push(Diagnostic::error("PACO-E0384", *span, message).with_note(note));
    }
}

#[allow(clippy::too_many_arguments)]
fn check_args(
    args: &[Expr],
    expected: &[Type],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
    substitutions: &mut HashMap<String, Type>,
    callee: Option<(&str, &[String])>,
) {
    check_args_with_secondary(args, expected, span, program, context, reporter, substitutions, callee, None, &[]);
}

#[allow(clippy::too_many_arguments)]
fn check_args_with_secondary(
    args: &[Expr],
    expected: &[Type],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
    substitutions: &mut HashMap<String, Type>,
    callee: Option<(&str, &[String])>,
    secondary: Option<Span>,
    bounds: &[(String, Vec<Bound>)],
) {
    let callee = callee.map(|(name, generics)| (span, name, generics));
    if args.len() != expected.len() {
        let noun = if expected.len() == 1 { "argument" } else { "arguments" };
        let diagnostic =
            Diagnostic::error("PACO-E0305", span, format!("expected {} {noun}, found {}", expected.len(), args.len()));
        reporter.push(match secondary {
            Some(declaration) => diagnostic.with_secondary(declaration, "declared here"),
            None => diagnostic,
        });
    }
    let (closures, mut others): (Vec<_>, Vec<_>) =
        args.iter().zip(expected).partition(|(arg, _)| matches!(arg, Expr::Closure { .. }));
    // What needs its type from the context goes last, so a generic parameter
    // (`max(x, 0)`, `get_or(&None, x)`) is already bound by the typed arguments:
    // literals, which have a default, and then empty values, which have none.
    others.sort_by_key(|(arg, _)| (is_empty_value(arg), is_untyped_literal(arg)));
    let mut deferred = Vec::new();
    let mut conflicts = Vec::new();
    let mut parts = Vec::new();
    for (arg, expected) in others.into_iter().chain(closures) {
        conflicts.extend(program.solve_projections(bounds, substitutions, context));
        let actual = if let (Type::TypeValue(_), Expr::Ident(name, ident_span)) = (expected, arg) {
            infer_type_value_arg(name, *ident_span, arg, program, context, reporter)
        } else {
            let expected_now = substitute_generics(expected, substitutions);
            if !type_has_foreign_generic(&expected_now, &context.generics) {
                seed_closure_params(arg, Some(&expected_now), context);
                named::set_hint(arg, expected_now, context);
            }
            let actual = infer_expr(arg, program, context, reporter);
            separate_open_params(actual, program, context)
        };
        let actual = named::subsume_dyn(expected, actual, program);
        let actual = boxes::lend_shared(arg, expected, actual, program);
        let actual = coerce(arg, &substitute_generics(expected, substitutions), actual, program, context, reporter);
        take_unproved();
        if !unify_type(expected, &actual, substitutions) {
            if matches!(arg, Expr::Closure { .. }) && matches!(expected, Type::Fn(_, _, Some(_), ..)) {
                take_unproved();
                reporter.push(Diagnostic::error(
                    "PACO-E0358",
                    paco_syntax::parse::expr_span(arg),
                    "a closure cannot be a C function pointer; declare an `extern \"C\" fn` item instead, \
                     passing any captured state through a `*mut u8` user-data pointer"
                        .to_string(),
                ));
                continue;
            }
            let unproved = take_unproved();
            let expected_now = substitute_generics(expected, substitutions);
            if unproved.is_none() && has_unbound_dim(&expected_now, substitutions) {
                deferred.push((arg, expected, actual));
            } else {
                let diagnostic = unify_mismatch_diagnostic(
                    expr_span(arg),
                    "",
                    &expected_now,
                    &actual,
                    substitutions,
                    unproved,
                    callee,
                );
                let diagnostic = if diagnostic.code() == "PACO-E0342" {
                    named::argument_fix(diagnostic, arg, &expected_now, &actual, program, context)
                } else {
                    fixes::borrow(diagnostic, arg, &expected_now, &actual, program, context)
                };
                reporter.push(diagnostic);
            }
            continue;
        }
        recache_resolved_arg(arg, expected, &actual, program, context, substitutions);
        parts.push((expected, actual));
    }
    check_type_params(&parts, substitutions, span, reporter);
    for (arg, expected, actual) in deferred {
        take_unproved();
        if unify_type(expected, &actual, substitutions) {
            recache_resolved_arg(arg, expected, &actual, program, context, substitutions);
        } else {
            let unproved = take_unproved();
            let expected_now = substitute_generics(expected, substitutions);
            reporter.push(unify_mismatch_diagnostic(
                expr_span(arg),
                "",
                &expected_now,
                &actual,
                substitutions,
                unproved,
                callee,
            ));
        }
    }
    conflicts.extend(program.solve_projections(bounds, substitutions, context));
    report_projection_conflict(span, &conflicts, reporter);
}

fn recache_resolved_arg(
    arg: &Expr,
    expected: &Type,
    actual: &Type,
    program: &Program,
    context: &FunctionContext<'_>,
    substitutions: &HashMap<String, Type>,
) {
    let expected_now = substitute_generics(expected, substitutions);
    if type_has_foreign_generic(actual, &context.generics)
        && !type_has_foreign_generic(&expected_now, &context.generics)
    {
        recache(program, arg, &expected_now);
    }
}

/// Whether a dimension of `ty` still mentions a parameter that
/// `substitutions` leaves unbound.
fn has_unbound_dim(ty: &Type, substitutions: &HashMap<String, Type>) -> bool {
    match ty {
        Type::Dim(Dim::Const(expr)) => !expr.unbound_params(substitutions).is_empty(),
        Type::Struct(_, items) | Type::Enum(_, items) | Type::Pack(items) | Type::Tuple(items) | Type::Array(items) => {
            items.iter().any(|item| has_unbound_dim(item, substitutions))
        }
        Type::Borrow { ty, .. } | Type::Slice(ty) => has_unbound_dim(ty, substitutions),
        _ => false,
    }
}

/// `phase-9-comptime` Decision 5: a bare identifier passed where a `type`
/// parameter is expected resolves against a non-generic struct/enum name
/// instead of a variable binding. Caches the resolved `Type::TypeValue` on
/// `arg` itself (matching `infer_expr`'s own caching convention) so
/// `Lowerer::type_of` sees the same result later. Generic structs/enums
/// are explicitly out of scope (Decision 5) and reported as an error
/// rather than silently passed through with no type arguments.
fn infer_type_value_arg(
    name: &str,
    span: Span,
    arg: &Expr,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    // A bare identifier passed as a `type` argument is a literal
    // struct/enum name *unless* it's already a bound variable holding a
    // `Type::TypeValue` — e.g. a `comptime fn(t: type)`'s own `t`,
    // passed on to another `type`-typed parameter (`fields_of(t)`
    // inside `derive_display`'s own body) rather than naming a struct
    // called `t`. A real struct/enum name is never itself a bound
    // variable, so checking this first is unambiguous.
    if let Some(binding) = lookup(program, &context.scopes, arg)
        && matches!(&binding.ty, Type::TypeValue(_))
    {
        program.types.borrow_mut().insert(arg, binding.ty.clone());
        return binding.ty;
    }
    let resolved = if let Some(info) = program.structs.get(name) {
        if !info.generics.is_empty() {
            reporter.push(Diagnostic::error(
                "PACO-E0351",
                span,
                format!("`{name}` is generic; a `type` argument must name a non-generic struct or enum"),
            ));
            Type::Error
        } else {
            Type::TypeValue(Box::new(Type::Struct(name.to_string(), Vec::new())))
        }
    } else if let Some(info) = program.enums.get(name) {
        if !info.generics.is_empty() {
            reporter.push(Diagnostic::error(
                "PACO-E0351",
                span,
                format!("`{name}` is generic; a `type` argument must name a non-generic struct or enum"),
            ));
            Type::Error
        } else {
            Type::TypeValue(Box::new(Type::Enum(name.to_string(), Vec::new())))
        }
    } else {
        reporter.push(Diagnostic::error("PACO-E0319", span, format!("unresolved identifier `{name}`")));
        Type::Error
    };
    program.types.borrow_mut().insert(arg, resolved.clone());
    resolved
}

/// Renames a struct's or an enum's own still-unbound parameters so binding them
/// to argument types cannot capture a same-named parameter of the caller.
fn fresh_params(ty: Type) -> Type {
    let fresh = |name: &str, args: Vec<Type>| {
        let rename = |arg| match arg {
            Type::Generic(param) => Type::Generic(format!("{param}#{name}")),
            other => other,
        };
        args.into_iter().map(rename).collect()
    };
    match ty {
        Type::Enum(name, args) => {
            let args = fresh(&name, args);
            Type::Enum(name, args)
        }
        Type::Struct(name, args) => {
            let args = fresh(&name, args);
            Type::Struct(name, args)
        }
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_variant_args(
    variant: &VariantInfo,
    args: &[Expr],
    enum_ty: &Type,
    call_span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
    substitutions: &mut HashMap<String, Type>,
) {
    if matches!(variant.fields, VariantFields::Struct(_)) {
        report_wrong_variant_form(variant, call_span, reporter);
        for arg in args {
            infer_expr(arg, program, context, reporter);
        }
        return;
    }
    let expected = variant_field_types(variant, enum_ty, program, reporter);
    check_args_with_secondary(
        args,
        &expected,
        call_span,
        program,
        context,
        reporter,
        substitutions,
        None,
        Some(variant.span),
        &program.open_type_bounds(enum_ty),
    );
}

fn mismatch_diagnostic(span: Span, prefix: &str, expected: &Type, actual: &Type) -> Diagnostic {
    unify_mismatch_diagnostic(span, prefix, expected, actual, &HashMap::new(), None, None)
}

fn is_opaque(expr: &ConstExpr) -> bool {
    let opaque = |factor: &dims::Factor| matches!(factor, dims::Factor::Opaque(..));
    expr.terms().iter().any(|(_, factors)| factors.iter().any(|(factor, _)| opaque(factor)))
}

/// Whether `actual` would be `expected` if its closure was written `move`.
fn borrows_where_owned(expected: &Type, actual: &Type) -> bool {
    matches!((expected, actual), (Type::Fn(.., true), Type::Fn(params, ret, None, _, false))
        if compatible(&Type::Fn(params.clone(), ret.clone(), None, false, true), expected))
}

/// The diagnostic for a failed `unify_type` of `expected` (already
/// substituted) against `actual`, taking the unproved-dimension note that
/// the failure recorded.
fn unify_mismatch_diagnostic(
    span: Span,
    prefix: &str,
    expected: &Type,
    actual: &Type,
    substitutions: &HashMap<String, Type>,
    unproved: Option<String>,
    callee: Option<(Span, &str, &[String])>,
) -> Diagnostic {
    let both = format!("expected `{}`, found `{}`", expected.name(), actual.name());
    let cannot_prove = |detail: String, note: String| {
        Diagnostic::error(
            "PACO-E0342",
            span,
            format!("{prefix}cannot prove these dimensions are equal: {detail} ({both})"),
        )
        .with_note(note)
    };
    let dyn_note =
        "`Dyn` extents are never proved equal; name the extent or use a `checked_*` operation that returns `Result`";
    if borrows_where_owned(expected, actual) {
        return Diagnostic::error("PACO-E0301", span, format!("{prefix}type mismatch: {both}"))
            .with_note("write `move` on the closure, so that it owns what it captures");
    }
    if let Some(note) = unproved {
        return cannot_prove(note, dyn_note.to_string());
    }
    match first_dim_mismatch(expected, actual) {
        Some(DimMismatch::Rank(expected_rank, actual_rank)) => Diagnostic::error(
            "PACO-E0336",
            span,
            format!("{prefix}shape mismatch: expected rank {expected_rank}, found rank {actual_rank} ({both})"),
        ),
        Some(DimMismatch::Dim(index, expected_dim, actual_dim)) => {
            let detail = format!("dimension {index} expected `{}`, found `{}`", expected_dim.name(), actual_dim.name());
            let is_dyn = |ty: &Type| matches!(ty, Type::Dim(Dim::Dyn));
            let is_lit = |ty: &Type| matches!(ty, Type::Dim(Dim::Const(expr)) if expr.as_lit().is_some());
            let with_origins = |diagnostic: Diagnostic| named::origin_notes(diagnostic, &[&expected_dim, &actual_dim]);
            if (is_dyn(&expected_dim) || is_dyn(&actual_dim)) && !is_lit(&expected_dim) && !is_lit(&actual_dim) {
                return with_origins(cannot_prove(detail, dyn_note.to_string()));
            }
            let names_differ = named::is_symbolic(&expected_dim) || named::is_symbolic(&actual_dim);
            if names_differ && (is_lit(&expected_dim) || is_lit(&actual_dim)) {
                return with_origins(
                    Diagnostic::error("PACO-E0336", span, format!("{prefix}shape mismatch: {detail} ({both})"))
                        .with_note("a static extent is never equal to a run-time one; refine the value with `with_dims` or use a `Dyn` parameter"),
                );
            }
            let as_expr = |ty: &Type| match ty {
                Type::Dim(Dim::Const(expr)) => Some(expr.clone()),
                Type::Generic(name) => Some(ConstExpr::param(name)),
                _ => None,
            };
            let (Some(expected_expr), Some(actual_expr)) = (as_expr(&expected_dim), as_expr(&actual_dim)) else {
                return Diagnostic::error("PACO-E0336", span, format!("{prefix}shape mismatch: {detail} ({both})"));
            };
            if let Some((param, value)) = dims::uninferred(&expected_expr, &actual_expr, substitutions) {
                let diagnostic = Diagnostic::error(
                    "PACO-E0344",
                    span,
                    format!("{prefix}cannot infer `{param}` from `{expected_expr}`: {detail} ({both})"),
                );
                return with_explicit_param_fix(diagnostic, param, value, substitutions, callee);
            }
            let diagnostic = match dims::verdict(&expected_expr, &actual_expr) {
                Verdict::CannotProve if names_differ && !is_opaque(&expected_expr) && !is_opaque(&actual_expr) => {
                    cannot_prove(
                        detail,
                        format!(
                            "`{}` and `{}` are run-time extents with different names; nothing proves them equal",
                            expected_expr.normal_form(),
                            actual_expr.normal_form()
                        ),
                    )
                }
                Verdict::CannotProve => cannot_prove(
                    detail,
                    format!(
                        "normal forms `{}` and `{}`; `/`, `%` and overflowing terms are opaque",
                        expected_expr.normal_form(),
                        actual_expr.normal_form()
                    ),
                ),
                _ => {
                    let mut diagnostic =
                        Diagnostic::error("PACO-E0336", span, format!("{prefix}shape mismatch: {detail} ({both})"));
                    if expected_expr.to_string() != expected_expr.normal_form()
                        || actual_expr.to_string() != actual_expr.normal_form()
                    {
                        diagnostic = diagnostic.with_note(format!(
                            "normal forms `{}` and `{}` differ by a constant",
                            expected_expr.normal_form(),
                            actual_expr.normal_form()
                        ));
                    }
                    diagnostic
                }
            };
            with_origins(diagnostic)
        }
        None => plain_mismatch(span, prefix, expected, actual),
    }
}

fn plain_mismatch(span: Span, prefix: &str, expected: &Type, actual: &Type) -> Diagnostic {
    let message = format!("{prefix}type mismatch: expected {}, found {}", expected.name(), actual.name());
    let diagnostic = Diagnostic::error("PACO-E0302", span, message);
    if *expected == Type::String && is_text(actual) {
        return diagnostic.with_note("a `&string` is part of another string; `.clone()` copies it into its own");
    }
    if let (Type::Struct(name, items), Some((elem, _))) = (expected, actual.as_array())
        && name == "Vec"
        && items.first() == Some(elem)
    {
        return diagnostic.with_note(format!(
            "an array is not a `Vec`; collect it into one: `[a, b].into_iter().collect<{}>()`",
            expected.name()
        ));
    }
    diagnostic
}

fn with_explicit_param_fix(
    mut diagnostic: Diagnostic,
    param: &str,
    value: Option<i64>,
    substitutions: &HashMap<String, Type>,
    callee: Option<(Span, &str, &[String])>,
) -> Diagnostic {
    if let Some((call, name, generics)) = callee {
        let args = generics
            .iter()
            .map(|generic| match (generic == param, value, substitutions.get(generic)) {
                (true, Some(value), _) => value.to_string(),
                (_, _, Some(bound)) if !matches!(bound, Type::Generic(_)) => bound.name(),
                _ => "_".to_string(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let insert = call.start() + name.rsplit("::").next().unwrap_or(name).len();
        diagnostic = diagnostic.with_fix(
            Applicability::Review,
            format!("pass `{param}` explicitly: `{name}<{args}>(..)`"),
            vec![paco_diag::Edit::new(call.with_range(insert, insert), format!("<{args}>"))],
        );
    } else {
        diagnostic = diagnostic.with_note(format!("pass `{param}` explicitly"));
    }
    diagnostic
}

enum DimMismatch {
    Rank(usize, usize),
    Dim(usize, Type, Type),
}

fn is_dimlike(ty: &Type) -> bool {
    match ty {
        Type::Dim(_) => true,
        Type::Generic(name) => named::is_rigid(name) || is_existential(name),
        _ => false,
    }
}

fn first_dim_mismatch(expected: &Type, actual: &Type) -> Option<DimMismatch> {
    match (expected, actual) {
        (Type::Borrow { ty: expected, .. }, Type::Borrow { ty: actual, .. })
        | (Type::Slice(expected), Type::Slice(actual)) => first_dim_mismatch(expected, actual),
        (Type::Struct(expected_name, expected_args), Type::Struct(actual_name, actual_args))
        | (Type::Enum(expected_name, expected_args), Type::Enum(actual_name, actual_args))
            if expected_name == actual_name && expected_args.len() == actual_args.len() =>
        {
            let mut position = 0;
            for (expected, actual) in expected_args.iter().zip(actual_args) {
                match (expected, actual) {
                    (Type::Pack(expected_dims), Type::Pack(actual_dims)) => {
                        let spread = matches!(expected_dims.last(), Some(Type::Spread(_)));
                        let expected_dims =
                            if spread { &expected_dims[..expected_dims.len() - 1] } else { &expected_dims[..] };
                        if actual_dims.len() < expected_dims.len()
                            || (!spread && actual_dims.len() != expected_dims.len())
                        {
                            return Some(DimMismatch::Rank(expected_dims.len(), actual_dims.len()));
                        }
                        for (expected, actual) in expected_dims.iter().zip(actual_dims) {
                            if expected != actual {
                                return Some(DimMismatch::Dim(position, expected.clone(), actual.clone()));
                            }
                            position += 1;
                        }
                    }
                    _ if (is_dimlike(expected) || is_dimlike(actual)) && expected != actual => {
                        return Some(DimMismatch::Dim(position, expected.clone(), actual.clone()));
                    }
                    _ if is_dimlike(expected) => position += 1,
                    _ => {
                        if let Some(inner) = first_dim_mismatch(expected, actual) {
                            return Some(inner);
                        }
                    }
                }
            }
            None
        }
        (Type::Tuple(expected_items), Type::Tuple(actual_items)) if expected_items.len() == actual_items.len() => {
            expected_items.iter().zip(actual_items).find_map(|(expected, actual)| first_dim_mismatch(expected, actual))
        }
        _ => None,
    }
}

fn instantiated_struct_fields(ty: &Type, program: &Program, reporter: &mut Reporter) -> Option<HashMap<String, Type>> {
    let Type::Struct(name, args) = ty else {
        return None;
    };
    let info = program.structs.get(name)?;
    if info.generics.len() != args.len() {
        reporter.push(Diagnostic::error(
            "PACO-E0316",
            Span::new_root(0, 0),
            format!("generic arity mismatch for `{name}`: expected {}, found {}", info.generics.len(), args.len()),
        ));
        return Some(HashMap::new());
    }
    // A field that this module can't name may have a type that it doesn't know.
    let mut hidden = Reporter::new();
    let fields = info.fields.iter().map(|(field, declared, _)| {
        let reporter = if field_is_visible(program, name, field) { &mut *reporter } else { &mut hidden };
        (field.clone(), instantiate_ty(declared, ty, program, reporter))
    });
    Some(fields.collect())
}

fn instantiate_ty(ty: &Ty, owner: &Type, program: &Program, reporter: &mut Reporter) -> Type {
    let (mut env, owner_name): (HashMap<String, Type>, _) = match owner {
        Type::Struct(name, args) => (
            program
                .structs
                .get(name)
                .map(|info| info.generics.iter().cloned().zip(args.iter().cloned()).collect())
                .unwrap_or_default(),
            Some(name.as_str()),
        ),
        Type::Enum(name, args) => (
            program
                .enums
                .get(name)
                .map(|info| info.generics.iter().cloned().zip(args.iter().cloned()).collect())
                .unwrap_or_default(),
            Some(name.as_str()),
        ),
        _ => (HashMap::new(), None),
    };
    // `I::Item`, where the struct's `I: Iter` is a type that says what it is.
    if let Some(bounds) = owner_name.and_then(|name| program.type_bounds.get(name)) {
        program.bind_projections(bounds, &mut env, None);
    }
    // `ty` names types the way `owner`'s own module spells them (bare,
    // even for a cross-module struct); resolve bare names against that
    // module's qualifier, as `import_functions_and_methods` does.
    let qualifier = owner_name.and_then(|name| name.rsplit_once("::")).map(|(qualifier, _)| qualifier.to_string());
    let previous = std::mem::replace(&mut *program.import_qualifier.borrow_mut(), qualifier);
    let result = program.ty_from_ast(ty, &env, reporter);
    *program.import_qualifier.borrow_mut() = previous;
    result
}

/// `generic_substitutions` for a call: a parameter the callee leaves unbound
/// must not read as the caller's own parameter of the same name.
fn call_substitutions(generics: &[String]) -> HashMap<String, Type> {
    let mut substitutions = generic_substitutions(generics);
    for (name, ty) in &mut substitutions {
        if is_own_param(name) {
            *ty = Type::Generic(format!("{name}#0"));
        }
    }
    substitutions
}

/// Whether `expected`, after a call bound the callee's parameters, and `actual`
/// differ where one of them is a type parameter of the function being checked.
/// `unify_type` can't tell such a parameter from one still to be bound.
fn breaks_type_param(expected: &Type, actual: &Type) -> bool {
    let all = |expected: &[Type], actual: &[Type]| {
        expected.iter().zip(actual).any(|(expected, actual)| breaks_type_param(expected, actual))
    };
    match (expected, actual) {
        (Type::Generic(expected), Type::Generic(actual)) => {
            expected != actual && is_own_param(expected) && is_own_param(actual)
        }
        (Type::Generic(name), other) | (other, Type::Generic(name)) => {
            is_own_param(name)
                && !matches!(other, Type::Unknown | Type::Error | Type::Never | Type::Dim(_) | Type::Pack(_))
        }
        (Type::Struct(_, expected), Type::Struct(_, actual))
        | (Type::Enum(_, expected), Type::Enum(_, actual))
        | (Type::Tuple(expected), Type::Tuple(actual)) => all(expected, actual),
        (Type::Borrow { ty: expected, .. }, Type::Borrow { ty: actual, .. })
        | (Type::RawPointer { ty: expected, .. }, Type::RawPointer { ty: actual, .. })
        | (Type::Slice(expected), Type::Slice(actual)) => breaks_type_param(expected, actual),
        (Type::Fn(expected, expected_ret, ..), Type::Fn(actual, actual_ret, ..)) => {
            all(expected, actual) || breaks_type_param(expected_ret, actual_ret)
        }
        _ => false,
    }
}

/// Reports the first part of a call or a literal that `breaks_type_param`.
fn check_type_params(
    parts: &[(&Type, Type)],
    substitutions: &HashMap<String, Type>,
    span: Span,
    reporter: &mut Reporter,
) {
    for (expected, actual) in parts {
        let expected = substitute_generics(expected, substitutions);
        if breaks_type_param(&expected, actual) {
            reporter.push(mismatch_diagnostic(span, "", &expected, actual));
            return;
        }
    }
}

/// Gives each parameter what its stand-in from `call_substitutions` was bound to.
fn settle_params(substitutions: &mut HashMap<String, Type>) {
    let settled: Vec<(String, Type)> = substitutions
        .iter()
        .filter(|(_, ty)| has_unbound_variant_param(ty))
        .map(|(name, ty)| (name.clone(), substitute_generics(ty, substitutions)))
        .collect();
    substitutions.extend(settled);
}

/// Tells the type arguments that `Vec::new()` leaves out from a parameter of
/// the same name of the function being checked.
fn own_omitted_params(written: &Ty, ty: Type, substitutions: &mut HashMap<String, Type>) -> Type {
    if !matches!(written, Ty::Path(..)) {
        return ty;
    }
    let omitted = nominal_generic_args(&ty).iter().filter_map(|arg| match arg {
        Type::Generic(name) if is_own_param(name) => Some(name.clone()),
        _ => None,
    });
    let own = call_substitutions(&omitted.collect::<Vec<_>>());
    let ty = substitute_generics(&ty, &own);
    substitutions.extend(own);
    ty
}

/// How many types one projection may stand for. Bounds that fix each to a pair
/// of the next double it at every link.
const PROJECTION_LIMIT: usize = 4096;

/// Whether `env` may take `ty` for the projection `name`. A definition that
/// holds its own name, as `T::Item = (T::Item, T::Item)`, is followed once:
/// each time after would double its size.
fn may_bind(env: &HashMap<String, Type>, name: &str, ty: &Type) -> bool {
    if size_of_type(ty) > PROJECTION_LIMIT {
        return false;
    }
    match env.get(name) {
        None => true,
        Some(Type::Generic(own)) if own == name => true,
        Some(_) => !holds_name(ty, name),
    }
}

/// How many types `ty` is made of.
fn size_of_type(ty: &Type) -> usize {
    let parts = match ty {
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) | Type::Pack(args) => {
            args.iter().map(size_of_type).sum()
        }
        Type::Slice(ty) | Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } => size_of_type(ty),
        Type::Fn(params, ret, ..) => params.iter().chain([ret.as_ref()]).map(size_of_type).sum(),
        _ => 0,
    };
    parts + 1
}

/// Whether `ty` has the parameter or projection `name`.
fn holds_name(ty: &Type, name: &str) -> bool {
    match ty {
        Type::Generic(other) => other == name,
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) | Type::Pack(args) => {
            args.iter().any(|arg| holds_name(arg, name))
        }
        Type::Slice(ty) | Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } => holds_name(ty, name),
        Type::Fn(params, ret, ..) => params.iter().chain([ret.as_ref()]).any(|ty| holds_name(ty, name)),
        _ => false,
    }
}

fn generic_substitutions(generics: &[String]) -> HashMap<String, Type> {
    generics.iter().map(|name| (name.clone(), Type::Generic(name.clone()))).collect()
}

fn nominal_generic_args(ty: &Type) -> &[Type] {
    match ty {
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Array(args) => args.as_slice(),
        Type::Slice(elem) => std::slice::from_ref(elem.as_ref()),
        _ => &[],
    }
}

/// `actual` with the parameters it leaves open taken from `expected`; as it is
/// when it's of another type, for the caller to report.
fn resolve_against_expected(expected: &Type, actual: Type, context: &FunctionContext<'_>) -> Type {
    let mut substitutions = HashMap::new();
    if !unify_in_body(expected, &actual, &mut substitutions) {
        return actual;
    }
    substitutions.retain(|name, _| !context.generics.contains_key(name));
    let resolved = substitute_generics(&actual, &substitutions);
    if type_has_foreign_generic(&resolved, &context.generics) { expected.clone() } else { resolved }
}

fn type_names_generic(ty: &Type, name: &str) -> bool {
    match ty {
        Type::Generic(other) => other == name,
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) => {
            args.iter().any(|arg| type_names_generic(arg, name))
        }
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => type_names_generic(ty, name),
        _ => false,
    }
}

fn type_has_foreign_generic(ty: &Type, known: &HashMap<String, Type>) -> bool {
    match ty {
        Type::Generic(name) => !known.contains_key(name) && !is_atom(name) && !is_existential(name),
        Type::Struct(_, args) | Type::Enum(_, args) => args.iter().any(|arg| type_has_foreign_generic(arg, known)),
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => type_has_foreign_generic(ty, known),
        Type::Tuple(items) | Type::Array(items) => items.iter().any(|item| type_has_foreign_generic(item, known)),
        _ => false,
    }
}

/// Whether a call left a part of `ty` for something else to say.
fn has_open_part(ty: &Type, known: &HashMap<String, Type>) -> bool {
    match ty {
        Type::Unknown | Type::Error | Type::Spread(_) => true,
        Type::Dim(Dim::Const(expr)) => {
            expr.any_name(|name| type_has_foreign_generic(&Type::Generic(name.to_string()), known))
        }
        Type::Struct(_, items) | Type::Enum(_, items) | Type::Tuple(items) | Type::Array(items) | Type::Pack(items) => {
            items.iter().any(|item| has_open_part(item, known))
        }
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => has_open_part(ty, known),
        Type::Fn(params, result, ..) => params.iter().chain([&**result]).any(|ty| has_open_part(ty, known)),
        other => type_has_foreign_generic(other, known),
    }
}

/// The type parameters that make `type_has_foreign_generic` true of `ty`.
fn foreign_generics(ty: &Type, known: &HashMap<String, Type>, out: &mut Vec<String>) {
    match ty {
        Type::Generic(name) if type_has_foreign_generic(ty, known) => out.push(name.clone()),
        Type::Struct(_, items) | Type::Enum(_, items) | Type::Tuple(items) | Type::Array(items) => {
            items.iter().for_each(|item| foreign_generics(item, known, out));
        }
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => foreign_generics(ty, known, out),
        _ => {}
    }
}

/// A parameter already bound to a rigid dimension name must agree with it;
/// one bound to an open `let` variable passes what it meets on to it.
fn is_bound(name: &str, existing: &Type) -> bool {
    match existing {
        Type::Generic(other) => is_own_param(other) || (other != name && (is_atom(other) || is_open_var(other))),
        _ => true,
    }
}

/// Unifies dimensions where one side is a rigid name, which binds only the
/// callee's own unbound parameters.
fn unify_rigid(expected: &Type, actual: &Type, substitutions: &mut HashMap<String, Type>) -> bool {
    let as_dim = |ty: &Type| match ty {
        Type::Generic(name) => Some(Dim::Const(ConstExpr::param(name))),
        Type::Dim(dim) => Some(dim.clone()),
        _ => None,
    };
    let (Some(expected_dim), Some(actual_dim)) = (as_dim(expected), as_dim(actual)) else {
        return false;
    };
    if expected_dim == Dim::Dyn {
        return true;
    }
    let agreed = dims::unify(&expected_dim, &actual_dim, substitutions);
    if !agreed
        && let Dim::Const(expr) = &expected_dim
        && expr.substitute(substitutions).is_none()
    {
        record_unproved(format!("`{expr}` depends on a parameter bound to `Dyn`"));
    }
    agreed
}

/// `unify_type` for two types that are both written in the function being
/// checked, so its own type parameters stand for themselves on either side.
fn unify_in_body(expected: &Type, actual: &Type, substitutions: &mut HashMap<String, Type>) -> bool {
    let outer = BOTH_IN_BODY.replace(true);
    let agreed = unify_type(expected, actual, substitutions);
    BOTH_IN_BODY.set(outer);
    agreed
}

thread_local! {
    static BOTH_IN_BODY: Cell<bool> = const { Cell::new(false) };
}

fn unify_type(expected: &Type, actual: &Type, substitutions: &mut HashMap<String, Type>) -> bool {
    let fixed = |name: &str| BOTH_IN_BODY.get() && is_own_param(name);
    match (expected, actual) {
        (Type::Generic(expected), Type::Generic(actual)) if fixed(expected) && fixed(actual) => expected == actual,
        (Type::Generic(own), Type::Generic(open)) | (Type::Generic(open), Type::Generic(own))
            if fixed(own) && !is_atom(open) =>
        {
            bind_param(open, &Type::Generic(own.clone()), substitutions)
        }
        (Type::Generic(own), other) | (other, Type::Generic(own))
            if fixed(own) && !matches!(other, Type::Dim(_) | Type::Generic(_)) =>
        {
            matches!(other, Type::Unknown | Type::Error | Type::Never)
        }
        (Type::Generic(expected_name), Type::Generic(actual_name))
            if expected_name == actual_name && is_atom(expected_name) && !substitutions.contains_key(expected_name) =>
        {
            true
        }
        (Type::Generic(name), _) if !is_atom(name) || substitutions.contains_key(name) => {
            bind_param(name, actual, substitutions)
        }
        (_, Type::Generic(name)) if !is_atom(name) => match substitutions.get(name) {
            Some(existing) if is_bound(name, existing) => {
                let existing = existing.clone();
                rebinding_agrees(name, &existing, expected, substitutions)
            }
            _ => {
                note_open_solution(name, expected);
                substitutions.insert(name.clone(), expected.clone());
                true
            }
        },
        (Type::Generic(_), _) | (_, Type::Generic(_)) => unify_rigid(expected, actual, substitutions),
        (Type::Struct(expected_name, expected_args), Type::Struct(actual_name, actual_args))
        | (Type::Enum(expected_name, expected_args), Type::Enum(actual_name, actual_args)) => {
            expected_name == actual_name
                && expected_args.len() == actual_args.len()
                && expected_args
                    .iter()
                    .zip(actual_args)
                    .all(|(expected, actual)| unify_type(expected, actual, substitutions))
        }
        (
            Type::Borrow { mutable: expected_mutable, ty: expected },
            Type::Borrow { mutable: actual_mutable, ty: actual },
        ) => expected_mutable == actual_mutable && unify_type(expected, actual, substitutions),
        (
            Type::RawPointer { mutable: expected_mutable, ty: expected },
            Type::RawPointer { mutable: actual_mutable, ty: actual },
        ) => expected_mutable == actual_mutable && unify_type(expected, actual, substitutions),
        (Type::Tuple(expected_items), Type::Tuple(actual_items))
        | (Type::Array(expected_items), Type::Array(actual_items)) => {
            expected_items.len() == actual_items.len()
                && expected_items
                    .iter()
                    .zip(actual_items)
                    .all(|(expected, actual)| unify_type(expected, actual, substitutions))
        }
        (Type::Slice(expected_elem), Type::Slice(actual_elem)) => unify_type(expected_elem, actual_elem, substitutions),
        (
            Type::Fn(expected_params, expected_ret, expected_abi, expected_unsafe, expected_move),
            Type::Fn(actual_params, actual_ret, actual_abi, actual_unsafe, actual_move),
        ) => {
            expected_abi == actual_abi
                && expected_unsafe == actual_unsafe
                && expected_move == actual_move
                && expected_params.len() == actual_params.len()
                && expected_params
                    .iter()
                    .zip(actual_params)
                    .all(|(expected, actual)| unify_type(expected, actual, substitutions))
                && unify_type(expected_ret, actual_ret, substitutions)
        }
        (Type::Pack(expected_items), Type::Pack(actual_items)) => {
            unify_packs(expected_items, actual_items, substitutions)
        }
        (Type::Dim(expected_dim), Type::Dim(actual_dim)) => {
            let agreed = dims::unify(expected_dim, actual_dim, substitutions);
            if !agreed
                && let Dim::Const(expr) = expected_dim
                && expr.substitute(substitutions).is_none()
            {
                record_unproved(format!("`{expr}` depends on a parameter bound to `Dyn`"));
            }
            agreed
        }
        (Type::Dim(_), _) | (_, Type::Dim(_)) => compatible(actual, expected),
        _ => compatible(actual, expected),
    }
}

/// Binds the parameter `name` to `actual`, or compares it with what it's bound to.
fn bind_param(name: &str, actual: &Type, substitutions: &mut HashMap<String, Type>) -> bool {
    match substitutions.get(name) {
        Some(existing) if is_bound(name, existing) => {
            let mut decayed = None;
            let existing = existing.clone();
            let agreed = rebinding_agrees_at(name, &existing, actual, &mut decayed, substitutions);
            if let Some(decayed) = decayed {
                substitutions.insert(name.to_string(), decayed);
            }
            agreed
        }
        _ => {
            note_open_solution(name, actual);
            substitutions.insert(name.to_string(), actual.clone());
            true
        }
    }
}

fn unify_packs(expected_items: &[Type], actual_items: &[Type], substitutions: &mut HashMap<String, Type>) -> bool {
    if let Some(Type::Spread(rest)) = expected_items.last()
        && actual_items.last() != Some(&Type::Spread(rest.clone()))
    {
        let fixed = expected_items.len() - 1;
        return actual_items.len() >= fixed
            && expected_items[..fixed]
                .iter()
                .zip(actual_items)
                .all(|(expected, actual)| unify_type(expected, actual, substitutions))
            && unify_type(&Type::Generic(rest.clone()), &Type::Pack(actual_items[fixed..].to_vec()), substitutions);
    }
    expected_items.len() == actual_items.len()
        && expected_items.iter().zip(actual_items).all(|(expected, actual)| unify_type(expected, actual, substitutions))
}

thread_local! {
    static UNPROVED_DIM: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn record_unproved(note: String) {
    UNPROVED_DIM.with(|slot| *slot.borrow_mut() = Some(note));
}

fn take_unproved() -> Option<String> {
    UNPROVED_DIM.with(|slot| slot.borrow_mut().take())
}

/// A dimension parameter already bound to `Dyn` never proves a second
/// occurrence; a type parameter holding a `Dyn` type compares as a type.
fn rebinding_agrees(name: &str, existing: &Type, actual: &Type, substitutions: &mut HashMap<String, Type>) -> bool {
    rebinding_agrees_at(name, existing, actual, &mut None, substitutions)
}

/// Like [`rebinding_agrees`]; a type parameter whose two bindings differ
/// only in anonymous extents is rebound to the type with those decayed to
/// `Dyn`, which `decayed` returns.
fn rebinding_agrees_at(
    name: &str,
    existing: &Type,
    actual: &Type,
    decayed: &mut Option<Type>,
    substitutions: &mut HashMap<String, Type>,
) -> bool {
    if !matches!(existing, Type::Dim(_) | Type::Pack(_) | Type::Generic(_))
        && !compatible(actual, existing)
        && compatible(&named::erase_anonymous(actual), &named::erase_anonymous(existing))
    {
        *decayed = Some(named::erase_anonymous(existing));
        return true;
    }
    let dyn_pair = |pair: (&Type, &Type)| matches!(pair, (Type::Dim(Dim::Dyn), Type::Dim(Dim::Dyn)));
    let unproved = match (existing, actual) {
        (Type::Pack(existing), Type::Pack(actual)) => existing.iter().zip(actual).any(dyn_pair),
        pair => dyn_pair(pair),
    };
    if unproved {
        record_unproved(format!("`{name}` is bound to `{}` by an earlier argument", existing.name()));
        return false;
    }
    // A rebinding whose new observation (`actual`) still carries its own
    // unresolved generics (e.g. `Vec::new()`'s `Vec<T>` seen where `V` is
    // already bound to a concrete `Vec<i64>`) is not a structural mismatch:
    // unify the two against each other to resolve `actual`'s remaining
    // parameters from the type already on file for `name`.
    if compatible(actual, existing) {
        return true;
    }
    match (existing, actual) {
        // Read as a type of the caller's: `name` may be spelled the same.
        (Type::Generic(own), Type::Generic(open)) if is_own_param(own) && !is_own_param(open) => {
            unify_type(actual, existing, substitutions)
        }
        (Type::Generic(own), _) if is_own_param(own) => false,
        _ => unify_in_body(existing, actual, substitutions),
    }
}

thread_local! {
    static SUBSTITUTING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn substitute_generics(ty: &Type, substitutions: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Generic(name) => {
            let Some(val) = substitutions.get(name) else {
                return Type::Generic(name.clone());
            };
            // Inside a binding, a parameter of the function being checked is
            // that function's, whatever the callee names its own.
            if SUBSTITUTING.with(|stack| !stack.borrow().is_empty()) && is_own_param(name) {
                return ty.clone();
            }
            // A binding may mention a same-named parameter of another item
            // (`T` ↦ `Tensor<T, ..>`): that inner `T` is the other item's and
            // stays; any other chain is resolved once, never re-entered.
            if SUBSTITUTING.with(|stack| stack.borrow().last() == Some(name)) {
                return ty.clone();
            }
            if val == ty || SUBSTITUTING.with(|stack| stack.borrow().contains(name)) {
                return val.clone();
            }
            if matches!(val, Type::Generic(own) if is_own_param(own)) {
                return val.clone();
            }
            SUBSTITUTING.with(|stack| stack.borrow_mut().push(name.clone()));
            let resolved = substitute_generics(val, substitutions);
            SUBSTITUTING.with(|stack| stack.borrow_mut().pop());
            resolved
        }
        Type::Struct(name, args) => {
            Type::Struct(name.clone(), args.iter().map(|arg| substitute_generics(arg, substitutions)).collect())
        }
        Type::Enum(name, args) => {
            Type::Enum(name.clone(), args.iter().map(|arg| substitute_generics(arg, substitutions)).collect())
        }
        Type::Borrow { mutable, ty } => {
            Type::Borrow { mutable: *mutable, ty: Box::new(substitute_generics(ty, substitutions)) }
        }
        Type::RawPointer { mutable, ty } => {
            Type::RawPointer { mutable: *mutable, ty: Box::new(substitute_generics(ty, substitutions)) }
        }
        Type::Tuple(items) => Type::Tuple(items.iter().map(|item| substitute_generics(item, substitutions)).collect()),
        Type::Array(args) => Type::Array(args.iter().map(|arg| substitute_generics(arg, substitutions)).collect()),
        Type::Slice(elem) => Type::Slice(Box::new(substitute_generics(elem, substitutions))),
        Type::Fn(params, ret, extern_abi, is_unsafe, is_move) => Type::Fn(
            params.iter().map(|param| substitute_generics(param, substitutions)).collect(),
            Box::new(substitute_generics(ret, substitutions)),
            extern_abi.clone(),
            *is_unsafe,
            *is_move,
        ),
        Type::Dim(dim) => match SUBSTITUTING.with(|stack| stack.borrow().last().cloned()) {
            // The same for a dimension (`N` ↦ `N + 1`).
            Some(name) => {
                let mut others = substitutions.clone();
                others.retain(|other, _| *other != name && !is_own_param(other));
                dims::substitute_dim(dim, &others)
            }
            None => dims::substitute_dim(dim, substitutions),
        },
        Type::Pack(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Type::Spread(name) => match substitutions.get(name) {
                        Some(Type::Pack(bound)) => {
                            out.extend(bound.iter().map(|item| substitute_generics(item, substitutions)))
                        }
                        Some(Type::Generic(other)) => out.push(Type::Spread(other.clone())),
                        _ => out.push(item.clone()),
                    },
                    other => out.push(substitute_generics(other, substitutions)),
                }
            }
            pack_type(out)
        }
        other => other.clone(),
    }
}

/// The type `path` names when it is a number, `bool`, `char` or `string`.
fn scalar_type(path: &[String]) -> Option<Type> {
    let [name] = path else { return None };
    match name.as_str() {
        "bool" => Some(Type::Bool),
        "char" => Some(Type::Char),
        "string" => Some(Type::String),
        name => IntWidth::from_name(name).map(Type::Int).or_else(|| FloatWidth::from_name(name).map(Type::Float)),
    }
}

fn receiver_from_param(param: &Param) -> Option<Receiver> {
    let Pat::Ident(name, _) = &param.pattern else {
        return None;
    };
    if name != "self" {
        return None;
    }
    match &param.ty {
        Ty::Borrow { mutable, .. } => Some(Receiver { mutable: *mutable, by_value: false }),
        Ty::Path(_, _) => Some(Receiver { mutable: false, by_value: true }),
        _ => None,
    }
}

/// The first method of `decl` a vtable cannot hold, and why: a call
/// through `dyn` passes the value's address and nothing about its type.
fn vtable_unsafe_method(decl: &ast::TraitDecl) -> Option<(String, &'static str)> {
    decl.methods.iter().find_map(|method| {
        let reason = match method.params.first() {
            Some(Param { pattern: Pat::Ident(name, _), ty, .. }) if name == "self" => {
                (!matches!(ty, Ty::Borrow { .. })).then_some("takes `self` by value")
            }
            _ => Some("has no `self` receiver"),
        };
        let reason = reason.or_else(|| (!method.generics.is_empty()).then_some("is generic")).or_else(|| {
            let mut types = method.params.iter().skip(1).map(|param| &param.ty).chain(method.return_ty.as_ref());
            types.any(ty_mentions_self).then_some("mentions `Self` outside its receiver")
        });
        reason.map(|reason| (method.name.clone(), reason))
    })
}

fn ty_mentions_self(ty: &Ty) -> bool {
    let is_self = |path: &[String]| path.first().is_some_and(|first| first == "Self");
    match ty {
        Ty::Path(path, _) => is_self(path),
        Ty::Generic { path, args, .. } => is_self(path) || args.iter().any(ty_mentions_self),
        Ty::Tuple(items, _) => items.iter().any(ty_mentions_self),
        Ty::Slice(ty, _) | Ty::Borrow { ty, .. } | Ty::RawPointer { ty, .. } => ty_mentions_self(ty),
        Ty::Array(args, _) => ty_mentions_self(&args[0]),
        Ty::Fn { params, return_ty, .. } => {
            params.iter().any(ty_mentions_self) || return_ty.as_deref().is_some_and(ty_mentions_self)
        }
        _ => false,
    }
}

/// The name `ty`'s methods are registered under, if it can have any.
pub fn target_type_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Struct(name, _) | Type::Enum(name, _) => Some(name.clone()),
        Type::Slice(_) => Some(SLICE_TYPE_NAME.to_string()),
        Type::Array(_) => Some(ARRAY_TYPE_NAME.to_string()),
        Type::Int(_) | Type::Float(_) | Type::Bool | Type::String | Type::Char | Type::Code => Some(ty.name()),
        _ => None,
    }
}

/// Whether `expr` makes the value it gives, which nothing else can see: a
/// method may change it before it is dropped.
fn is_temporary(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Call { .. } | Expr::MethodCall { .. } | Expr::AssociatedCall { .. } | Expr::StructLiteral { .. }
    )
}

/// Whether `&mut expr` borrows a value made there: `fill(&mut Vec::new())`.
fn is_new_value(expr: &Expr) -> bool {
    is_temporary(expr) || matches!(expr, Expr::Tuple(..) | Expr::Array(..) | Expr::ArrayRepeat { .. })
}

/// The one borrow that a borrow of a borrow comes to where it is looked
/// through: `&T` from a `&&T`, and `&mut T` only when every one is `&mut`.
fn single_borrow(ty: Type) -> Type {
    match ty {
        Type::Borrow { mutable, ty } if matches!(ty.as_ref(), Type::Borrow { .. }) => match single_borrow(*ty) {
            Type::Borrow { mutable: inner, ty } => Type::Borrow { mutable: mutable && inner, ty },
            other => other,
        },
        other => other,
    }
}

fn is_mutable_place(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    match expr {
        Expr::Ident(..) => lookup(program, &context.scopes, expr).is_some_and(|binding| binding.mutable),
        Expr::Field { base, .. } | Expr::Index { base, .. } => is_assignable_field_base(base, program, context),
        Expr::Unary { op: UnaryOp::Deref, expr: pointer, .. } => match pointer.as_ref() {
            Expr::Ident(..) => lookup(program, &context.scopes, pointer).is_some_and(|binding| {
                matches!(binding.ty, Type::Borrow { mutable: true, .. } | Type::RawPointer { mutable: true, .. })
                    || binding.mutable && program.boxed(&binding.ty).is_some()
            }),
            _ if boxed_place(pointer, program, context) => is_mutable_place(pointer, program, context),
            _ => false,
        },
        _ => false,
    }
}

/// Whether `expr` was inferred to be a `&mut` (`Some(true)`) or a `&`.
fn recorded_borrow(expr: &Expr, program: &Program) -> Option<bool> {
    match program.types.borrow().get(expr) {
        Some(Type::Borrow { mutable, .. }) => Some(*mutable),
        _ => None,
    }
}

fn is_assignable_field_base(expr: &Expr, program: &Program, context: &FunctionContext<'_>) -> bool {
    if program.seen_through.borrow().contains_key(expr) {
        return false;
    }
    match expr {
        Expr::Ident(..) => lookup(program, &context.scopes, expr).is_some_and(|binding| {
            matches!(binding.ty, Type::Borrow { mutable: true, .. })
                || (binding.mutable && !matches!(binding.ty, Type::Borrow { mutable: false, .. }))
        }),
        // A shared borrow read out of a place is as shared as one in a variable.
        Expr::Field { base, .. } | Expr::Index { base, .. } => {
            recorded_borrow(expr, program) != Some(false) && is_assignable_field_base(base, program, context)
        }
        Expr::Unary { op: UnaryOp::Deref, .. } => is_mutable_place(expr, program, context),
        // `self.inner_mut().items` is behind the `&mut` that the call returned.
        _ => recorded_borrow(expr, program) == Some(true),
    }
}

fn place_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name, _) => Some(name),
        Expr::Field { base, .. } | Expr::Index { base, .. } => place_name(base),
        _ => None,
    }
}

fn ty_span(ty: &Ty) -> Span {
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
        | Ty::Existential(_, span)
        | Ty::AssocBinding(_, _, span)
        | Ty::Borrow { span, .. }
        | Ty::RawPointer { span, .. }
        | Ty::Splice(_, span) => *span,
    }
}

fn pattern_span(pattern: &Pat) -> Span {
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

fn literal_type(literal: &Literal) -> Type {
    match literal {
        Literal::Int(_) => Type::Int(IntWidth::I64),
        Literal::Float(_) => Type::Float(FloatWidth::F64),
        Literal::Bool(_) => Type::Bool,
        Literal::String(_) => Type::String,
        Literal::Char(_) => Type::Char,
    }
}

/// RFC 0019, blocking calls: an `extern` call is opaque native code with no yield point, so a
/// direct one inside a spawned task can stall the whole worker pool.
/// `spawn_blocking` is the sanctioned fix, but the compiler cannot know
/// whether a given foreign function actually blocks — so this is a warning,
/// not an error (compilation still succeeds). An extern function declared
/// `#[nonblocking]` is exempt: the caller guarantees it never blocks (for
/// example, `std::net` marks its own O_NONBLOCK-guaranteed FFI calls this
/// way).
fn warn_blocking_calls_on_worker(expr: &Expr, program: &Program, reporter: &mut Reporter) {
    let mut finder = ExternCallFinder {
        extern_functions: &program.extern_functions,
        nonblocking_extern_functions: &program.nonblocking_extern_functions,
        builtin_spawn_blocking: !program.functions.contains_key("spawn_blocking"),
        found: Vec::new(),
    };
    finder.visit_expr(expr);
    for (name, span) in finder.found {
        reporter.push(Diagnostic::lint(
            "PACO-L0003",
            lints::BLOCKING_CALL_ON_WORKER,
            span,
            format!(
                "direct call to extern function `{name}` inside a spawned task may stall the worker pool; wrap it in `spawn_blocking`"
            ),
        ));
    }
}

struct ExternCallFinder<'a> {
    extern_functions: &'a HashSet<String>,
    nonblocking_extern_functions: &'a HashSet<String>,
    /// Whether `spawn_blocking` is the prelude's.
    builtin_spawn_blocking: bool,
    found: Vec<(String, Span)>,
}

impl ast::Visit for ExternCallFinder<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Call { callee, .. } = expr
            && self.builtin_spawn_blocking
            && matches!(callee.as_ref(), Expr::Ident(name, _) if name == "spawn_blocking")
        {
            return;
        }
        if let Expr::Call { callee, span, .. } = expr
            && let Expr::Ident(name, _) = callee.as_ref()
            && self.extern_functions.contains(name)
            && !self.nonblocking_extern_functions.contains(name)
        {
            self.found.push((name.clone(), *span));
        }
        ast::walk_expr(self, expr);
    }
}

fn unsupported_expr(feature: &str, span: Span, reporter: &mut Reporter) -> Type {
    reporter.push(Diagnostic::error("PACO-E0306", span, format!("expression is not supported yet: {feature}")));
    Type::Error
}

fn lookup(program: &Program, scopes: &[HashMap<LocalId, Binding>], expr: &Expr) -> Option<Binding> {
    let id = program.locals.expr(expr)?;
    scopes.iter().rev().find_map(|scope| scope.get(&id).cloned())
}

fn bind_local(pattern: &Pat, ty: Type, mutable: bool, program: &Program, context: &mut FunctionContext<'_>) {
    if let Some(id) = program.locals.pat(pattern) {
        let ty = match pattern {
            Pat::Ident(name, span) if !mutable => named::open_binding(ty, name, id, *span, program, context),
            _ => ty,
        };
        define_local(id, Binding { ty, mutable, closure: None, named_at: None }, program, context);
    }
}

fn define_local(id: LocalId, binding: Binding, program: &Program, context: &mut FunctionContext<'_>) {
    program.local_types.borrow_mut().insert(id, binding.ty.clone());
    context.scopes.last_mut().expect("every construct that binds names pushes a scope first").insert(id, binding);
}

/// `actual` as `expected` asks for it, where one of the implicit conversions
/// (spec §3 and §6) gives it: a `move fn` to `fn`, `&Box<T>` to `&T`, then to a
/// trait object.
/// Anything else comes back unchanged, for the caller's own mismatch check.
fn coerce(
    expr: &Expr,
    expected: &Type,
    actual: Type,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    program.coercions.borrow_mut().remove(expr);
    if actual == Type::Never && !type_has_foreign_generic(expected, &context.generics) {
        // It never gives a value, so any type will do.
        todo::expect(expr, expected, program);
        return expected.clone();
    }
    if expected.is_exclusive_fn()
        && let Type::Fn(params, ret, None, _, true) = actual
    {
        return Type::Fn(params, ret, None, false, false);
    }
    let actual = boxes::unbox_to(expr, expected, actual, program, context);
    let actual = arrays::view(expr, expected, actual, program);
    coerce_to_dyn(expr, expected, actual, program, context, reporter)
}

/// The kind of trait object `expected` is, its trait, and the type of the
/// value that `actual`, a pointer of the same sort, would hide behind it.
fn dyn_coercion<'t>(expected: &'t Type, actual: &'t Type) -> Option<(CoercionKind, &'t str, &'t Type)> {
    match (expected, actual) {
        (Type::Borrow { mutable, ty: target }, Type::Borrow { mutable: actual_mutable, ty: pointee })
            if mutable == actual_mutable =>
        {
            let Type::Dyn(trait_name) = target.as_ref() else { return None };
            match dyn_owner(pointee) {
                Some((BOX, held)) if held == trait_name => Some((CoercionKind::View, trait_name, pointee)),
                _ => Some((CoercionKind::Borrow, trait_name, pointee)),
            }
        }
        (Type::Struct(owner, _), Type::Struct(actual_owner, args)) if owner == actual_owner => {
            let (_, trait_name) = dyn_owner(expected)?;
            Some((CoercionKind::Owned, trait_name, args.first()?))
        }
        _ => None,
    }
}

/// `actual` as the trait object that `expected` asks for (spec §6): a pointer
/// to a type that satisfies the trait coerces to it, and `expr` is recorded
/// for code generation to attach the vtable.
fn coerce_to_dyn(
    expr: &Expr,
    expected: &Type,
    actual: Type,
    program: &Program,
    context: &FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let Some((kind, trait_name, pointee)) = dyn_coercion(expected, &actual) else { return actual };
    let coercion = Coercion { kind, trait_name: trait_name.to_string(), target: expected.clone() };
    if kind == CoercionKind::View {
        program.coercions.borrow_mut().insert(expr, coercion);
        return expected.clone();
    }
    if matches!(pointee, Type::Dyn(_) | Type::Generic(_) | Type::Error | Type::Unknown) {
        return actual;
    }
    let id = program.traits.get(trait_name).map_or(trait_name, |info| &info.id);
    if let Err(reason) = program.unmet(pointee, &Bound::plain(id), Some(context)) {
        let diagnostic = Diagnostic::error(
            "PACO-E0363",
            paco_syntax::parse::expr_span(expr),
            format!(
                "`{}` does not satisfy `{trait_name}`, so `{}` cannot coerce to `{}`",
                pointee.name(),
                actual.name(),
                expected.name()
            ),
        );
        reporter.push(match reason {
            Some(reason) => diagnostic.with_note(reason),
            None => diagnostic,
        });
        return expected.clone();
    }
    if matches!(pointee, Type::Slice(_)) {
        reporter.push(
            Diagnostic::error(
                "PACO-E0364",
                paco_syntax::parse::expr_span(expr),
                format!(
                    "`{}` cannot coerce to `{}`: a borrow of a slice carries its length",
                    actual.name(),
                    expected.name()
                ),
            )
            .with_note("a call through `dyn` passes only the value's address and the trait's arguments"),
        );
        return expected.clone();
    }
    let hidden = hidden_extent(pointee, program).or_else(|| hidden_block_extent(pointee, trait_name, id, program));
    if let Some(param) = hidden {
        reporter.push(
            Diagnostic::error(
                "PACO-E0364",
                paco_syntax::parse::expr_span(expr),
                format!(
                    "`{}` cannot coerce to `{}`: `{}` takes its extent `{param}` as a hidden argument",
                    actual.name(),
                    expected.name(),
                    pointee.name()
                ),
            )
            .with_note("a call through `dyn` passes only the value's address and the trait's arguments"),
        );
        return expected.clone();
    }
    program.coercions.borrow_mut().insert(expr, coercion);
    let names = program.traits.get(trait_name).map(|info| info.method_order.clone()).unwrap_or_default();
    let callee = Callee::Methods { on: pointee.clone(), names };
    record_generic_call(expr, callee, Vec::new(), paco_syntax::parse::expr_span(expr), program, context);
    expected.clone()
}

/// The parameter of `ty` whose value its methods take as a hidden `i64`
/// argument (spec §9): a `dim` parameter, or a `const` one that is not a
/// literal extent here. A parameter of the enclosing item counts, since an
/// instance may bind it to `Dyn`.
fn hidden_extent(ty: &Type, program: &Program) -> Option<String> {
    let (Type::Struct(name, args) | Type::Enum(name, args)) = ty else { return None };
    let (generics, kinds) = match (program.structs.get(name), program.enums.get(name)) {
        (Some(info), _) => (&info.generics, &info.kinds),
        (None, Some(info)) => (&info.generics, &info.kinds),
        (None, None) => return None,
    };
    generics
        .iter()
        .zip(kinds)
        .zip(args)
        .find(|((_, kind), arg)| is_hidden(**kind, arg))
        .map(|((name, _), _)| name.clone())
}

/// Whether a parameter of `kind` bound to `arg` is a hidden argument.
fn is_hidden(kind: ParamKind, arg: &Type) -> bool {
    let literal = |arg: &Type| matches!(arg, Type::Dim(Dim::Const(expr)) if expr.as_lit().is_some());
    match kind {
        ParamKind::Type => false,
        ParamKind::Dim => true,
        ParamKind::Const => !literal(arg),
        ParamKind::Pack => !matches!(arg, Type::Pack(items) if items.iter().all(literal)),
    }
}

/// [`hidden_extent`] for the methods that `ty` has for a trait: `N` of a block
/// on `Holder<(Cells<N>, f32)>` is no parameter of `Holder`.
fn hidden_block_extent(ty: &Type, trait_name: &str, trait_id: &str, program: &Program) -> Option<String> {
    let type_name = target_type_name(ty)?;
    program.traits.get(trait_name)?.method_order.iter().find_map(|method| {
        let name = match program.impl_for(ty, trait_id, &[]) {
            // One that the block leaves out is the trait's default, which takes none.
            Some((info, _)) => info.methods().find(|(name, _)| *name == method)?.1.clone(),
            None => method.clone(),
        };
        let key = (type_name.clone(), name);
        let params = program.block_params.get(&key)?;
        let mut bound = HashMap::new();
        if !traits::match_template(program.templates.get(&key)?, ty, &mut bound, program) {
            return None;
        }
        let hidden = |(name, kind): &&(String, ParamKind)| bound.get(name).is_some_and(|arg| is_hidden(*kind, arg));
        params.iter().find(hidden).map(|(name, _)| name.clone())
    })
}

fn compatible(actual: &Type, expected: &Type) -> bool {
    actual == expected
        || matches!(actual, Type::Unknown | Type::Error)
        || matches!(expected, Type::Unknown | Type::Error)
        || matches!((actual, expected), (Type::TypeValue(_), Type::TypeValue(_)))
        || match (actual, expected) {
            (Type::Struct(a, actual_args), Type::Struct(b, expected_args))
            | (Type::Enum(a, actual_args), Type::Enum(b, expected_args)) => {
                a == b
                    && actual_args.len() == expected_args.len()
                    && actual_args.iter().zip(expected_args).all(|(a, e)| compatible(a, e))
            }
            (Type::Tuple(actual_items), Type::Tuple(expected_items))
            | (Type::Array(actual_items), Type::Array(expected_items)) => {
                actual_items.len() == expected_items.len()
                    && actual_items.iter().zip(expected_items).all(|(a, e)| compatible(a, e))
            }
            (Type::Borrow { mutable: a, ty: actual }, Type::Borrow { mutable: e, ty: expected }) => {
                a == e && compatible(actual, expected)
            }
            _ => false,
        }
}

fn join_branch_types(left: &Type, right: &Type, known: &HashMap<String, Type>) -> Option<Type> {
    if let (Type::Fn(params, ret, None, false, a), Type::Fn(other_params, other_ret, None, false, b)) = (left, right)
        && a != b
        && params == other_params
        && ret == other_ret
    {
        return Some(Type::Fn(params.clone(), ret.clone(), None, false, false));
    }
    // A branch whose own type still carries an unresolved generic (an
    // existential from bare variant construction, marked `#`, or a plain
    // callee-own type parameter like `Vec::new()`'s `Vec<T>` that another
    // branch's concrete type can resolve) is not a real mismatch against a
    // branch that already settled on a concrete type.
    let unresolved = |ty: &Type| has_unbound_variant_param(ty) || type_has_foreign_generic(ty, known);
    if compatible(left, right) {
        Some(left.clone())
    } else if *left == Type::Never {
        Some(right.clone())
    } else if *right == Type::Never {
        Some(left.clone())
    } else if unresolved(left) || unresolved(right) {
        let mut substitutions = HashMap::new();
        if unify_type(left, right, &mut substitutions) && unify_type(right, left, &mut substitutions) {
            Some(substitute_generics(if unresolved(left) { right } else { left }, &substitutions))
        } else {
            None
        }
    } else {
        None
    }
}

fn recache(program: &Program, expr: &Expr, ty: &Type) {
    program.types.borrow_mut().insert(expr, ty.clone());
    refine_children(program, expr, ty);
}

fn refine_branch(program: &Program, expr: &Expr, target: &Type) {
    let cached = program.types.borrow().get(expr).cloned();
    let Some(cached) = cached else { return };
    if !has_unbound_variant_param(&cached) {
        return;
    }
    let mut substitutions = HashMap::new();
    if unify_type(&cached, target, &mut substitutions) {
        let refined = substitute_generics(&cached, &substitutions);
        program.types.borrow_mut().insert(expr, refined.clone());
        refine_children(program, expr, &refined);
    }
}

fn refine_children(program: &Program, expr: &Expr, target: &Type) {
    match expr {
        Expr::Comptime { expr, .. } => refine_branch(program, expr, target),
        Expr::Block(block) | Expr::Unsafe(block, _) => {
            if let Some(tail) = &block.tail {
                refine_branch(program, tail, target);
            }
        }
        Expr::If { then_branch, else_branch, .. } => {
            if let Some(tail) = &then_branch.tail {
                refine_branch(program, tail, target);
            }
            if let Some(else_branch) = else_branch {
                refine_branch(program, else_branch, target);
            }
        }
        Expr::Select { arms, default, .. } => {
            for tail in arms.iter().map(|arm| &arm.body).chain(default).filter_map(|body| body.tail.as_deref()) {
                refine_branch(program, tail, target);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                refine_branch(program, &arm.body, target);
            }
        }
        Expr::Loop { body, .. } => refine_breaks(program, body, target),
        Expr::Borrow { expr, .. } => {
            if let Type::Borrow { ty, .. } = target {
                refine_branch(program, expr, ty);
            }
        }
        Expr::Tuple(items, _) => {
            if let Type::Tuple(types) = target {
                for (item, ty) in items.iter().zip(types) {
                    refine_branch(program, item, ty);
                }
            }
        }
        Expr::Array(items, _) => {
            if let Some((elem, _)) = target.as_array() {
                items.iter().for_each(|item| refine_branch(program, item, elem));
            }
        }
        _ => {}
    }
}

fn has_unbound_variant_param(ty: &Type) -> bool {
    match ty {
        Type::Generic(name) => name.contains('#'),
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) | Type::Array(args) | Type::Pack(args) => {
            args.iter().any(has_unbound_variant_param)
        }
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => has_unbound_variant_param(ty),
        _ => false,
    }
}

impl Type {
    /// `[elem; len]`.
    pub fn array(elem: Type, len: Type) -> Type {
        Type::Array(vec![elem, len])
    }

    /// The element type and the length of a `[T; N]`.
    pub fn as_array(&self) -> Option<(&Type, &Type)> {
        match self {
            Type::Array(args) => Some((&args[0], &args[1])),
            _ => None,
        }
    }

    /// How many elements a `[T; N]` whose length is known holds.
    pub fn array_len(&self) -> Option<i64> {
        self.as_array().and_then(|(_, len)| arrays::known_len(len))
    }

    /// A `fn(..)` value without `move`: calling it needs exclusive access, and
    /// it may hold borrows.
    pub fn is_exclusive_fn(&self) -> bool {
        matches!(self, Type::Fn(_, _, None, _, false))
    }

    /// A human-readable name (`"Vec<i64>"`, `"&mut Foo"`, ...), used in
    /// diagnostics and by `comptime`'s `type_name`.
    pub fn name(&self) -> String {
        match self {
            Type::Int(width) => width.name().to_string(),
            Type::Float(width) => width.name().to_string(),
            Type::Bool => "bool".to_string(),
            Type::String => "string".to_string(),
            Type::Char => "char".to_string(),
            Type::Unit => "unit".to_string(),
            Type::Never => "never".to_string(),
            Type::Struct(name, args) | Type::Enum(name, args) if args.is_empty() => name.clone(),
            Type::Struct(name, args) | Type::Enum(name, args) => {
                let args = args.iter().map(Type::name).collect::<Vec<_>>().join(", ");
                format!("{name}<{args}>")
            }
            Type::Borrow { mutable, ty } if *mutable => format!("&mut {}", ty.name()),
            Type::Borrow { ty, .. } => format!("&{}", ty.name()),
            Type::RawPointer { mutable, ty } if *mutable => format!("*mut {}", ty.name()),
            Type::RawPointer { ty, .. } => format!("*const {}", ty.name()),
            Type::Dyn(name) => format!("dyn {}", display_name(name)),
            Type::Slice(ty) => format!("[]{}", ty.name()),
            Type::Array(args) => format!("[{}; {}]", args[0].name(), args[1].name()),
            Type::Tuple(items) => {
                format!("({})", items.iter().map(Type::name).collect::<Vec<_>>().join(", "))
            }
            Type::Fn(params, ret, extern_abi, is_unsafe, is_move) => format!(
                "{}{}{}fn({}) -> {}",
                if *is_move { "move " } else { "" },
                if *is_unsafe { "unsafe " } else { "" },
                extern_abi.as_deref().map_or(String::new(), |abi| format!("extern \"{abi}\" ")),
                params.iter().map(Type::name).collect::<Vec<_>>().join(", "),
                ret.name()
            ),
            Type::Generic(name) => display_name(name),
            Type::Dim(dim) => dim.to_string(),
            Type::Pack(items) => items.iter().map(Type::name).collect::<Vec<_>>().join(", "),
            Type::Spread(name) => format!("{name}..."),
            Type::TypeValue(_) => "type".to_string(),
            Type::Code => "Code".to_string(),
            Type::Unknown => "unknown".to_string(),
            Type::Error => "error".to_string(),
        }
    }
}

#[cfg(test)]
mod unify_alloc_tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct Counting;

    thread_local! {
        static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    }

    // SAFETY: every allocation and free goes unchanged to `System`, which
    // meets `GlobalAlloc`'s contract; counting touches only a const-initialised
    // thread-local `Cell<usize>`, which neither allocates nor panics.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
            // SAFETY: the caller meets `alloc`'s contract for `layout`, which
            // is `System.alloc`'s too.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller guarantees `ptr` came from this allocator with
            // `layout`, and every block this allocator hands out is `System`'s.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;

    #[test]
    fn unifying_dimension_pairs_allocates_nothing() {
        let m = ConstExpr::param("M");
        let k = ConstExpr::param("K");
        let pairs = [
            (
                Type::Dim(Dim::Const(ConstExpr::binary(DimOp::Mul, &m, &ConstExpr::lit(2)))),
                Type::Dim(Dim::Const(ConstExpr::lit(6))),
            ),
            (Type::Dim(Dim::Const(ConstExpr::binary(DimOp::Add, &m, &k))), Type::Dim(Dim::Const(ConstExpr::lit(8)))),
            (
                Type::Dim(Dim::Const(ConstExpr::binary(DimOp::Add, &m, &m))),
                Type::Dim(Dim::Const(ConstExpr::binary(DimOp::Mul, &ConstExpr::lit(2), &m))),
            ),
            (Type::Dim(Dim::Dyn), Type::Dim(Dim::Dyn)),
        ];
        let mut substitutions = HashMap::from([
            ("M".to_string(), Type::Dim(Dim::Const(ConstExpr::lit(3)))),
            ("K".to_string(), Type::Dim(Dim::Const(ConstExpr::lit(5)))),
        ]);
        for (expected, actual) in &pairs {
            assert!(unify_type(expected, actual, &mut substitutions));
        }
        let before = ALLOCATIONS.with(Cell::get);
        for index in 0..10_000 {
            let (expected, actual) = &pairs[index % pairs.len()];
            assert!(unify_type(expected, actual, &mut substitutions));
        }
        assert_eq!(ALLOCATIONS.with(Cell::get) - before, 0);
    }
}
