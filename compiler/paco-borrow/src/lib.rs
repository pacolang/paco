//! Ownership and move analysis for executable frontend features.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;
use std::rc::Rc;

use paco_resolve::{LocalId, Locals};

use paco_diag::{Applicability, Diagnostic, Edit, Reporter};
use paco_span::{Node, NodeId, NodeMap, NodeSet, Span};
use paco_syntax::ast::{
    self, BinaryOp, Block, ClosureParam, Expr, FnDecl, Item, LetStmt, Literal, MatchArm, Module, Pat, QuoteBody,
    SelectArm, SelectOperation, Stmt, Ty, UnaryOp, Visit, walk_expr,
};
use paco_syntax::generators::{GENERATOR, LENDING_GENERATOR};
use paco_types::{FunctionSig, Type, TypedModule};

mod closures;
mod lenders;
mod liveness;
mod places;
mod room;
mod scopes;
mod tasks;

use closures::{
    ClosureFrame, callee_type, check_closure, check_closure_result, check_closure_stores, check_value_call,
    closure_origins, declare_envs, escaped_env, value_call_origins,
};
use liveness::{HeldId, Liveness, Uses};
pub use tasks::{TaskLinks, TaskModule, TaskSummary, check_task_needs};
use tasks::{
    check_captures_crossing, check_cell_content, check_channel_crossing, check_result_crossing, check_sent_value,
    check_value_crossing,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BorrowError;

const TEMPORARY_BORROW_OWNER: &str = "<temporary>";

/// The result of [`analyze_module`]: for every scope-exit point in the
/// program, a `Block` whose end is reached or a `return`/`break`/`continue`,
/// the owned, droppable locals live at that point, in reverse declaration
/// order (per design.md's "MIR lowering does not re-derive
/// analysis from scratch" decision).
pub struct DropPlan<'a> {
    points: NodeMap<Vec<LocalId>>,
    tasks: TaskSummary,
    _module: PhantomData<&'a Module>,
}

impl<'a> DropPlan<'a> {
    /// What this module sends between tasks, for [`check_task_needs`].
    pub fn tasks(&self) -> &TaskSummary {
        &self.tasks
    }

    /// Locals to drop when control falls off the end of `block` normally.
    pub fn drops_at_block_end(&self, block: &Block) -> &[LocalId] {
        self.points.get(block).map_or(&[], Vec::as_slice)
    }

    /// Locals to drop at a `return`/`break`/`continue` expression, covering
    /// every scope the control transfer exits through.
    pub fn drops_at_control_transfer(&self, expr: &Expr) -> &[LocalId] {
        self.points.get(expr).map_or(&[], Vec::as_slice)
    }
}

/// Borrow-checks `module`, returning the same diagnostics as [`check_module`]
/// but also the computed [`DropPlan`].
pub fn analyze_module<'a>(module: &'a Module, reporter: &mut Reporter) -> Result<DropPlan<'a>, BorrowError> {
    analyze_module_with_imports(module, &[], reporter)
}

pub fn analyze_module_with_imports<'a>(
    module: &'a Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<DropPlan<'a>, BorrowError> {
    let typed = paco_types::infer_module_with_imports(module, imports, reporter).map_err(|_| BorrowError)?;
    analyze_typed_module(module, imports, &typed, reporter)
}

/// Borrow-checks `module` with the type checker's resolved types, which
/// decide whether an unannotated binding copies or moves.
pub fn analyze_typed_module<'a>(
    module: &'a Module,
    imports: &[(String, &Module)],
    typed: &TypedModule<'_>,
    reporter: &mut Reporter,
) -> Result<DropPlan<'a>, BorrowError> {
    let program = run_checks(module, imports, typed, reporter);
    if reporter.has_errors() {
        Err(BorrowError)
    } else {
        Ok(DropPlan { points: program.drops.into_inner(), tasks: program.tasks.into_inner(), _module: PhantomData })
    }
}

pub fn check_module(module: &Module, reporter: &mut Reporter) -> Result<(), BorrowError> {
    analyze_module(module, reporter).map(|_| ())
}

pub fn check_module_with_imports(
    module: &Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<(), BorrowError> {
    analyze_module_with_imports(module, imports, reporter).map(|_| ())
}

pub fn check_typed_module(
    module: &Module,
    imports: &[(String, &Module)],
    typed: &TypedModule<'_>,
    reporter: &mut Reporter,
) -> Result<TaskSummary, BorrowError> {
    analyze_typed_module(module, imports, typed, reporter).map(|plan| plan.tasks)
}

fn run_checks<'p>(
    module: &Module,
    imports: &[(String, &Module)],
    typed: &'p TypedModule<'p>,
    reporter: &mut Reporter,
) -> Program<'p> {
    let program = Program::new(module, imports, typed);
    let check_function = |function: &FnDecl, generics: &[_], reporter: &mut Reporter| {
        program.item.replace(tasks::item_key(function, typed));
        let callbacks = typed.lending_callbacks(function);
        let ids = callbacks.iter().filter_map(|(param, _)| program.locals.pat(&param.pattern));
        program.lending_callbacks.replace(ids.map(OwnerId::Local).collect());
        check_function(function, generics, &program, reporter);
        tasks::check_object_coercions(function, typed, &program, reporter);
    };
    for item in &module.items {
        match item {
            Item::Fn(function) => check_function(function, &[], reporter),
            Item::Struct(decl) => {
                check_constants(&decl.consts, &program, reporter);
                for method in &decl.methods {
                    check_function(method, &decl.generics, reporter);
                }
            }
            Item::Enum(decl) => {
                check_constants(&decl.consts, &program, reporter);
                for method in &decl.methods {
                    check_function(method, &decl.generics, reporter);
                }
            }
            Item::Methods(block) => {
                check_constants(&block.consts, &program, reporter);
                for method in &block.methods {
                    check_function(method, &block.generics, reporter);
                    if let Some(trait_ref) = &block.trait_ref {
                        lenders::check_trait_method(method, trait_ref, &program, reporter);
                    }
                }
            }
            Item::Const(decl) => check_constants(std::slice::from_ref(decl), &program, reporter),
            Item::Trait(_) | Item::Use(_) | Item::Extern(_) => {}
        }
    }
    program
}

/// What the type checker resolved each trait method call to, by the
/// call's receiver, or by its type when it has none.
struct TraitCalls<'t> {
    typed: &'t TypedModule<'t>,
    resolved: NodeMap<paco_types::TraitCall>,
    trait_paths: NodeSet,
    /// The paths to a constant that is a `string`.
    string_consts: NodeSet,
}

impl Visit for TraitCalls<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        if self.typed.const_path(expr).is_some() && self.typed.type_of(expr) == Some(&Type::String) {
            self.string_consts.insert(expr);
        }
        if let Some(call) = self.typed.trait_call(expr) {
            let key = match expr {
                Expr::MethodCall { receiver, .. } | Expr::Call { callee: receiver, .. } => receiver.node(),
                Expr::Binary { left, .. } => left.node(),
                Expr::AssociatedCall { ty, args, .. } if call.receiver_is_argument => {
                    self.trait_paths.insert(ty);
                    args.first().and_then(Node::node)
                }
                Expr::AssociatedCall { ty, .. } => ty.node(),
                _ => None,
            };
            if key.is_some() {
                self.resolved.insert(key, call.clone());
            }
        }
        walk_expr(self, expr);
    }
}

struct Program<'p> {
    typed: &'p TypedModule<'p>,
    /// The names the type checker has the methods of qualified blocks under, by type
    /// and by the name a call writes.
    block_methods: HashMap<(String, String), Vec<String>>,
    variant_names: HashSet<&'p str>,
    /// See [`TraitCalls`].
    trait_calls: Rc<NodeMap<paco_types::TraitCall>>,
    /// The types of the calls written `Trait::method(receiver, ..)`.
    /// The expressions used as what their boxes hold, and so typed, with the
    /// type each has itself.
    opened: Rc<NodeMap<paco_types::SeeThrough>>,
    /// The module declares a `Box` of its own.
    own_box: bool,
    trait_paths: Rc<NodeSet>,
    /// See [`TraitCalls`].
    string_consts: Rc<NodeSet>,
    /// What `room` has worked out, by type.
    reached: RefCell<HashMap<Type, Rc<room::Reach>>>,
    drops: RefCell<NodeMap<Vec<LocalId>>>,
    locals: Rc<Locals>,
    /// `stdlib::test`'s nine `#[builtin(assert)]`/`#[builtin(assert_eq)]`/etc.
    /// functions: their arguments are read, never consumed (like `print`'s),
    /// since the compiler's own replacement only compares and formats them.
    test_asserts: HashSet<String>,
    expr_types: Rc<NodeMap<Type>>,
    referent_matches: Rc<NodeSet>,
    value_calls: Rc<NodeSet>,
    borrowed_matches: Rc<NodeMap<bool>>,
    /// Expressions converted to a trait object where they are used.
    coerced: Rc<NodeSet>,
    /// Receivers and field bases used through `Rc`s and `Arc`s, and how many.
    seen_through: Rc<NodeMap<usize>>,
    /// Each union a field is taken from. Its fields share their memory.
    union_bases: Rc<NodeSet>,
    /// How each closure captures the outer locals it names.
    captures: Rc<NodeMap<paco_types::Captures>>,
    /// Each closure written in a call of `scope` or `Scope::spawn`.
    scope_roles: Rc<NodeMap<paco_types::ScopeRole>>,
    /// What `TypedModule::lending_callbacks` gives for the function being checked.
    lending_callbacks: RefCell<HashSet<OwnerId>>,
    /// The scopes each task closure may belong to, once its call is reached;
    /// `None` when one isn't known.
    task_scopes: RefCell<NodeMap<Option<Vec<Rc<scopes::OpenScope>>>>>,
    /// What the value of each block borrows, as found where its check ended.
    block_origins: RefCell<NodeMap<Vec<BorrowOrigin>>>,
    /// The number of `OwnerId::Closure` for each closure.
    envs: RefCell<NodeMap<u32>>,
    /// How many owners have a number.
    owners: Cell<u32>,
    /// Closures checked as code that another task runs.
    crossed: RefCell<NodeSet>,
    tasks: RefCell<TaskSummary>,
    /// What the value of each checked `loop` borrows, by its body.
    loop_values: RefCell<NodeMap<Vec<BorrowOrigin>>>,
    /// The function being checked, as `tasks` names it.
    item: RefCell<String>,
}

impl<'p> Program<'p> {
    /// Whether `call` is a `value(..)` that calls the value's `call` method.
    fn calls_value(&self, call: &Expr) -> bool {
        self.value_calls.contains(call)
    }

    fn new(module: &Module, imports: &[(String, &Module)], typed: &'p TypedModule<'p>) -> Self {
        let mut coerced = NodeSet::new();
        typed.coerced().for_each(|expr| coerced.insert(expr));
        let mut calls =
            TraitCalls { typed, resolved: NodeMap::new(), trait_paths: NodeSet::new(), string_consts: NodeSet::new() };
        calls.visit_module(module);
        let mut block_methods: HashMap<(String, String), Vec<String>> = HashMap::new();
        for (ty, method) in typed.method_names() {
            let base = ast::base_method_name(method);
            if base != method {
                block_methods.entry((ty.to_string(), base.to_string())).or_default().push(method.to_string());
            }
        }
        block_methods.values_mut().for_each(|names| names.sort());
        Self {
            typed,
            block_methods,
            variant_names: typed.variant_names().collect(),
            trait_calls: Rc::new(calls.resolved),
            opened: Rc::new(typed.opened().clone()),
            own_box: module.items.iter().any(|item| match item {
                Item::Struct(decl) => decl.name == paco_types::BOX,
                Item::Enum(decl) => decl.name == paco_types::BOX,
                _ => false,
            }),
            trait_paths: Rc::new(calls.trait_paths),
            string_consts: Rc::new(calls.string_consts),
            locals: Rc::new(paco_resolve::resolve_locals([module])),
            test_asserts: test_asserts(module, imports),
            expr_types: Rc::clone(typed.expr_types()),
            referent_matches: Rc::new(typed.referent_matches().clone()),
            value_calls: Rc::new(typed.value_calls().clone()),
            borrowed_matches: Rc::new(typed.borrowed_matches().clone()),
            coerced: Rc::new(coerced),
            seen_through: Rc::new(typed.seen_through().clone()),
            union_bases: Rc::new(typed.union_bases().clone()),
            captures: Rc::new(typed.captures().clone()),
            scope_roles: Rc::new(typed.scope_roles().clone()),
            tasks: RefCell::new(TaskSummary::new(module, typed)),
            reached: RefCell::default(),
            drops: RefCell::default(),
            lending_callbacks: RefCell::default(),
            task_scopes: RefCell::default(),
            block_origins: RefCell::default(),
            envs: RefCell::default(),
            owners: Cell::default(),
            crossed: RefCell::default(),
            loop_values: RefCell::default(),
            item: RefCell::default(),
        }
    }

    /// `method` of the type `name`; `site` is the receiver of the call, or the
    /// type an associated call names.
    fn method(&self, name: &str, method: &str, site: Option<NodeId>) -> Option<&'p FunctionSig> {
        let get = |method: &str| self.typed.method(name, method);
        let resolved = self.trait_calls.get(site).filter(|call| call.method == method);
        // The body a trait gives the method, which the type inherits.
        let inherited = || self.typed.trait_method(&resolved.filter(|call| call.inherits.is_some())?.trait_id, method);
        resolved.and_then(|call| get(call.target.as_deref()?)).or_else(inherited).or_else(|| get(method)).or_else(
            || self.block_methods.get(&(name.to_string(), method.to_string()))?.iter().find_map(|key| get(key)),
        )
    }

    /// Whether `Self` is the borrow `receiver` gives, in the default method the
    /// call runs: a `&mut I` is an iterator, so `(&mut it).take(2)` moves the
    /// borrow and leaves `it` where it is.
    fn takes_borrow_as_self(&self, receiver: &Expr, method: &str) -> bool {
        self.trait_calls.get(receiver).is_some_and(|call| {
            call.method == method && matches!(call.inherits, Some(Type::Borrow { mutable: true, .. }))
        })
    }

    /// The imported function that `module::function(..)` calls, which parses
    /// like a call of a type's.
    fn module_function(&self, ty: &Ty, function: &str) -> Option<&'p FunctionSig> {
        let Ty::Path(path, _) = ty else { return None };
        self.typed.function(&format!("{}::{function}", path.join("::")))
    }

    /// `function` as `ty::function(..)` calls it.
    fn associated(&self, ty: &Ty, function: &str) -> Option<&'p FunctionSig> {
        self.method(&type_name(ty)?, function, ty.node())
    }

    /// The receiver and arguments of `Trait::method(receiver, ..)`, which is
    /// checked as `receiver.method(..)`.
    fn trait_path_receiver<'e>(&self, ty: &Ty, args: &'e [Expr]) -> Option<(&'e Expr, &'e [Expr])> {
        self.trait_paths.contains(ty).then(|| args.split_first())?
    }

    /// What `expr`, an owned `Box` that auto-dereference goes through, holds.
    /// Like a borrow, that lets nothing be moved out.
    fn opens_owned_box(&self, expr: &Expr) -> bool {
        self.opened.get(expr).is_some_and(|seen| !matches!(seen.raw, Type::Borrow { .. }))
    }

    /// Whether `expr` is a `Box` this expression can own, so that `*expr` may
    /// move the value out of it.
    fn is_box(&self, expr: &Expr) -> bool {
        self.expr_types.get(expr).is_some_and(|ty| self.boxes(ty))
    }

    fn boxes(&self, ty: &Type) -> bool {
        matches!(ty, Type::Struct(name, _) if name == paco_types::BOX) && !self.own_box
    }

    /// The trait of `expr`, a `dyn Trait`, a `Box`, `Rc` or `Arc` of a `dyn Trait` or a
    /// borrow of one, when `method` is the trait's and not the pointer's.
    fn object_trait(&self, expr: &Expr, method: &str) -> Option<&str> {
        let mut ty = used_type(expr, self)?;
        while let Type::Borrow { ty: referent, .. } = ty {
            ty = referent;
        }
        if let Type::Dyn(name) = ty {
            return Some(name);
        }
        let (owner, name) = paco_types::dyn_owner(ty)?;
        (owner == paco_types::BOX || !matches!(method, "clone" | "strong_count")).then_some(name)
    }
}

/// The functions of `stdlib::test` that `Program::test_asserts` describes, by
/// the names this module calls them by.
fn test_asserts(module: &Module, imports: &[(String, &Module)]) -> HashSet<String> {
    const TEST_ASSERT_BUILTINS: &[&str] = &[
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
    let is_assert = |function: &FnDecl| {
        function.attrs.iter().any(|attr| {
            attr.name == "builtin"
                && matches!(attr.args.first(), Some(ast::AttributeArg::Path(path, _))
                    if path.len() == 1 && TEST_ASSERT_BUILTINS.contains(&path[0].as_str()))
        })
    };
    let modules = std::iter::once(("", module)).chain(imports.iter().map(|(name, module)| (name.as_str(), *module)));
    let functions = modules.flat_map(|(qualifier, module)| {
        module.items.iter().filter_map(move |item| match item {
            Item::Fn(function) => Some((qualifier, function)),
            _ => None,
        })
    });
    functions
        .filter(|(_, function)| is_assert(function))
        .map(|(qualifier, function)| match qualifier {
            "" => function.name.clone(),
            _ => format!("{qualifier}::{}", function.name),
        })
        .collect()
}

#[derive(Clone, Debug)]
struct BindingState {
    id: OwnerId,
    name: String,
    copy: bool,
    ty: Option<Type>,
    moved_at: Option<Span>,
    move_count: usize,
    /// It was moved on some paths only: its drop still runs on the others.
    maybe_kept: bool,
    /// Where its drop runs a `drop` method that may use what it borrows.
    drop_uses: Option<Span>,
    borrows: Vec<BorrowOrigin>,
}

impl BindingState {
    /// Whether a value whose drop would use its borrows is gone by `position`,
    /// moved on every path, so that its scope no longer drops it.
    fn is_released(&self, position: usize) -> bool {
        self.drop_uses.is_some()
            && !self.maybe_kept
            && self.moved_at.is_some_and(|moved_at| moved_at.start() < position)
    }
}

/// What may hold borrows, and be borrowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum OwnerId {
    /// A variable of the program.
    Local(LocalId),
    /// The temporaries that a `for` keeps until it ends, by its cursor.
    LoopTemporaries(LocalId),
    /// What a closure captured.
    Closure(u32),
    /// What a parameter of a closure was given.
    Argument(u32),
    /// The tasks of a `scope`.
    Tasks(u32),
}

/// The place a borrow is of: a local, and the fields that lead from it to the
/// part that is borrowed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Owner {
    id: Option<OwnerId>,
    name: String,
    path: Vec<String>,
    /// The local holding the `&mut` that the borrow went through. It is `id`
    /// itself for the part of that local's referent that is borrowed, which
    /// stays borrowed only while the local is used and may outlive it. That
    /// local may also hold a `&`, when what it points to is no local here.
    via: Option<OwnerId>,
    /// Whether `id` is a reference and the borrow is of that local itself, as
    /// in `&reference`, and not of what it points to.
    is_reference: bool,
}

impl Owner {
    /// All of a local.
    fn local(id: Option<OwnerId>, name: String) -> Self {
        Self { id, name, path: Vec::new(), via: None, is_reference: false }
    }

    fn temporary() -> Self {
        Self::local(None, TEMPORARY_BORROW_OWNER.to_string())
    }

    /// Whether the two places share memory: one is the other, or holds it. Each
    /// temporary is a value of its own.
    fn overlaps(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && !self.is_temporary()
            && self.path.iter().zip(&other.path).all(|(left, right)| left == right)
            && !self.is_told_apart_by_via(other)
    }

    /// Whether both were reached through the same `&mut`. What each borrows of
    /// it is recorded apart and is more exact than the whole value behind it.
    fn is_told_apart_by_via(&self, other: &Self) -> bool {
        self.via.is_some() && self.via == other.via && self.id != self.via
    }

    /// Whether this is what a reference local points to, not the local: a
    /// borrow of it may outlive the local.
    fn is_referent(&self) -> bool {
        self.id.is_some() && self.id == self.via
    }

    /// The place as it is written, `self.items`.
    fn place(&self) -> String {
        std::iter::once(&self.name).chain(&self.path).map(String::as_str).collect::<Vec<_>>().join(".")
    }

    /// A value that no variable owns and that its statement drops.
    fn is_temporary(&self) -> bool {
        self.id.is_none() && self.is_unnamed()
    }

    /// A temporary, or one that a `for` keeps until it ends.
    fn is_unnamed(&self) -> bool {
        matches!(self.id, None | Some(OwnerId::LoopTemporaries(_))) && self.name == TEMPORARY_BORROW_OWNER
    }
}

/// A borrow that a value holds. It is in use while its holder is.
#[derive(Clone, Debug)]
struct BorrowOrigin {
    owner: Owner,
    mutable: bool,
    /// Where the borrow was taken, for the "first borrow is here" label.
    created_at: Span,
    field_path: Option<Vec<String>>,
}

#[derive(Debug, Default)]
struct LoopExits {
    /// How many borrows temporaries held when the loop started.
    kept_at_entry: usize,
    breaks: Vec<OwnershipState>,
    continues: Vec<OwnershipState>,
    /// What the values of its `break`s borrow.
    values: Vec<BorrowOrigin>,
}

#[derive(Clone, Debug)]
struct OwnershipState {
    locals: Rc<Locals>,
    union_bases: Rc<NodeSet>,
    scopes: Vec<HashMap<OwnerId, BindingState>>,
    /// Bindings per scope, in declaration order — parallel to `scopes`,
    /// which is unordered. Needed to emit destructor calls in reverse
    /// declaration order (spec.md's RAII drop-order requirement).
    scope_order: Vec<Vec<OwnerId>>,
    /// The source span of each scope, parallel to `scopes`, so a "dropped
    /// here" label can point at the end of the owner's scope.
    scope_spans: Vec<Span>,
    reachable: bool,
    current_statement: usize,
    /// What the function uses from each point on.
    liveness: Rc<Liveness>,
    /// What is used from the start of the code being checked on: a statement,
    /// or a branch that isn't a block.
    live: Rc<Uses>,
    /// What an operand still borrows through a variable that has had another
    /// value since.
    replaced: HashMap<HeldId, Vec<BorrowOrigin>>,
    temporary_borrows: Vec<BorrowOrigin>,
    /// The `&mut` receivers of the calls whose arguments are running.
    read_late: Vec<(OwnerId, Span)>,
    /// What the temporaries of the statements being checked hold, when dropping
    /// them uses it.
    kept: Vec<BorrowOrigin>,
    /// The function values being called, while their arguments run. One may be
    /// called again there, but not moved or assigned.
    called: Vec<BorrowOrigin>,
    /// Scope-stack depth (`scopes.len()`) at each enclosing loop's entry, so
    /// `break`/`continue` only drop locals declared inside that loop body.
    loop_boundaries: Vec<usize>,
    /// The states reaching each enclosing loop's `break`s and `continue`s,
    /// parallel to `loop_boundaries`. Shared, so a branch's clone of the
    /// state records into the same loop.
    loop_exits: Vec<Rc<RefCell<LoopExits>>>,
    return_body: Option<NodeId>,
    /// The body is of an `iter fn` whose items don't borrow the generator.
    yields_detached: bool,
    /// Type names that are `Copy` here beyond the built-in ones: derived
    /// user types and the function's `Copy`-bounded generic parameters.
    copy_names: Rc<HashSet<String>>,
    /// The traits each type parameter in scope is bounded by, in order.
    bounds: Rc<HashMap<String, Vec<String>>>,
    /// The closure whose body this is, if any.
    closure: Option<Rc<ClosureFrame>>,
    /// The `scope` calls whose closures this code is in, outermost first.
    open_scopes: Vec<Rc<scopes::OpenScope>>,
    withheld: Rc<lenders::Withheld>,
}

impl OwnershipState {
    fn new(program: &Program, copy_names: Rc<HashSet<String>>, bounds: Rc<HashMap<String, Vec<String>>>) -> Self {
        Self {
            locals: program.locals.clone(),
            union_bases: program.union_bases.clone(),
            copy_names,
            bounds,
            scopes: Vec::new(),
            scope_order: Vec::new(),
            scope_spans: Vec::new(),
            reachable: true,
            current_statement: 0,
            liveness: Rc::default(),
            live: Rc::default(),
            replaced: HashMap::new(),
            temporary_borrows: Vec::new(),
            read_late: Vec::new(),
            kept: Vec::new(),
            called: Vec::new(),
            loop_boundaries: Vec::new(),
            loop_exits: Vec::new(),
            return_body: None,
            yields_detached: false,
            closure: None,
            open_scopes: Vec::new(),
            withheld: Rc::default(),
        }
    }
}

impl OwnershipState {
    fn push_scope(&mut self, span: Span) {
        self.scopes.push(HashMap::new());
        self.scope_order.push(Vec::new());
        self.scope_spans.push(span);
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.scope_order.pop();
        self.scope_spans.pop();
    }

    /// Declares a local that has no name in the source.
    fn define_hidden(&mut self, owner: Owner) {
        if let (Some(id), Some(scope)) = (owner.id, self.scopes.last_mut()) {
            let name = owner.name;
            scope.insert(
                id,
                BindingState {
                    id,
                    name,
                    copy: true,
                    ty: None,
                    moved_at: None,
                    move_count: 0,
                    maybe_kept: false,
                    drop_uses: None,
                    borrows: Vec::new(),
                },
            );
        }
    }

    /// Declares a local of type `ty`.
    fn define(&mut self, pattern: &Pat, ty: Option<Type>, borrows: Vec<BorrowOrigin>) {
        let (Some(id), Pat::Ident(name, _) | Pat::Binding { name, .. }) = (self.locals.pat(pattern), pattern) else {
            return;
        };
        let copy = ty.as_ref().is_some_and(|ty| is_copy(ty, &self.copy_names));
        self.define_binding(OwnerId::Local(id), name.clone(), copy, ty, borrows);
    }

    /// Adds the owner of what no variable of the program owns.
    fn define_owner(&mut self, owner: Owner) {
        if let Some(id) = owner.id {
            self.define_binding(id, owner.name, false, None, Vec::new());
        }
    }

    fn define_binding(&mut self, id: OwnerId, name: String, copy: bool, ty: Option<Type>, borrows: Vec<BorrowOrigin>) {
        if let Some(scope) = self.scopes.last_mut() {
            let binding = BindingState {
                id,
                name,
                copy,
                ty,
                moved_at: None,
                move_count: 0,
                maybe_kept: false,
                drop_uses: None,
                borrows,
            };
            scope.insert(id, binding);
            if let Some(order) = self.scope_order.last_mut() {
                order.push(id);
            }
        }
    }

    /// Goes to the point where `expr` starts.
    fn start(&mut self, expr: &Expr) {
        if let Some(live) = self.liveness.before(expr) {
            self.live = live.clone();
            self.replaced.retain(|held, _| live.held_at(held).is_some());
        }
    }

    /// The use of an operand that has read the value the variable `id` has now.
    fn held(&self, id: OwnerId) -> Option<Span> {
        self.live.held(id).find(|(held, _)| !self.replaced.contains_key(held)).map(|(_, span)| span)
    }

    /// Keeps what the variable `id` borrows for the operands that have read it,
    /// before it has another value.
    fn keep_replaced(&mut self, id: Option<OwnerId>) {
        let Some(binding) = self.binding_by_id(id) else { return };
        let borrows = binding.borrows.clone();
        for (held, _) in self.live.clone().held(binding.id) {
            self.replaced.entry(held).or_insert_with(|| borrows.clone());
        }
    }

    /// Each borrow that an operand holds through a variable with another value
    /// now, and that operand.
    fn replaced_in_use(&self) -> impl Iterator<Item = (OwnerId, &BorrowOrigin, Span)> {
        let in_use =
            self.replaced.iter().filter_map(|(held, borrows)| Some((held.1, borrows, self.live.held_at(held)?)));
        in_use.flat_map(|(id, borrows, span)| borrows.iter().map(move |borrow| (id, borrow, span)))
    }

    /// The last use of what `holder` borrows, on any path from here. Each way
    /// out of its scope, a panic included, runs its drop.
    fn last_use(&self, holder: &BindingState) -> Option<Span> {
        match holder.id {
            OwnerId::Local(_) => holder
                .drop_uses
                .filter(|_| !holder.is_released(self.current_statement))
                .or_else(|| self.live.variable(holder.id))
                .or_else(|| self.held(holder.id))
                .or_else(|| self.read_late.iter().find(|(id, _)| *id == holder.id).map(|(_, span)| *span)),
            _ => Some(holder.borrows.first()?.created_at),
        }
    }

    fn id(&self, expr: &Expr) -> Option<OwnerId> {
        self.locals.expr(expr).map(OwnerId::Local)
    }

    fn owner(&self, expr: &Expr) -> Owner {
        let name = match expr {
            Expr::Ident(name, _) => name.clone(),
            _ => String::new(),
        };
        Owner::local(self.get(expr).map(|binding| binding.id), name)
    }

    /// The place `expr` is, when it starts from a local.
    fn place(&self, expr: &Expr) -> Option<Owner> {
        let mut owner = self.owner(place_root(expr)?);
        extend_place_path(expr, &self.union_bases, &mut owner.path);
        Some(owner)
    }

    fn binding_by_id(&self, id: Option<OwnerId>) -> Option<&BindingState> {
        let id = id?;
        self.scopes.iter().rev().find_map(|scope| scope.get(&id))
    }

    fn binding_by_id_mut(&mut self, id: Option<OwnerId>) -> Option<&mut BindingState> {
        let id = id?;
        self.scopes.iter_mut().rev().find_map(|scope| scope.get_mut(&id))
    }

    /// The span of the scope that owns `id`, whose end is where the binding is
    /// dropped.
    fn binding_scope_span(&self, id: Option<OwnerId>) -> Option<Span> {
        let id = id?;
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find(|(_, scope)| scope.contains_key(&id))
            .and_then(|(index, _)| self.scope_spans.get(index).copied())
    }

    /// The place of `id` in the order of declaration, which drops follow
    /// backwards: its scope, and its place in it.
    fn declared_at(&self, id: OwnerId) -> Option<(usize, usize)> {
        let scope = self.scopes.iter().rposition(|scope| scope.contains_key(&id))?;
        Some((scope, self.scope_order[scope].iter().position(|declared| *declared == id).unwrap_or(0)))
    }

    fn get(&self, expr: &Expr) -> Option<&BindingState> {
        self.binding_by_id(self.id(expr))
    }

    fn get_mut(&mut self, expr: &Expr) -> Option<&mut BindingState> {
        self.binding_by_id_mut(self.id(expr))
    }
}

/// `owner` holds the generic parameters of the block `function` is declared in,
/// whose bounds hold in it and in no other block of the same type.
fn check_function(function: &FnDecl, owner: &[ast::GenericParam], program: &Program, reporter: &mut Reporter) {
    if function.is_unread {
        return;
    }
    let mut copy_names = program.typed.copy_types().clone();
    copy_names.extend(ast::copy_bounded(&function.generics));
    copy_names.extend(ast::copy_bounded(owner));
    let bounds = owner.iter().chain(&function.generics).map(|param| (param.name.clone(), ast::bound_names(param)));
    let mut state = OwnershipState::new(program, Rc::new(copy_names), Rc::new(bounds.collect()));
    state.yields_detached = function.is_iter && !program.typed.lending().contains(function);
    state.push_scope(function.body.span);
    for param in &function.params {
        state.define(&param.pattern, param_type(param, program), Vec::new());
    }
    state.liveness = Rc::new(Liveness::of_block(&function.body, program));
    for param in &function.params {
        keep_until_drop(&param.pattern, after_span(function.body.span), program, &mut state);
    }
    check_lifetime_signature(function, reporter);
    state.withheld = Rc::new(lenders::Withheld::of(function, program));
    if function.return_ty.is_some() {
        state.return_body = function.body.node();
        consume_block(&function.body, program, &mut state, reporter);
    } else {
        check_block(&function.body, program, &mut state, reporter);
    }
}

/// An initializer moves its value into the constant. The bindings of a
/// `comptime` block in it follow the rules of any other local.
fn check_constants(constants: &[ast::ConstDecl], program: &Program, reporter: &mut Reporter) {
    for constant in constants {
        let copy_names = Rc::new(program.typed.copy_types().clone());
        let mut state = OwnershipState::new(program, copy_names, Rc::new(HashMap::new()));
        state.liveness = Rc::new(Liveness::of_expr(&constant.value, program));
        state.push_scope(constant.span);
        consume_expr(&constant.value, program, &mut state, reporter);
    }
}

fn check_lifetime_signature(function: &FnDecl, reporter: &mut Reporter) {
    let Some(Ty::Borrow { lifetime: None, span, .. }) = &function.return_ty else { return };
    let borrowed_params = function.params.iter().filter(|param| matches!(param.ty, Ty::Borrow { .. })).count();
    // What a method returns follows `self` when it borrows it.
    let follows_self = lenders::has_self(function) && matches!(function.params[0].ty, Ty::Borrow { .. });
    if borrowed_params > 1 && !follows_self {
        reporter.push(Diagnostic::error(
            "PACO-E0603",
            *span,
            format!(
                "ambiguous returned reference lifetime in `{}`; add an explicit `'a` lifetime annotation",
                function.name
            ),
        ));
    }
}

/// A borrow that escapes its owner (`PACO-E0601`), with a label at the place
/// the owner is dropped when one is known.
fn escaped_borrow(name: &str, span: Span, drop_span: Option<Span>) -> Diagnostic {
    let diagnostic = Diagnostic::error("PACO-E0601", span, borrow_outlives_owner_message(name));
    if name == TEMPORARY_BORROW_OWNER {
        return diagnostic;
    }
    match drop_span {
        Some(drop_span) => diagnostic.with_secondary(drop_span, format!("`{name}` is dropped here")),
        None => diagnostic,
    }
}

/// `origin` leaving its owner, which is dropped at `drop_span`.
fn escaped_origin(origin: &BorrowOrigin, span: Span, drop_span: Option<Span>) -> Diagnostic {
    if origin.owner.is_env() {
        return escaped_env(span, origin.created_at);
    }
    escaped_borrow(&origin.owner.name, span, drop_span)
}

/// The borrows that `value`, the last expression of the innermost scope, takes
/// out of it, and those whose owner ends with the scope: one of its locals or
/// a temporary of `value`.
fn split_ended(
    origins: Vec<BorrowOrigin>,
    value: &Expr,
    state: &OwnershipState,
) -> (Vec<BorrowOrigin>, Vec<BorrowOrigin>) {
    let value = expr_span(value);
    let ending = state.scopes.last().expect("the scope of `value` is open");
    origins.into_iter().partition(|origin| {
        let owner = &origin.owner;
        if owner.is_temporary() {
            // One made before this scope lives until its own statement ends.
            return !(value.start()..value.end()).contains(&origin.created_at.start());
        }
        owner.is_referent() || owner.id.is_none_or(|id| !ending.contains_key(&id))
    })
}

fn borrow_outlives_owner_message(name: &str) -> String {
    if name == TEMPORARY_BORROW_OWNER {
        "borrow of temporary value cannot outlive its owner".to_string()
    } else {
        format!("borrow of local `{name}` cannot outlive its owner")
    }
}

fn check_return_borrow_escape(value: &Expr, program: &Program, state: &OwnershipState, reporter: &mut Reporter) {
    if let Some(frame) = &state.closure {
        check_closure_result(frame, value, program, state, reporter);
        return;
    }
    let origins = borrow_origins_from_expr(value, program, state);
    for origin in &origins {
        if origin_is_local(origin, state) {
            let drop_span = state.binding_scope_span(origin.owner.id).map(end_of_span);
            reporter.push(escaped_origin(origin, expr_span(value), drop_span));
            return;
        }
    }
    lenders::check_returned(&origins, value, state, reporter);
}

/// `result?` returns the error, which may hold a borrow of its own.
fn check_returned_error(result: &Expr, program: &Program, state: &OwnershipState, reporter: &mut Reporter) {
    if let Some(Type::Enum(_, args)) = program.expr_types.get(result)
        && args.get(1).is_some_and(|error| program.type_holds(error))
    {
        check_return_borrow_escape(result, program, state, reporter);
    }
}

/// Whether `binding` is a reference to something that is not a local here. A
/// borrow stored in a field of what it points to doesn't say where it points.
fn binding_is_reference(binding: &BindingState) -> bool {
    matches!(binding.ty, Some(Type::Borrow { .. })) && binding.borrows.iter().all(|borrow| borrow.field_path.is_some())
}

fn origin_is_local(origin: &BorrowOrigin, state: &OwnershipState) -> bool {
    origin.owner.is_temporary()
        || origin.owner.is_reference
        || !origin.owner.is_referent()
            && state.binding_by_id(origin.owner.id).is_some_and(|binding| !binding_is_reference(binding))
}

/// Reports a borrow of a local of the innermost scope, which ends with `end`,
/// that a local outside it still uses.
fn check_scope_end_escapes(end: impl Node, scope_span: Span, state: &OwnershipState, reporter: &mut Reporter) {
    if let Some((dying, outer)) = state.scopes.split_last() {
        check_escapes(dying, outer, state.liveness.after(end), &state.read_late, scope_span, reporter);
    }
}

/// The same for a jump out of each scope from `depth` on. `after` is what is
/// used where it goes.
fn check_jump_escapes(depth: usize, after: Option<&Rc<Uses>>, state: &OwnershipState, reporter: &mut Reporter) {
    // A `return` runs the drops of this function only.
    let first = if after.is_some() { 0 } else { depth };
    for dying in depth..state.scopes.len() {
        let outer = &state.scopes[first..dying];
        check_escapes(&state.scopes[dying], outer, after, &state.read_late, state.scope_spans[dying], reporter);
    }
}

fn check_escapes(
    dying: &HashMap<OwnerId, BindingState>,
    outer_scopes: &[HashMap<OwnerId, BindingState>],
    after: Option<&Rc<Uses>>,
    read_late: &[(OwnerId, Span)],
    scope_span: Span,
    reporter: &mut Reporter,
) {
    if dying.is_empty() {
        return;
    }
    for scope in outer_scopes {
        let mut holders: Vec<_> = scope.values().collect();
        holders.sort_by(|left, right| left.name.cmp(&right.name));
        for binding in holders {
            let holder = &binding.name;
            let Some(borrow) = binding.borrows.iter().find(|borrow| {
                !borrow.owner.is_referent() && borrow.owner.id.is_some_and(|id| dying.contains_key(&id))
            }) else {
                continue;
            };
            if after.is_some_and(|uses| uses.variable(binding.id).is_some())
                || read_late.iter().any(|(id, _)| *id == binding.id)
            {
                if borrow.owner.is_env() {
                    reporter.push(escaped_env(borrow.created_at, borrow.created_at));
                    continue;
                }
                push_once(reporter, stored_past_scope(&borrow.owner, holder, scope_span));
            }
        }
    }
}

/// Reports what another way out of the same scope may have reported.
fn push_once(reporter: &mut Reporter, diagnostic: Diagnostic) {
    if !reporter.diagnostics().contains(&diagnostic) {
        reporter.push(diagnostic);
    }
}

/// A borrow of `owner`, which the scope at `scope_span` drops, that a variable
/// outside it keeps.
fn stored_past_scope(owner: &Owner, holder: &str, scope_span: Span) -> Diagnostic {
    if owner.is_unnamed() {
        let message = format!("borrow of temporary value is stored in `{holder}`, which outlives it");
        return Diagnostic::error("PACO-E0602", scope_span, message);
    }
    let name = &owner.name;
    let message = format!(
        "borrow of local `{name}` is stored in `{holder}`, which outlives it; `{name}` is dropped at the end of this scope"
    );
    Diagnostic::error("PACO-E0602", scope_span, message)
        .with_secondary(end_of_span(scope_span), format!("`{name}` is dropped here"))
}

fn place_root(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Ident(..) => Some(expr),
        Expr::Field { base, .. } | Expr::Index { base, .. } => place_root(base),
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => place_root(expr),
        _ => None,
    }
}

/// Appends the fields that lead from the local `expr` starts from to `expr`,
/// up to the first index: which element an index names isn't known, so all
/// that is reached through one counts as the whole collection, and so does a
/// field of one of the `unions`. Returns whether the path leads to `expr`.
fn extend_place_path(expr: &Expr, unions: &NodeSet, path: &mut Vec<String>) -> bool {
    match expr {
        Expr::Field { base, field, .. } => {
            let exact = extend_place_path(base, unions, path) && !unions.contains(base.as_ref());
            if exact {
                path.push(field.clone());
            }
            exact
        }
        Expr::Index { base, .. } => {
            extend_place_path(base, unions, path);
            false
        }
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => extend_place_path(expr, unions, path),
        _ => true,
    }
}

/// Whether a place path reads through an index, which makes moving out of it
/// a move from a collection element rather than from a local.
fn place_has_index(expr: &Expr) -> bool {
    match expr {
        Expr::Index { .. } => true,
        Expr::Field { base, .. } => place_has_index(base),
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => place_has_index(expr),
        _ => false,
    }
}

/// Whether a type declares its own `drop` method, which forbids moving a
/// field out of it (`PACO-E0503`).
fn ty_has_drop(ty: &Type, program: &Program) -> bool {
    match ty {
        Type::Struct(name, _) | Type::Enum(name, _) => {
            program.typed.method(name, "drop").is_some() || is_generator(ty, program)
        }
        _ => false,
    }
}

/// Whether dropping a value of type `ty` runs a `drop` method that can reach a
/// borrow the value holds. Dropping a generator may: it drops the locals of its
/// body, which its type doesn't show.
fn drop_uses_borrow(ty: &Type, program: &Program) -> bool {
    match ty {
        Type::Struct(name, args) | Type::Enum(name, args) => {
            let borrowed = args.iter().any(|arg| holds_reference(arg, program));
            program.typed.task_types().drop_reaches_borrow(name, borrowed)
                || args.iter().any(|arg| drop_uses_borrow(arg, program))
        }
        Type::Tuple(items) | Type::Array(items) => items.iter().any(|item| drop_uses_borrow(item, program)),
        Type::Slice(item) => drop_uses_borrow(item, program),
        _ => false,
    }
}

/// Counts the drop of what `pattern` binds, at `end`, as a use of the borrows
/// it holds, when a `drop` method can reach them.
fn keep_until_drop(pattern: &Pat, end: Span, program: &Program, state: &mut OwnershipState) {
    let mut ids = HashSet::new();
    collect_pattern_ids(pattern, &program.locals, &mut ids);
    for id in ids {
        let Some(binding) = state.binding_by_id(Some(id)).filter(|binding| !binding.copy) else { continue };
        if !binding.ty.as_ref().is_some_and(|ty| drop_uses_borrow(ty, program)) {
            continue;
        }
        if let Some(binding) = state.binding_by_id_mut(Some(id)) {
            binding.drop_uses = Some(end);
        }
    }
}

/// Reports a borrow that the value of `holder` has now, when its drop may use it
/// and the local it is of is dropped first. It is an error where the borrow is
/// stored, because what runs next may panic, and a panic drops every local.
fn check_dropped_before(holder: Option<OwnerId>, state: &mut OwnershipState, reporter: &mut Reporter) {
    let Some(binding) = state.binding_by_id(holder).filter(|binding| binding.drop_uses.is_some()) else { return };
    let Some(declared) = state.declared_at(binding.id) else { return };
    let dropped_first = |borrow: &BorrowOrigin| {
        !borrow.owner.is_referent()
            && borrow.owner.id.and_then(|id| state.declared_at(id)).is_some_and(|owner| owner > declared)
    };
    let (gone, kept): (Vec<_>, Vec<_>) = binding.borrows.iter().cloned().partition(dropped_first);
    let Some(borrow) = gone.first() else { return };
    push_once(reporter, stored_past_drop(borrow, &binding.name));
    if let Some(binding) = state.binding_by_id_mut(holder) {
        binding.borrows = kept;
    }
}

fn stored_past_drop(borrow: &BorrowOrigin, holder: &str) -> Diagnostic {
    if borrow.owner.is_env() {
        return escaped_env(borrow.created_at, borrow.created_at);
    }
    let reason = format!("the `drop` of `{holder}` may use the borrow, and locals are dropped last declared first");
    let owner = &borrow.owner.name;
    let (what, note) = if borrow.owner.is_unnamed() {
        ("temporary value".to_string(), reason)
    } else {
        (format!("local `{owner}`"), format!("{reason}; declare `{owner}` before `{holder}`"))
    };
    let message = format!("borrow of {what} is stored in `{holder}`, which is dropped after it");
    Diagnostic::error("PACO-E0602", borrow.created_at, message).with_note(note)
}

fn store_borrows(
    place: &Expr,
    origins: &[BorrowOrigin],
    attach_to_root: bool,
    span: Span,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if origins.is_empty() {
        return;
    }
    let Some(root) = place_root(place) else {
        let mut temporaries = Vec::new();
        temporaries_behind(place_source(place).unwrap_or(place), program, &mut temporaries);
        store_in_temporary(&temporaries, origins, state, reporter);
        return;
    };
    let Some(root_binding) = state.get(root) else {
        return;
    };
    let root_id = root_binding.id;
    let holders: Vec<Owner> = if root_binding.borrows.is_empty() {
        vec![state.owner(root)]
    } else {
        // A value that holds borrows takes the new one itself, or passes it on
        // through a `&mut` it holds.
        let by_value = holds_by_value(root_binding);
        let mut owners: Vec<Owner> = root_binding
            .borrows
            .iter()
            .filter(|borrow| !by_value || borrow.mutable)
            .map(|borrow| borrow.owner.clone())
            .collect();
        let mut seen = HashSet::new();
        owners.retain(|owner| seen.insert(owner.id));
        if by_value {
            owners.push(state.owner(root));
        }
        owners
    };
    for holder in holders {
        if holder.is_temporary() {
            continue;
        }
        let holding = state.binding_by_id(holder.id);
        // What a `&mut` in the root points to takes only what it has room for.
        if holder.id != Some(root_id) && holding.is_some_and(|holding| is_full(&holder, holding, program)) {
            continue;
        }
        let external = holding.is_none_or(binding_is_reference);
        for origin in origins {
            // The same `&mut` variable, which the root already keeps: using it
            // again was reported.
            if origin.owner.is_referent() && origin.owner == holder && holder.id != Some(root_id) {
                continue;
            }
            if external
                && origin.owner.id.is_some()
                && origin.owner.id == holder.id
                && !behind_shared_borrow(&origin.owner, program, state)
            {
                reporter.push(stored_in_itself(origin, &holder.name, span));
                return;
            }
            let escapes = if external { origin_is_local(origin, state) } else { origin.owner.is_temporary() };
            if escapes {
                if origin.owner.is_env() {
                    reporter.push(escaped_env(origin.created_at, origin.created_at));
                    return;
                }
                let holder = &holder.name;
                let diagnostic = Diagnostic::error(
                    "PACO-E0602",
                    span,
                    if origin.owner.is_unnamed() {
                        format!("borrow of temporary value is stored in `{holder}`, which outlives it")
                    } else {
                        format!("borrow of local `{}` is stored in `{holder}`, which outlives it", origin.owner.name)
                    },
                );
                reporter.push(if origin.owner.is_unnamed() {
                    diagnostic
                } else {
                    match state.binding_scope_span(origin.owner.id) {
                        Some(owner_scope) => diagnostic.with_secondary(
                            end_of_span(owner_scope),
                            format!("`{}` is dropped here", origin.owner.name),
                        ),
                        None => diagnostic,
                    }
                });
                return;
            }
        }
        if external || (holder.id == Some(root_id) && !attach_to_root) {
            continue;
        }
        if let Some(binding) = state.binding_by_id_mut(holder.id) {
            binding.borrows.extend(origins.iter().map(|origin| BorrowOrigin {
                owner: origin.owner.clone(),
                mutable: origin.mutable,
                created_at: origin.created_at,
                field_path: None,
            }));
        }
        check_dropped_before(holder.id, state, reporter);
    }
}

/// Whether what a `&mut` to `owner` changes, the local `binding`, can't hold a
/// borrow.
fn is_full(owner: &Owner, binding: &BindingState, program: &Program) -> bool {
    binding.ty.as_ref().is_some_and(|ty| match ty {
        Type::Borrow { ty, .. } if !owner.is_reference => has_no_room(ty, program),
        // The reference itself may be pointed at something else.
        ty => has_no_room(ty, program),
    })
}

/// Whether a `ty` can't hold a borrow.
fn has_no_room(ty: &Type, program: &Program) -> bool {
    !is_open_or_holds(ty, program)
        && !program.typed.task_types().reaches(ty, &|ty| matches!(ty, Type::Unknown | Type::Error))
}

/// The temporaries whose `drop` can use a borrow and that `holder` is, or may
/// lead into: a method of a temporary can give back a `&mut` to a part of it.
fn temporaries_behind<'a>(holder: &'a Expr, program: &Program, found: &mut Vec<&'a Expr>) {
    if place_root(holder).is_some() {
        return;
    }
    match program.expr_types.get(holder) {
        Some(Type::Borrow { .. }) => {}
        Some(ty) if drop_uses_borrow(ty, program) => return found.push(holder),
        _ => {}
    }
    temporaries_within(holder, program, found);
}

/// `temporaries_behind` without `holder` itself: what is moved into a call is
/// dropped there, and only what it leads to is still around afterwards.
fn temporaries_within<'a>(holder: &'a Expr, program: &Program, found: &mut Vec<&'a Expr>) {
    // What is passed or put in a value can give a `&mut` back: a borrow, or a
    // value that carries one.
    let mut follow = |parts: &mut dyn Iterator<Item = &'a Expr>| {
        parts.filter(|part| may_lend(part, program)).for_each(|part| temporaries_behind(part, program, found));
    };
    match holder {
        Expr::MethodCall { receiver, args, .. } => {
            follow(&mut args.iter());
            temporaries_behind(receiver, program, found);
        }
        Expr::Call { args, .. } | Expr::AssociatedCall { args, .. } => follow(&mut args.iter()),
        Expr::StructLiteral { fields, .. } => follow(&mut fields.iter().map(|(_, value)| value)),
        Expr::Tuple(items, _) | Expr::Array(items, _) => follow(&mut items.iter()),
        Expr::ArrayRepeat { value, .. } => follow(&mut std::iter::once(value.as_ref())),
        Expr::Binary { left, right, .. } => follow(&mut [left.as_ref(), right.as_ref()].into_iter()),
        Expr::Field { base: inner, .. }
        | Expr::Index { base: inner, .. }
        | Expr::Borrow { expr: inner, .. }
        | Expr::Unary { expr: inner, .. }
        | Expr::Cast { expr: inner, .. }
        | Expr::Try { expr: inner, .. } => temporaries_behind(inner, program, found),
        _ => {}
    }
}

fn may_lend(expr: &Expr, program: &Program) -> bool {
    matches!(expr, Expr::Borrow { .. })
        || program.expr_types.get(expr).is_some_and(|ty| {
            matches!(ty, Type::Borrow { .. })
                || program
                    .typed
                    .task_types()
                    .reaches(ty, &|ty| matches!(ty, Type::Borrow { mutable: true, .. } | Type::Generic(_)))
        })
}

/// A call stores `origins` in one of `temporaries`, whose `drop` may use them.
fn store_in_temporary(
    temporaries: &[&Expr],
    origins: &[BorrowOrigin],
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let Some(made_at) = temporaries.iter().map(|temporary| expr_span(temporary).start()).min() else {
        return;
    };
    let dropped_first =
        origins.iter().find(|origin| origin.owner.is_temporary() && origin.created_at.start() > made_at);
    if let Some(origin) = dropped_first {
        reporter.push(
            Diagnostic::error(
                "PACO-E0602",
                origin.created_at,
                "borrow of temporary value is stored in another one, which is dropped after it",
            )
            .with_note(
                "temporaries are dropped last made first, and the `drop` of the first one may use the borrow; \
                 give the value a name in an earlier `let`",
            ),
        );
    }
    state.kept.extend(origins.iter().cloned());
}

/// Whether `owner` is reached through a field that is a shared borrow, so that
/// what is borrowed belongs to someone else.
fn behind_shared_borrow(owner: &Owner, program: &Program, state: &OwnershipState) -> bool {
    let mut ty = state.binding_by_id(owner.id).and_then(|binding| binding.ty.clone());
    owner.path.iter().any(|field| {
        ty = ty.as_ref().and_then(|ty| program.typed.task_types().field_type(referent(ty), field));
        matches!(ty, Some(Type::Borrow { mutable: false, .. }))
    })
}

/// A borrow of a part of what a reference points to, stored in that same
/// value: the caller would go on using it without knowing it is borrowed.
fn stored_in_itself(origin: &BorrowOrigin, holder: &str, span: Span) -> Diagnostic {
    let place = origin.owner.place();
    Diagnostic::error("PACO-E0602", span, format!("borrow of `{place}` is stored in `{holder}`, which it is a part of"))
        .with_secondary(origin.created_at, "borrowed here")
        .with_note(format!(
            "whoever uses `{holder}` next could change `{place}` under the borrow; store an index or an owned value"
        ))
}

/// What the arguments other than the one at `index` borrow that a value of
/// type `holder` has room for.
fn other_origins(
    args: &[&Expr],
    index: usize,
    holder: &Type,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    args.iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .filter(|(_, arg)| program.has_room_for(holder, expr_ty(arg, program, state).as_ref()))
        .flat_map(|(_, arg)| kept_origins(arg, program, state))
        .collect()
}

/// The same for a method's arguments. A `self` taken by value is one of them:
/// it can carry a `&mut` as any other does.
fn store_method_argument_borrows(
    receiver: &Expr,
    signature: &FunctionSig,
    args: &[Expr],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let params = signature.all_params();
    let by_value = !matches!(params.first(), Some(Type::Borrow { .. }));
    let params = params.get(usize::from(!by_value)..).unwrap_or_default();
    store_argument_borrows(by_value.then_some(receiver), args, params, program, state, reporter);
}

/// A call may store one argument in another: passed a `&mut H` where `H` can
/// hold a borrow, every other argument's borrows count as held by the `H`
/// from the call on.
fn store_argument_borrows(
    receiver: Option<&Expr>,
    args: &[Expr],
    params: &[Type],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let args: Vec<&Expr> = receiver.into_iter().chain(args).collect();
    for (index, (&holder, param)) in args.iter().zip(params).enumerate() {
        let Type::Borrow { mutable: true, ty: declared } = param else {
            // A value that carries a `&mut` of a temporary: what the call
            // stores through it lasts as long as that temporary. A `&`
            // parameter gives no way to store.
            if !matches!(param, Type::Borrow { .. })
                && let Some(holder_ty) = program.expr_types.get(holder)
                && !matches!(holder_ty, Type::Borrow { mutable: false, .. })
                && may_lend(holder, program)
            {
                let origins = other_origins(&args, index, holder_ty, program, state);
                if !origins.is_empty() {
                    let mut temporaries = Vec::new();
                    temporaries_within(holder, program, &mut temporaries);
                    store_in_temporary(&temporaries, &origins, state, reporter);
                }
            }
            continue;
        };
        let place = match holder {
            Expr::Borrow { mutable: true, expr, .. } => expr.as_ref(),
            other => other,
        };
        let held = expr_ty(place, program, state).map(without_borrow);
        if !program.type_holds(declared) && !held.as_ref().is_some_and(|ty| program.type_holds(ty)) {
            continue;
        }
        let holder_ty = held.as_ref().unwrap_or(declared);
        let origins = other_origins(&args, index, holder_ty, program, state);
        store_borrows(place, &origins, true, expr_span(holder), program, state, reporter);
    }
}

fn without_borrow(ty: Type) -> Type {
    if let Type::Borrow { ty, .. } = ty { *ty } else { ty }
}

/// What `ty` is a borrow of, through any number of them, or `ty` itself.
fn referent(mut ty: &Type) -> &Type {
    while let Type::Borrow { ty: referent, .. } = ty {
        ty = referent;
    }
    ty
}

/// Whether `ty` is the built-in generator, and not a type of the program.
fn is_generator(ty: &Type, program: &Program) -> bool {
    matches!(ty, Type::Struct(name, _)
        if paco_types::is_generator(name) && !program.typed.task_types().declares(name))
}

fn holds_mutable_borrow(ty: &Type, program: &Program) -> bool {
    program.typed.task_types().reaches(ty, &|ty| matches!(ty, Type::Borrow { mutable: true, .. }))
}

/// Whether `ty` is a borrow or holds one, closures aside.
fn holds_reference(ty: &Type, program: &Program) -> bool {
    program.typed.task_types().holds_borrow(ty, &mut HashSet::new())
}

/// Whether a value of `ty` may hold a borrow, `ty` itself being a type
/// parameter or not.
fn is_open_or_holds(ty: &Type, program: &Program) -> bool {
    matches!(ty, Type::Generic(_)) || program.type_holds(ty)
}

fn is_variant_constructor(name: &str, program: &Program) -> bool {
    program.typed.function(name).is_none() && program.variant_names.contains(name)
}

fn bind_pattern_origins(pattern: &Pat, origins: &[BorrowOrigin], program: &Program, state: &mut OwnershipState) {
    if origins.is_empty() {
        return;
    }
    let mut ids = HashSet::new();
    collect_pattern_ids(pattern, &program.locals, &mut ids);
    for id in ids {
        if let Some(binding) = state.binding_by_id_mut(Some(id))
            && binding.ty.as_ref().is_none_or(|ty| is_open_or_holds(ty, program))
        {
            binding.borrows =
                origins.iter().map(|origin| BorrowOrigin { field_path: None, ..origin.clone() }).collect();
        }
    }
}

fn check_block(block: &Block, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_block_with(block, check_expr, program, state, reporter);
}

/// Checks a block, its tail with `check_tail`: `check_expr` when the value is
/// read, `consume_expr` when it moves.
fn check_block_with(
    block: &Block,
    check_tail: fn(&Expr, &Program, &mut OwnershipState, &mut Reporter),
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    state.push_scope(block.span);
    let kept_before = state.kept.len();
    for statement in &block.stmts {
        let kept = state.kept.len();
        state.current_statement = statement_position(statement);
        if !state.reachable {
            break;
        }
        match statement {
            Stmt::Let(statement) => {
                if let Some(value) = &statement.value {
                    state.start(value);
                    declare_envs(value, program, state);
                }
                check_let(statement, program, state, reporter);
                let end = end_of_span(block.span);
                keep_until_drop(&statement.pattern, end, program, state);
                if !is_for_cursor(&statement.pattern) {
                    state.kept.truncate(kept);
                }
            }
            Stmt::Expr(expr) => {
                state.start(expr);
                declare_envs(expr, program, state);
                check_discarded_expr(expr, program, state, reporter);
                state.kept.truncate(kept);
            }
            Stmt::Item(_) => {}
        }
    }
    if state.reachable
        && let Some(tail) = &block.tail
    {
        state.current_statement = expr_span(tail).start();
        state.start(tail);
        declare_envs(tail, program, state);
        check_tail(tail, program, state, reporter);
        if state.return_body.is_some() && state.return_body == block.node() {
            check_return_borrow_escape(tail, program, state, reporter);
        }
    }
    let origins = block.tail.as_deref().filter(|_| state.reachable).map(|tail| {
        let origins = borrow_origins_from_expr(tail, program, state);
        let (origins, ended) = split_ended(origins, tail, state);
        // What a function returns was checked above.
        if let Some(origin) = ended.first().filter(|_| state.return_body != block.node()) {
            reporter.push(escaped_origin(origin, expr_span(tail), Some(end_of_span(block.span))));
        }
        origins
    });
    program.block_origins.borrow_mut().insert(block, origins.unwrap_or_default());
    state.kept.truncate(kept_before);
    if state.reachable {
        check_scope_end_escapes(block, block.span, state, reporter);
        let drops = droppable_locals_from_scope(
            state.scopes.last().expect("check_block pushed this scope"),
            state.scope_order.last().expect("check_block pushed this scope"),
        );
        if !drops.is_empty() {
            program.drops.borrow_mut().insert(block, drops);
        }
    }
    if let Some(live) = state.liveness.after(block) {
        state.live = live.clone();
    }
    state.pop_scope();
}

fn check_yield(item: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    consume_expr(item, program, state, reporter);
    // The item outlives this call of `next`, and maybe the generator.
    if state.yields_detached {
        check_return_borrow_escape(item, program, state, reporter);
    }
}

/// Checks a binary operation: an overloaded one as the call it is, and the others
/// as their operands. The right side of `&&` and `||` may not run.
fn check_binary(
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if let Some(method) = operator_method(op).or_else(|| ordering_method(op)).or_else(|| equality_method(op))
        && method_signature(left, method, program, state).is_some()
    {
        check_method_call(left, method, std::slice::from_ref(right), program, state, reporter);
    } else if matches!(op, BinaryOp::And | BinaryOp::Or) {
        check_expr(left, program, state, reporter);
        let before = state.clone();
        check_expr(right, program, state, reporter);
        let after = state.clone();
        // What only the right side holds stays held only where it goes on.
        state.kept.truncate(before.kept.len());
        merge_branch_states(&before, &before, &after, state);
    } else {
        check_operands(left, right, program, state, reporter);
    }
}

/// Checks an expression whose value is read, not moved.
fn check_expr(expr: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_value(expr, program, state, reporter);
    if !places::is_place(expr) && program.expr_types.get(expr).is_some_and(|ty| drop_uses_borrow(ty, program)) {
        let origins = borrow_origins_from_expr(expr, program, state);
        state.kept.extend(origins);
    }
}

/// Checks a condition, whose temporaries are dropped when it has its value.
fn check_to_end(condition: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    let kept = state.kept.len();
    check_expr(condition, program, state, reporter);
    state.kept.truncate(kept);
}

fn check_value(expr: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    match expr {
        Expr::Literal(_, _) => {}
        Expr::Ident(..) => {
            check_ident_use(expr, state, reporter);
            check_read_while_mutably_borrowed(expr, state, reporter);
        }
        Expr::Block(block) | Expr::Unsafe(block, _) => check_block(block, program, state, reporter),
        Expr::If { condition, then_branch, else_branch, .. } => {
            check_if(condition, then_branch, else_branch.as_deref(), program, state, reporter)
        }
        Expr::Loop { body, span } => check_loop_body(*span, body, None, program, state, reporter),
        Expr::While { condition, body, span } => check_while(condition, body, *span, program, state, reporter),
        Expr::Match { scrutinee, arms, .. } => check_match(scrutinee, arms, program, state, reporter),
        Expr::Call { callee, args, .. } if program.calls_value(expr) => {
            check_method_call(callee, ast::CALL_METHOD, args, program, state, reporter)
        }
        Expr::Call { callee, args, .. } => {
            check_channel_crossing(expr, program, reporter);
            check_call(callee, args, program, state, reporter);
            if matches!(callee.as_ref(), Expr::Ident(name, _) if (name == "panic" || name == "todo") && program.typed.function(name).is_none())
                && state.get(callee).is_none()
            {
                state.reachable = false;
            }
        }
        Expr::MethodCall { receiver, method, args, .. } => {
            check_method_call(receiver, method, args, program, state, reporter)
        }
        Expr::AssociatedCall { ty, function, args, .. } => {
            check_associated_call(ty, function, args, program, state, reporter)
        }
        Expr::Binary { op, left, right, .. } => check_binary(*op, left, right, program, state, reporter),
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } => check_expr(expr, program, state, reporter),
        Expr::Assign { target, value, op, span } => {
            check_assign(target, value, op.is_some(), *span, program, state, reporter)
        }
        Expr::Field { base, .. } => match root_place_name(base) {
            Some(root) => {
                check_ident_use(root, state, reporter);
                check_read_while_mutably_borrowed(expr, state, reporter);
            }
            None => check_expr(base, program, state, reporter),
        },
        Expr::Index { base, index, .. } => {
            let read_late =
                place_root(base).filter(|root| state.get(root).is_some_and(|binding| binding.moved_at.is_none()));
            check_index(base, index, program, state, reporter);
            if let Some(root) = read_late {
                check_ident_use(root, state, reporter);
            }
        }
        Expr::Return(value, _) => check_return(expr, value.as_deref(), program, state, reporter),
        Expr::Break(value, _) => {
            if let Some(value) = value {
                check_break_value(value, program, state, reporter);
                consume_expr(value, program, state, reporter);
            }
            leave_loop_body(expr, program, state, reporter, |exits| &mut exits.breaks);
        }
        Expr::Continue(_) => leave_loop_body(expr, program, state, reporter, |exits| &mut exits.continues),
        Expr::Spawn { expr, span } => check_spawn(expr, *span, program, state, reporter),
        Expr::Closure { .. } => check_closure(expr, program, state, reporter),
        Expr::Comptime { expr, .. } | Expr::Splice(expr, _) => check_value(expr, program, state, reporter),
        // `quote { .. }`'s own template (`phase-9-comptime` Decision 7) is
        // not ordinary code — only each splice point's own inner
        // expression is a real reference to the enclosing scope, same
        // reasoning as `paco-resolve`'s/`paco-types`' own quote handling.
        Expr::Quote(body, _) => check_quote_splices(body, program, state, reporter),
        Expr::Borrow { mutable, expr, span } => check_borrow(expr, *mutable, *span, program, state, reporter),
        Expr::Select { arms, default, .. } => {
            check_select(arms, default.as_ref(), check_expr, program, state, reporter)
        }
        Expr::Yield(expr, _) => check_yield(expr, program, state, reporter),
        Expr::Try { expr: inner_expr, .. } => {
            check_returned_error(inner_expr, program, state, reporter);
            consume_expr(inner_expr, program, state, reporter);
            if let Some(frame) = state.closure.clone() {
                check_closure_stores(&frame, state, reporter);
            }
            check_return_drops(expr, program, state, reporter);
        }
        Expr::StructLiteral { fields, .. } => {
            check_in_order(fields.iter().map(|(_, value)| value), consume_expr, program, state, reporter);
        }
        Expr::Tuple(items, _) | Expr::Array(items, _) => {
            check_in_order(items, consume_expr, program, state, reporter);
        }
        Expr::ArrayRepeat { value, .. } => consume_expr(value, program, state, reporter),
    }
}

fn check_borrow(
    place: &Expr,
    mutable: bool,
    span: Span,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    for borrow in temporary_borrow_bindings(mutable, place, span, state) {
        check_borrow_conflict(span, &borrow, state, reporter);
    }
    check_reborrow_conflict(place, mutable, span, state, reporter);
    check_expr(place, program, state, reporter);
}

fn check_operands(left: &Expr, right: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_expr(left, program, state, reporter);
    let held_from = state.temporary_borrows.len();
    let held = read_after_siblings(left, program, state);
    push_temporary_borrows(state, &held);
    check_expr(right, program, state, reporter);
    state.temporary_borrows.truncate(held_from);
}

/// Checks `base[index]`. A local that it names, as in `v[i]`, is read once the
/// indices have run. An element or what a call gave is found before them, so it
/// stays borrowed while they run.
fn check_index(base: &Expr, index: &[Expr], program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_expr(base, program, state, reporter);
    let mut root = base;
    loop {
        root = match root {
            Expr::Field { base, .. } => base,
            Expr::Unary { op: UnaryOp::Deref, expr, .. } => expr,
            _ => break,
        };
    }
    let held_from = state.temporary_borrows.len();
    if !matches!(root, Expr::Ident(..) | Expr::Literal(..)) {
        let mut held = read_after_siblings(base, program, state);
        held.extend(carried_borrows(root, program, state));
        push_temporary_borrows(state, &held);
    }
    check_in_order(index, check_expr, program, state, reporter);
    state.temporary_borrows.truncate(held_from);
}

/// Checks the place that a method is called on. The call itself reads its root
/// again, after the indices.
fn check_receiver_place(expr: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    match expr {
        Expr::Field { base, .. } if root_place_name(base).is_none() => {
            check_receiver_place(base, program, state, reporter);
        }
        Expr::Index { base, index, .. } => check_index(base, index, program, state, reporter),
        _ => check_expr(expr, program, state, reporter),
    }
}

/// Checks the operands of a literal or an index, left to right. The value is
/// made once all have run, so what each one borrows stays borrowed until then.
fn check_in_order<'e>(
    operands: impl IntoIterator<Item = &'e Expr>,
    check: fn(&Expr, &Program, &mut OwnershipState, &mut Reporter),
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let held_from = state.temporary_borrows.len();
    let mut operands = operands.into_iter().peekable();
    while let Some(operand) = operands.next() {
        check(operand, program, state, reporter);
        if operands.peek().is_some() {
            let carried = carried_borrows(operand, program, state);
            push_temporary_borrows(state, &carried);
        }
    }
    state.temporary_borrows.truncate(held_from);
}

/// The borrows that the value of an operand holds.
fn carried_borrows(operand: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let may_hold = program
        .expr_types
        .get(operand)
        .is_none_or(|ty| matches!(ty, Type::Borrow { .. } | Type::Unknown) || program.type_may_hold(ty));
    if may_hold { borrow_origins_from_expr(operand, program, state) } else { Vec::new() }
}

/// What stays borrowed for an operand that is used only after its later
/// siblings have run: what its value holds, and, when it does not copy (a
/// string), the place that it is read from.
fn read_after_siblings(operand: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let mut held = carried_borrows(operand, program, state);
    if typed_copy(operand, program, state) == Some(false) {
        held.extend(held_place(operand, state));
    }
    held
}

fn check_while(
    condition: &Expr,
    body: &Block,
    span: Span,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    check_condition(condition, span, program, state, reporter);
    check_loop_body(span, body, Some(condition), program, state, reporter);
}

fn check_condition(
    condition: &Expr,
    span: Span,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    // A closure in the condition is a new one each time it runs.
    state.push_scope(expr_span(condition));
    declare_envs(condition, program, state);
    check_to_end(condition, program, state, reporter);
    check_scope_end_escapes(condition, span, state, reporter);
    state.pop_scope();
}

fn check_return(
    expr: &Expr,
    value: Option<&Expr>,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if let Some(value) = value {
        consume_expr(value, program, state, reporter);
        check_return_borrow_escape(value, program, state, reporter);
    }
    if let Some(frame) = state.closure.clone() {
        check_closure_stores(&frame, state, reporter);
    }
    check_return_drops(expr, program, state, reporter);
    state.reachable = false;
}

fn check_if(
    condition: &Expr,
    then_branch: &Block,
    else_branch: Option<&Expr>,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    check_to_end(condition, program, state, reporter);
    let before = state.clone();
    let mut then_state = before.clone();
    check_block(then_branch, program, &mut then_state, reporter);
    let mut else_state = before.clone();
    if let Some(else_branch) = else_branch {
        else_state.start(else_branch);
        check_expr(else_branch, program, &mut else_state, reporter);
    }
    merge_branch_states(&before, &then_state, &else_state, state);
}

fn check_associated_call(
    ty: &Ty,
    function: &str,
    args: &[Expr],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if let Some((receiver, args)) = program.trait_path_receiver(ty, args) {
        return check_method_call(receiver, function, args, program, state, reporter);
    }
    let temporaries = check_argument_temporary_borrow_conflicts(args, program, state, reporter);
    if type_name(ty).is_some_and(|name| program.test_asserts.contains(&format!("{name}::{function}"))) {
        for arg in args {
            check_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter);
        }
        return;
    }
    let params = associated_function_params(ty, function, program);
    for (index, arg) in args.iter().enumerate() {
        match params.as_ref().and_then(|params| params.get(index)) {
            // A variant's payload is stored, so a `&mut` moves into it.
            None => consume_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter),
            param => check_argument(arg, param, &temporaries, program, state, reporter),
        }
    }
    if let Some(params) = params {
        store_argument_borrows(None, args, &params, program, state, reporter);
    }
    if function == "new"
        && let Some(cell) = type_name(ty).filter(|name| paco_types::is_mutable_cell(name))
        && !program.typed.task_types().declares(&cell)
        && let [value] = args
    {
        check_cell_content(&cell, value, program, reporter);
    }
}

fn check_assign(
    target: &Expr,
    value: &Expr,
    compound: bool,
    span: Span,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    // `self = value` writes what a `&mut self` points to, as `*reference = value` does.
    let through_self = state
        .get(target)
        .is_some_and(|binding| binding.name == "self" && matches!(binding.ty, Some(Type::Borrow { .. })));
    let mut assigned_borrows = target_identifier(target).map(|_| borrow_origins_from_expr(value, program, state));
    let mut stored = match target {
        Expr::Ident(..) if !through_self => Vec::new(),
        _ => borrow_origins_from_expr(value, program, state),
    };
    let attach_to_root = !matches!(target, Expr::Field { .. });
    // The call that gives the place runs before `value`, and its borrow lasts until the store.
    let held = place_source(target).map_or_else(Vec::new, |source| borrow_origins_from_expr(source, program, state));
    let held_from = state.temporary_borrows.len();
    let native = |op: BinaryOp, left: &Expr| {
        operator_method(op).is_none_or(|method| method_signature(left, method, program, state).is_none())
    };
    match value {
        // A place that a call gives, `*map.get_or_insert(key, 0) op= value`, is evaluated once, before `value`.
        Expr::Binary { op, left, right, .. } if compound && root_place_name(target).is_none() => {
            let native = native(*op, left);
            check_assignment_while_borrowed(target, span, state, reporter);
            check_expr(target, program, state, reporter);
            push_temporary_borrows(state, &held);
            if native {
                check_expr(right, program, state, reporter);
            } else {
                consume_expr(right, program, state, reporter);
            }
            state.temporary_borrows.truncate(held_from);
            store_borrows(target, &stored, attach_to_root, span, program, state, reporter);
            return;
        }
        // `place op= value` reads the place only after `value` has run.
        Expr::Binary { op, left, right, .. } if compound && native(*op, left) => {
            check_expr(right, program, state, reporter);
            // The assignment itself reports a conflict with a borrow.
            if let Some(root) = root_place_name(left) {
                check_ident_use(root, state, reporter);
            }
        }
        _ => {
            push_temporary_borrows(state, &held);
            consume_expr(value, program, state, reporter);
            state.temporary_borrows.truncate(held_from);
        }
    }
    // What the statements of a block in `value` gave its result is known only now.
    if !matches!(target, Expr::Ident(..)) || through_self {
        for origin in borrow_origins_from_expr(value, program, state) {
            if !stored.iter().any(|known| {
                known.owner == origin.owner
                    && known.mutable == origin.mutable
                    && known.created_at == origin.created_at
                    && known.field_path == origin.field_path
            }) {
                stored.push(origin);
            }
        }
    }
    if let Some(borrows) = &mut assigned_borrows {
        for borrow in borrow_origins_from_expr(value, program, state) {
            if !holds_borrow(borrows, &borrow) {
                borrows.push(borrow);
            }
        }
    }
    // Only now does the place keep what `value` borrows.
    store_borrows(target, &stored, attach_to_root, span, program, state, reporter);
    match target {
        Expr::Ident(_, span) if !through_self => {
            check_assignment_while_borrowed(target, *span, state, reporter);
            if assigned_borrows.iter().flatten().any(|borrow| borrow.owner.is_temporary()) {
                reporter.push(escaped_borrow(TEMPORARY_BORROW_OWNER, *span, None));
            }
            give_value(target, assigned_borrows.unwrap_or_default(), state);
            check_dropped_before(state.id(target), state, reporter);
        }
        Expr::Field { .. } => {
            if let Some(root) = root_place_name(target) {
                check_assignment_while_borrowed(target, span, state, reporter);
                if let Some(field_path) = place_field_path(target) {
                    let field_borrows = borrow_origins_from_expr(value, program, state)
                        .into_iter()
                        .map(|borrow| prefix_borrow_field_path(borrow, &field_path))
                        .collect::<Vec<_>>();
                    state.keep_replaced(state.id(root));
                    if let Some(binding) = state.get_mut(root) {
                        binding.borrows.retain(|borrow| !borrow_field_path_starts_with(borrow, &field_path));
                        binding.borrows.extend(field_borrows);
                    }
                    check_dropped_before(state.id(root), state, reporter);
                }
            }
            check_expr(target, program, state, reporter);
        }
        _ => {
            check_assignment_while_borrowed(target, span, state, reporter);
            check_expr(target, program, state, reporter);
        }
    }
}

/// The variable `target` has a new value, which holds `borrows`.
fn give_value(target: &Expr, borrows: Vec<BorrowOrigin>, state: &mut OwnershipState) {
    state.keep_replaced(state.id(target));
    if let Some(binding) = state.get_mut(target) {
        binding.moved_at = None;
        binding.maybe_kept = false;
        // What it borrowed through its old value, it now holds.
        let id = Some(binding.id);
        binding.borrows = borrows;
        let reference = matches!(binding.ty, Some(Type::Borrow { .. }));
        binding.borrows.retain(|borrow| borrow.owner.id != id || !(reference || borrow.owner.is_referent()));
    }
}

fn check_spawn(expr: &Expr, span: Span, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_result_crossing(expr, span, program, reporter);
    let method_call = match expr {
        Expr::MethodCall { receiver, method, args, .. } => Some((receiver, method.as_str(), args)),
        Expr::Call { callee, args, .. } if program.calls_value(expr) => Some((callee, ast::CALL_METHOD, args)),
        _ => None,
    };
    if let (Expr::Call { callee, args, .. }, None) = (expr, method_call) {
        // `spawn f(a1, ..., an)` evaluates like an ordinary call: an
        // argument moves only if calling `f` ordinarily would move
        // it, so a local an argument merely reads (`m` borrowed by
        // `.clone()`'s `&self`) is not also force-moved. The callee
        // is the one exception -- when it names a local value (a
        // stored closure) rather than a function or type item, the
        // value must move into the task, since unlike an ordinary
        // call (which only borrows it for that one invocation) the
        // task outlives this call and needs to own it.
        for arg in args {
            check_value_crossing(arg, span, program, state, reporter);
        }
        match callee.as_ref() {
            Expr::Closure { .. } => check_value_crossing(callee, span, program, state, reporter),
            Expr::Ident(..) if state.get(callee).is_none() => {}
            callee => check_value_crossing(callee, span, program, state, reporter),
        }
        if matches!(callee.as_ref(), Expr::Ident(..)) && state.get(callee).is_some() {
            consume_expr(callee, program, state, reporter);
        } else {
            check_expr(callee, program, state, reporter);
        }
        let temporaries = check_argument_temporary_borrow_conflicts(args, program, state, reporter);
        let signature = match callee.as_ref() {
            Expr::Ident(name, _) => program.typed.function(name),
            _ => None,
        };
        for (index, arg) in args.iter().enumerate() {
            if signature.and_then(|signature| signature.param(index)).is_some_and(|ty| is_copy(ty, &state.copy_names)) {
                check_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter);
            } else {
                consume_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter);
            }
        }
        return;
    }
    if let Some((receiver, method, args)) = method_call {
        // `spawn recv.m(args)` evaluates `recv` and `args` here, like an
        // ordinary method call, so the `a` of an `a.clone()` argument stays
        // with the spawner. The receiver's value then moves into the task
        // even when `m` takes `&self`: the task outlives this call, so it
        // owns what `m` borrows, as it owns a stored closure in `spawn f()`.
        check_value_crossing(receiver, span, program, state, reporter);
        for arg in args {
            check_value_crossing(arg, span, program, state, reporter);
        }
        let signature = method_signature(receiver, method, program, state);
        let temporaries = check_argument_temporary_borrow_conflicts(args, program, state, reporter);
        consume_expr_with_temporary_borrows(receiver, &temporaries, program, state, reporter);
        check_method_arguments(args, signature, &temporaries, program, state, reporter);
        return;
    }
    check_captures_crossing(expr, span, program, state, reporter);
    consume_expr(expr, program, state, reporter);
    let mut captures: Vec<OwnerId> = named_locals(expr, &program.locals)
        .into_iter()
        .filter(|id| state.binding_by_id(Some(*id)).is_some_and(|binding| !binding.copy && binding.moved_at.is_none()))
        .collect();
    captures.sort_by_key(|id| state.binding_by_id(Some(*id)).map(|binding| binding.name.clone()));
    for id in captures {
        consume_local(id, span, state, reporter);
    }
}

/// Checks a `select`: what the arms wait for runs in order, then one arm's
/// body does (spec §8). `check_tail` is `consume_expr` when the value moves.
fn check_select(
    arms: &[SelectArm],
    default: Option<&Block>,
    check_tail: fn(&Expr, &Program, &mut OwnershipState, &mut Reporter),
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let held_before = state.temporary_borrows.len();
    for arm in arms {
        check_select_operation(arm, program, state, reporter);
    }
    state.temporary_borrows.truncate(held_before);

    let before = state.clone();
    let mut branches = Vec::new();
    for arm in arms {
        let mut arm_state = before.clone();
        check_select_arm(arm, check_tail, program, &mut arm_state, reporter);
        branches.push(arm_state);
    }
    if let Some(default) = default {
        let mut default_state = before.clone();
        check_block_with(default, check_tail, program, &mut default_state, reporter);
        branches.push(default_state);
    }
    merge_many_branch_states(&before, &branches, state);
}

/// Checks what one arm evaluates before the `select` waits. The channel, and a
/// variable offered to it, stay borrowed until every arm is ready: the runtime
/// reads them when it picks one.
fn check_select_operation(arm: &SelectArm, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    let channel = match arm.waits_for() {
        Some(SelectOperation::Send { sender, value }) if offers_variable(value, program, state) => {
            tasks::check_sent_value(value, program, reporter);
            check_expr(sender, program, state, reporter);
            check_expr(value, program, state, reporter);
            hold_until_chosen(value, state, reporter);
            sender
        }
        Some(SelectOperation::Send { sender: channel, .. } | SelectOperation::Recv { receiver: channel }) => {
            check_expr(&arm.operation, program, state, reporter);
            channel
        }
        Some(SelectOperation::Timeout { limit }) => return check_expr(limit, program, state, reporter),
        None => return check_expr(&arm.operation, program, state, reporter),
    };
    hold_until_chosen(channel, state, reporter);
}

fn hold_until_chosen(place: &Expr, state: &mut OwnershipState, reporter: &mut Reporter) {
    if let Some(borrow) = held_place(place, state) {
        check_borrow_conflict(expr_span(place), &borrow, state, reporter);
        state.temporary_borrows.push(borrow);
    }
}

/// Whether a `select`'s `send` arm offers the variable `value` itself, which
/// moves only if the arm runs. Any other value is computed, and so moved into
/// the `select`, before it waits. `lower_select_value` in `paco-mir` draws the
/// same line.
fn offers_variable(value: &Expr, program: &Program, state: &OwnershipState) -> bool {
    let own_scopes = &state.scopes[function_depth(state)..];
    matches!(value, Expr::Ident(..))
        && !program.coerced.contains(value)
        && !program.opens_owned_box(value)
        && state.id(value).is_some_and(|id| {
            own_scopes.iter().rev().find_map(|scope| scope.get(&id)).is_some_and(|binding| !binding.copy)
        })
}

/// Checks the arm that runs: the value it offered moves, and its `Result` is
/// bound for its body.
fn check_select_arm(
    arm: &SelectArm,
    check_tail: fn(&Expr, &Program, &mut OwnershipState, &mut Reporter),
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if let Some(SelectOperation::Send { value, .. }) = arm.waits_for()
        && offers_variable(value, program, state)
        && state.get(value).is_some_and(|binding| binding.moved_at.is_none())
    {
        consume_expr(value, program, state, reporter);
    }
    state.push_scope(arm.body.span);
    if let Some(binding) = &arm.binding {
        let borrows = borrow_origins_from_expr(&arm.operation, program, state);
        define_pattern_for_origin(binding, borrows, program, state);
        keep_until_drop(binding, after_span(arm.body.span), program, state);
    }
    check_block_with(&arm.body, check_tail, program, state, reporter);
    if state.reachable {
        check_scope_end_escapes(&arm.body, arm.body.span, state, reporter);
    }
    state.pop_scope();
}

/// The owned, droppable (non-`Copy`, not-moved) locals of `scope`, in
/// reverse declaration order per `order`.
fn droppable_locals_from_scope(scope: &HashMap<OwnerId, BindingState>, order: &[OwnerId]) -> Vec<LocalId> {
    order
        .iter()
        .rev()
        .filter(|id| scope.get(id).is_some_and(|binding| !binding.copy && binding.moved_at.is_none()))
        .filter_map(|id| match id {
            OwnerId::Local(id) => Some(*id),
            _ => None,
        })
        .collect()
}

/// The owned, droppable locals live across every scope from `boundary`
/// (inclusive) to the top of the stack, innermost scope first, each scope's
/// own locals in reverse declaration order. Used for `return` (`boundary =
/// 0`, the whole function) and `break`/`continue` (`boundary` = the
/// enclosing loop's entry depth).
fn droppable_locals_up_to(state: &OwnershipState, boundary: usize) -> Vec<LocalId> {
    let mut result = Vec::new();
    for index in (boundary..state.scopes.len()).rev() {
        result.extend(droppable_locals_from_scope(&state.scopes[index], &state.scope_order[index]));
    }
    result
}

/// The scope depth at which the innermost closure or function body starts.
fn function_depth(state: &OwnershipState) -> usize {
    state.closure.as_ref().map_or(0, |frame| frame.depth())
}

fn check_return_drops(expr: &Expr, program: &Program, state: &OwnershipState, reporter: &mut Reporter) {
    let depth = function_depth(state);
    check_jump_escapes(depth, None, state, reporter);
    record_drops_at_control_transfer(expr, program, state, depth);
}

fn record_drops_at_control_transfer(expr: &Expr, program: &Program, state: &OwnershipState, boundary: usize) {
    let drops = droppable_locals_up_to(state, boundary);
    if !drops.is_empty() {
        program.drops.borrow_mut().insert(expr, drops);
    }
}

/// A `break` or `continue`: drops the loop body's locals and records the
/// state in the loop's `list` of exits, for [`check_loop_body`].
fn leave_loop_body(
    expr: &Expr,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
    list: impl FnOnce(&mut LoopExits) -> &mut Vec<OwnershipState>,
) {
    let boundary = state.loop_boundaries.last().copied().unwrap_or(0);
    check_jump_escapes(boundary, state.liveness.after(expr), state, reporter);
    record_drops_at_control_transfer(expr, program, state, boundary);
    if let Some(exits) = state.loop_exits.last() {
        let mut exit = state.clone();
        // The temporaries made in the body are dropped on the way out.
        exit.kept.truncate(exits.borrow().kept_at_entry);
        // The stored state must not hold its own loop's collector: an `Rc` cycle.
        exit.loop_exits.clear();
        list(&mut exits.borrow_mut()).push(exit);
    }
    state.reachable = false;
}

/// A `break` gives what `value` borrows to the `loop`, unless the owner is
/// dropped with this iteration.
fn check_break_value(value: &Expr, program: &Program, state: &OwnershipState, reporter: &mut Reporter) {
    let Some(exits) = state.loop_exits.last() else { return };
    let boundary = state.loop_boundaries.last().copied().unwrap_or(0);
    let ends_here = |origin: &BorrowOrigin| {
        let in_body = |id| state.scopes[boundary..].iter().any(|scope| scope.contains_key(&id));
        origin.owner.is_temporary() || origin_is_local(origin, state) && origin.owner.id.is_some_and(in_body)
    };
    let origins = borrow_origins_from_expr(value, program, state);
    if let Some(origin) = origins.iter().find(|origin| ends_here(origin)) {
        let drop_span = state.binding_scope_span(origin.owner.id).map(end_of_span);
        reporter.push(escaped_origin(origin, expr_span(value), drop_span));
        return;
    }
    exits.borrow_mut().values.extend(origins);
}

/// What the value of the `loop` with `body` borrows. The `break`s know, so a
/// loop not checked yet is checked on the side.
fn loop_origins(expr: &Expr, span: Span, body: &Block, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    if !program.expr_types.get(expr).is_some_and(|ty| program.type_may_hold(ty)) {
        return Vec::new();
    }
    let known = || program.loop_values.borrow().get(body).cloned();
    known().unwrap_or_else(|| {
        check_again(program, &mut Reporter::new(), |found| {
            check_loop_body(span, body, None, program, &mut state.clone(), found);
        });
        known().unwrap_or_default()
    })
}

/// Checks a loop body, then leaves `state` as it is after the loop: the merge
/// of every `break` and, for a `while` (one with a `condition`), of the loop's
/// entry, where its condition can first be false.
///
/// A borrow that one iteration leaves in an outer local is live when the next
/// one starts, so the body is checked again until no iteration leaves a new one.
fn check_loop_body(
    span: Span,
    body: &Block,
    condition: Option<&Expr>,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let before = state.clone();
    let mut entry = before.clone();
    let (mut body_state, mut exits) = check_iteration(body, &entry, program, reporter);
    while carry_borrows(&mut entry, std::iter::once(&body_state).chain(&exits.continues)) {
        (body_state, exits) = check_again(program, reporter, |again| {
            if let Some(condition) = condition {
                check_condition(condition, span, program, &mut entry.clone(), again);
            }
            check_iteration(body, &entry, program, again)
        });
    }
    let LoopExits { mut breaks, continues, values, .. } = exits;
    program.loop_values.borrow_mut().insert(body, values);
    // Every path that starts another iteration: the end of the body and each `continue`.
    let repeats: Vec<_> = std::iter::once(&body_state).chain(&continues).filter(|repeat| repeat.reachable).collect();
    for scope_index in 0..before.scopes.len() {
        for (id, binding) in &before.scopes[scope_index] {
            let moved_at = repeats.iter().find_map(|repeat| {
                repeat
                    .scopes
                    .get(scope_index)
                    .and_then(|scope| scope.get(id))
                    .filter(|after| after.move_count > binding.move_count)
                    .and_then(|after| after.moved_at)
            });
            if let Some(moved_at) = moved_at {
                reporter.push(
                    Diagnostic::error(
                        "PACO-E0502",
                        span,
                        format!("loop body may move `{}` on more than one iteration", binding.name),
                    )
                    .with_secondary(moved_at, "value moved here"),
                );
            }
        }
    }
    if condition.is_some() {
        breaks.push(entry);
    }
    if !breaks.is_empty() {
        merge_many_branch_states(&before, &breaks, state);
    }
}

/// Runs `check` on code already checked once. What an earlier pass found is
/// kept, and not reported twice.
fn check_again<T>(program: &Program, reporter: &mut Reporter, check: impl FnOnce(&mut Reporter) -> T) -> T {
    let mut again = Reporter::new();
    reporter.diagnostics().iter().for_each(|known| again.push(known.clone()));
    let known = again.diagnostics().len();
    let tasks = program.tasks.borrow().clone();
    let checked = check(&mut again);
    program.tasks.replace(tasks);
    for found in &again.diagnostics()[known..] {
        let same = |known: &Diagnostic| known.code() == found.code() && known.primary().span == found.primary().span;
        if !reporter.diagnostics().iter().any(same) {
            reporter.push(found.clone());
        }
    }
    checked
}

/// Checks one iteration of a loop that starts in the state `entry`.
fn check_iteration(
    body: &Block,
    entry: &OwnershipState,
    program: &Program,
    reporter: &mut Reporter,
) -> (OwnershipState, LoopExits) {
    let mut state = entry.clone();
    let exits = Rc::new(RefCell::new(LoopExits { kept_at_entry: state.kept.len(), ..LoopExits::default() }));
    state.loop_boundaries.push(state.scopes.len());
    state.loop_exits.push(exits.clone());
    check_block(body, program, &mut state, reporter);
    state.loop_boundaries.pop();
    state.loop_exits.pop();
    (state, exits.take())
}

/// Adds to `entry` the borrows its locals hold at the end of an iteration, and
/// returns whether there was a new one.
fn carry_borrows<'a>(entry: &mut OwnershipState, ends: impl Iterator<Item = &'a OwnershipState>) -> bool {
    let mut carried = false;
    // The next iteration has a new `&mut` in each of its own locals, and what
    // the old one was made from is held apart.
    let outer: HashSet<OwnerId> = entry.scopes.iter().flat_map(|scope| scope.keys().copied()).collect();
    let is_from_iteration =
        |borrow: &BorrowOrigin| borrow.owner.is_referent() && borrow.owner.id.is_some_and(|id| !outer.contains(&id));
    for end in ends.filter(|end| end.reachable) {
        join_replaced(entry, end);
        for (before, after) in entry.scopes.iter_mut().zip(&end.scopes) {
            for (id, binding) in before {
                let held = after.get(id).into_iter().flat_map(|after| &after.borrows);
                for borrow in held.filter(|borrow| !is_from_iteration(borrow)) {
                    if !holds_borrow(&binding.borrows, borrow) {
                        binding.borrows.push(borrow.clone());
                        carried = true;
                    }
                }
            }
        }
    }
    carried
}

/// Adds what `from` keeps for the operands that read a variable's old value.
fn join_replaced(into: &mut OwnershipState, from: &OwnershipState) {
    for (held, borrows) in &from.replaced {
        let known = into.replaced.entry(*held).or_default();
        for borrow in borrows {
            if !holds_borrow(known, borrow) {
                known.push(borrow.clone());
            }
        }
    }
}

/// Whether `borrows` has `borrow`, taken at the same place in the source.
fn holds_borrow(borrows: &[BorrowOrigin], borrow: &BorrowOrigin) -> bool {
    borrows.iter().any(|known| {
        same_borrow(known, borrow) && known.created_at == borrow.created_at && known.field_path == borrow.field_path
    })
}

fn check_call(callee: &Expr, args: &[Expr], program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    let Expr::Ident(name, _) = callee else {
        check_value_call(callee, args, program, state, reporter);
        return;
    };
    if state.get(callee).is_some() {
        check_value_call(callee, args, program, state, reporter);
        return;
    }
    let is_builtin = |builtin: &str| name == builtin && program.typed.function(name).is_none();
    if is_builtin("spawn_blocking")
        && let [work] = args
    {
        let span = expr_span(work);
        check_value_crossing(work, span, program, state, reporter);
        check_result_crossing(work, span, program, reporter);
    }
    let temporaries = check_argument_temporary_borrow_conflicts(args, program, state, reporter);
    if is_builtin("print") || is_builtin("panic") || is_builtin("todo") || program.test_asserts.contains(name) {
        for arg in args {
            check_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter);
        }
        return;
    }
    let signature = program.typed.function(name);
    for (index, arg) in args.iter().enumerate() {
        let param = signature.and_then(|signature| signature.param(index));
        if is_variant_constructor(name, program) {
            consume_expr_with_temporary_borrows(arg, &temporaries, program, state, reporter);
        } else {
            check_argument(arg, param, &temporaries, program, state, reporter);
        }
    }
    if let Some(signature) = signature {
        store_argument_borrows(None, args, &signature.all_params(), program, state, reporter);
    }
}

fn collect_pattern_ids(pattern: &Pat, locals: &Locals, ids: &mut HashSet<OwnerId>) {
    match pattern {
        Pat::Ident(..) => ids.extend(locals.pat(pattern).map(OwnerId::Local)),
        Pat::Binding { pattern: inner, .. } => {
            ids.extend(locals.pat(pattern).map(OwnerId::Local));
            collect_pattern_ids(inner, locals, ids);
        }
        Pat::Tuple(items, _) | Pat::Enum { fields: items, .. } | Pat::Or(items, _) => {
            items.iter().for_each(|item| collect_pattern_ids(item, locals, ids));
        }
        Pat::Struct { fields, .. } => fields.iter().for_each(|(_, item)| collect_pattern_ids(item, locals, ids)),
        Pat::Reference { pattern: inner, .. } => collect_pattern_ids(inner, locals, ids),
        Pat::Range { .. } | Pat::Wildcard(_) | Pat::Literal(..) | Pat::Splice(..) => {}
    }
}

/// Whether calling a method on `receiver` can copy it: a `dyn` reached through
/// an `Rc` counts, as its methods only borrow.
fn receiver_is_copy(receiver: &Expr, program: &Program, state: &OwnershipState) -> bool {
    match shared_value(receiver, program) {
        Some(Type::Dyn(_)) => Some(true),
        Some(shared) => type_is_copy(shared, &state.copy_names),
        None => typed_copy(receiver, program, state),
    }
    .unwrap_or(false)
}

/// Whether the call is the native `len` of a slice, which only reads it.
fn is_slice_len(receiver: &Expr, method: &str, args: &[Expr], program: &Program) -> bool {
    method == "len"
        && args.is_empty()
        && used_type(receiver, program).is_some_and(|ty| matches!(referent(ty), Type::Slice(_)))
}

fn check_method_call(
    receiver: &Expr,
    method: &str,
    args: &[Expr],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let shared = shared_value(receiver, program);
    scopes::note_spawn(receiver, args, program, state);
    if method == "send"
        && typed_type_name(receiver, program).as_deref() == Some("Sender")
        && let Some(value) = args.first()
    {
        check_sent_value(value, program, reporter);
    }
    let signature = method_signature(receiver, method, program, state);
    let receiver_is_copy = receiver_is_copy(receiver, program, state);
    let clones_fn = method == "clone" && callee_type(receiver, program).is_some();
    let is_native = signature.is_none() && is_native_method(receiver, method, program);
    // A tuple that copies is read before the arguments run.
    let is_read_early =
        || matches!(program.expr_types.get(receiver), Some(ty @ Type::Tuple(_)) if is_copy(ty, &state.copy_names));
    let lends = match signature {
        Some(signature) => signature.first_borrow(),
        None => (is_native && !is_read_early()).then_some(false),
    };
    let receiver_is_borrowed = is_slice_len(receiver, method, args, program)
        || clones_fn
        || program.object_trait(receiver, method).is_some()
        || is_native
        || lends.is_some();
    let receiver_root =
        place_root(receiver).filter(|root| state.get(root).is_some_and(|binding| binding.moved_at.is_none()));
    let reborrowed = place_root(receiver).is_some() && is_unique_borrow(receiver, program, state);
    let is_read_only = receiver_is_copy || receiver_is_borrowed || reborrowed;
    // `a[{ a = b; 0 }].m(..)` borrows the element once the index has run, and
    // what it borrows then is what the arguments have to leave alone.
    let runs_first = is_read_only && receiver_root.is_some() && place_has_index(receiver);
    if runs_first && let Some(root) = receiver_root {
        check_receiver_place(receiver, program, state, reporter);
        // A `&mut` receiver is checked when the call starts.
        if lends != Some(true) {
            check_ident_use(root, state, reporter);
        }
    }
    let receiver_borrows = lends
        .map(|mutable| {
            conflicting_owners(receiver, mutable, state)
                .into_iter()
                .map(|(owner, mutable)| BorrowOrigin {
                    owner,
                    mutable,
                    created_at: expr_span(receiver),
                    field_path: None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let reborrows_through_binding = root_place_name(receiver)
        .and_then(|root| state.get(root))
        .is_some_and(|binding| !binding.borrows.is_empty() && !holds_by_value(binding) && !lends_exclusively(binding));
    for receiver_borrow in receiver_borrows.iter().filter(|_| !reborrows_through_binding) {
        check_borrow_conflict(expr_span(receiver), receiver_borrow, state, reporter);
    }
    if let Some(borrow) = receiver_borrows.first() {
        check_reborrow_conflict(receiver, borrow.mutable, expr_span(receiver), state, reporter);
    }
    let stored_origins = stored_in_receiver(receiver, signature, args, program, state);
    // The `&mut` borrow of a receiver starts at the call, once the arguments
    // have run: it conflicts with a borrow one of them passes in, not with
    // what computing them borrows.
    let borrow_starts_at_call = lends == Some(true);
    let receiver_borrow_count = receiver_borrows.len();
    let mut temporaries =
        check_argument_temporary_borrow_conflicts_with(args, receiver_borrows, program, state, reporter);
    if borrow_starts_at_call {
        temporaries.drain(..receiver_borrow_count);
    }
    if place_root(receiver).is_none() {
        // A receiver that is a borrow some call returned is live already.
        temporaries.extend(borrow_origins_from_expr(receiver, program, state));
    }
    if runs_first {
    } else if is_read_only {
        check_expr_with_temporary_borrows(receiver, &temporaries, program, state, reporter);
    } else if shared.is_some() {
        check_expr_with_temporary_borrows(receiver, &temporaries, program, state, reporter);
        report_move_out_of_shared(receiver, reporter);
    } else {
        consume_expr_with_temporary_borrows(receiver, &temporaries, program, state, reporter);
    }
    let owned_receiver = !receiver_is_borrowed && shared.is_none() && !program.takes_borrow_as_self(receiver, method);
    if owned_receiver && signature.is_some() {
        check_receiver_is_owned(receiver, method, program, state, reporter);
    }
    // A `&mut` receiver is read once the arguments have run, with what they
    // left in it.
    let read_late = receiver_root.filter(|_| borrow_starts_at_call).and_then(|root| state.id(root));
    state.read_late.extend(read_late.map(|id| (id, expr_span(receiver))));
    check_method_arguments(args, signature, &temporaries, program, state, reporter);
    if read_late.is_some() {
        state.read_late.pop();
    }
    if borrow_starts_at_call && let Some(root) = receiver_root {
        check_ident_use(root, state, reporter);
    }
    // The receiver holds the arguments once the call has read them.
    store_borrows(receiver, &stored_origins, true, expr_span(receiver), program, state, reporter);
    if let Some(signature) = signature {
        store_method_argument_borrows(receiver, signature, args, program, state, reporter);
    }
}

/// What a call of a method that takes `&mut self` may leave in the receiver.
fn stored_in_receiver(
    receiver: &Expr,
    signature: Option<&FunctionSig>,
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let Some(signature) = signature.filter(|signature| signature.first_borrow() == Some(true)) else {
        return Vec::new();
    };
    // A borrow parameter is a lookup key, and a function one a callback, unless
    // the receiver's own fields are declared to hold borrows.
    let holds_borrows =
        typed_type_name(receiver, program).is_some_and(|name| program.type_holds(&Type::Struct(name, Vec::new())));
    let holder = expr_ty(receiver, program, state).map(without_borrow);
    let has_room_for = |arg: &Expr| {
        holder.as_ref().is_none_or(|holder| program.has_room_for(holder, expr_ty(arg, program, state).as_ref()))
    };
    args.iter()
        .enumerate()
        .filter(|(index, _)| match signature.param(index + 1) {
            Some(Type::Borrow { .. } | Type::Fn(..)) => holds_borrows,
            param => param.is_some_and(|param| is_open_or_holds(param, program)),
        })
        .filter(|(_, arg)| has_room_for(arg))
        .flat_map(|(_, arg)| kept_origins(arg, program, state))
        .collect()
}

/// Whether the call is a method the compiler supplies on a `string` or a
/// tuple, which only reads its receiver.
fn is_native_method(receiver: &Expr, method: &str, program: &Program) -> bool {
    matches!(method, "hash" | "eq" | "cmp" | "clone" | "display")
        && program.expr_types.get(receiver).is_some_and(|ty| matches!(referent(ty), Type::String | Type::Tuple(_)))
}

/// A method call's arguments, after its receiver: each one a `Copy`
/// parameter takes is read, and every other one moves.
fn check_method_arguments(
    args: &[Expr],
    signature: Option<&FunctionSig>,
    temporaries: &[BorrowOrigin],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    for (index, arg) in args.iter().enumerate() {
        let param = signature.and_then(|signature| signature.param(index + 1));
        check_argument(arg, param, temporaries, program, state, reporter);
    }
}

fn check_argument_temporary_borrow_conflicts(
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
    reporter: &mut Reporter,
) -> Vec<BorrowOrigin> {
    check_argument_temporary_borrow_conflicts_with(args, Vec::new(), program, state, reporter)
}

fn check_argument_temporary_borrow_conflicts_with(
    args: &[Expr],
    initial: Vec<BorrowOrigin>,
    program: &Program,
    state: &OwnershipState,
    reporter: &mut Reporter,
) -> Vec<BorrowOrigin> {
    let mut temporaries = initial;
    // What a `&mut` argument lends conflicts with another argument that keeps a
    // borrow of it, not with one that only reads it to compute a value.
    let mut lent = Vec::new();
    for arg in args {
        let referents = lent_referents(arg, true, program, state).into_iter();
        let kept = borrow_origins_from_expr(arg, program, state);
        // The branches of one argument may lend the same place: only one runs.
        let (kept_before, lent_before) = (temporaries.len(), lent.len());
        for (borrow, is_kept) in
            kept.into_iter().map(|borrow| (borrow, true)).chain(referents.map(|lent| (lent, false)))
        {
            // The borrows that one variable holds were checked when it took them.
            let others = if is_kept && place_root(arg).is_none() { temporaries.len() } else { kept_before };
            if let Some(existing) = temporaries[..others]
                .iter()
                .chain(&lent[..lent_before])
                .find(|existing| existing.owner.overlaps(&borrow.owner) && (existing.mutable || borrow.mutable))
            {
                reporter.push(with_borrow_labels(
                    Diagnostic::error(
                        "PACO-E0605",
                        expr_span(arg),
                        format!(
                            "cannot borrow `{}` because another call argument already borrows it",
                            borrow.owner.place()
                        ),
                    ),
                    existing,
                    state,
                ));
                return temporaries;
            }
            if is_kept { temporaries.push(borrow) } else { lent.push(borrow) }
        }
    }
    temporaries
}

fn check_expr_with_temporary_borrows(
    expr: &Expr,
    borrows: &[BorrowOrigin],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let others = borrows_of_others(expr, borrows, program, state);
    let original_len = push_temporary_borrows(state, &others);
    check_expr(expr, program, state, reporter);
    state.temporary_borrows.truncate(original_len);
}

fn consume_expr_with_temporary_borrows(
    expr: &Expr,
    borrows: &[BorrowOrigin],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let others = borrows_of_others(expr, borrows, program, state);
    let original_len = push_temporary_borrows(state, &others);
    consume_expr(expr, program, state, reporter);
    state.temporary_borrows.truncate(original_len);
}

/// The `borrows` of a call that are live while `expr`, its receiver or one of
/// its arguments, is computed: not the one that `expr` gives, and not the same
/// one taken by a later argument. In `f(&s, { s = t; &s })` the first is live.
fn borrows_of_others(
    expr: &Expr,
    borrows: &[BorrowOrigin],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    if borrows.is_empty() {
        return Vec::new();
    }
    let own = borrow_origins_from_expr(expr, program, state);
    let end = expr_span(expr).end();
    let is_later =
        |borrow: &BorrowOrigin| borrow.created_at.start() >= end && own.iter().any(|own| same_borrow(own, borrow));
    borrows.iter().filter(|borrow| !holds_borrow(&own, borrow) && !is_later(borrow)).cloned().collect()
}

fn push_temporary_borrows(state: &mut OwnershipState, borrows: &[BorrowOrigin]) -> usize {
    let original_len = state.temporary_borrows.len();
    state.temporary_borrows.extend_from_slice(borrows);
    original_len
}

fn same_borrow(left: &BorrowOrigin, right: &BorrowOrigin) -> bool {
    left.owner == right.owner && left.mutable == right.mutable
}

/// A shared borrow of the place `expr`, for an operand that is
/// read in place only after its later siblings have run.
fn held_place(expr: &Expr, state: &OwnershipState) -> Option<BorrowOrigin> {
    place_root(expr).filter(|root| state.get(root).is_some())?;
    Some(BorrowOrigin { owner: state.place(expr)?, mutable: false, created_at: expr_span(expr), field_path: None })
}

fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Literal(_, span)
        | Expr::Ident(_, span)
        | Expr::Return(_, span)
        | Expr::Break(_, span)
        | Expr::Continue(span)
        | Expr::Quote(_, span)
        | Expr::Splice(_, span)
        | Expr::Yield(_, span)
        | Expr::Tuple(_, span)
        | Expr::Array(_, span)
        | Expr::ArrayRepeat { span, .. } => *span,
        Expr::Block(block) => block.span,
        Expr::Unsafe(_, span) => *span,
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

/// A zero-width span at the closing brace of `span`, where a local is dropped.
fn end_of_span(span: Span) -> Span {
    let end = span.end();
    span.with_range(end.saturating_sub(1), end)
}

/// The zero-width span right after `span`.
fn after_span(span: Span) -> Span {
    span.with_range(span.end(), span.end())
}

fn check_match(
    scrutinee: &Expr,
    arms: &[MatchArm],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    check_match_with(scrutinee, arms, check_expr, program, state, reporter);
}

/// Takes the borrow of a `match` that keeps parts of its place, once reading
/// the place said what it had to, from the `reported`th diagnostic on. A
/// conflict both find is told once, as the borrow the `match` takes.
fn borrow_for_match(
    scrutinee: &Expr,
    mutable: bool,
    reported: usize,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let span = expr_span(scrutinee);
    let mut taken = Reporter::new();
    for borrow in temporary_borrow_bindings(mutable, scrutinee, span, state) {
        check_borrow_conflict(span, &borrow, state, &mut taken);
    }
    let same = |found: &Diagnostic| {
        taken
            .diagnostics()
            .iter()
            .any(|other| other.code() == found.code() && other.primary().span == found.primary().span)
    };
    let read = &reporter.diagnostics()[reported..];
    // A place that can't be read for another reason was reported already.
    if read.is_empty() || read.iter().any(same) {
        let mut seen = 0;
        reporter.retain(|found| {
            seen += 1;
            seen <= reported || !same(found)
        });
        taken.diagnostics().iter().for_each(|found| reporter.push(found.clone()));
    }
}

/// Checks a `match`, each arm's body with `check_body`: `check_expr` when the
/// value is read, `consume_expr` when it moves.
fn check_match_with(
    scrutinee: &Expr,
    arms: &[MatchArm],
    check_body: fn(&Expr, &Program, &mut OwnershipState, &mut Reporter),
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let borrowed = program.borrowed_matches.get(scrutinee).copied();
    let scrutinee_origins = match_origins(scrutinee, program, state);
    let reported = reporter.diagnostics().len();
    if borrowed.is_some() || expr_is_copy(scrutinee, program, state) || matches_referent(scrutinee, program) {
        check_expr(scrutinee, program, state, reporter);
    } else {
        consume_expr(scrutinee, program, state, reporter);
    }
    if let Some(mutable) = borrowed
        && arms.iter().any(|arm| pattern_names_value(&arm.pattern, program))
    {
        borrow_for_match(scrutinee, mutable, reported, state, reporter);
    }
    let moved = borrowed.is_none() && !expr_is_copy(scrutinee, program, state);
    let scrutinee_ty = expr_ty(scrutinee, program, state).filter(|_| moved && !matches_referent(scrutinee, program));
    let before = state.clone();
    let mut branch_states = Vec::new();
    for arm in arms {
        let mut arm_state = before.clone();
        if scrutinee_ty.as_ref().is_some_and(|ty| rest_uses_borrow(&arm.pattern, ty, program)) {
            keep_rest(scrutinee, program, &mut arm_state);
        }
        let kept = arm_state.kept.len();
        arm_state.push_scope(expr_span(&arm.body));
        bind_pattern(&arm.pattern, program, &mut arm_state);
        bind_pattern_origins(&arm.pattern, &scrutinee_origins, program, &mut arm_state);
        keep_until_drop(&arm.pattern, after_span(expr_span(&arm.body)), program, &mut arm_state);
        if let Some(guard) = &arm.guard {
            arm_state.start(guard);
            check_to_end(guard, program, &mut arm_state, reporter);
            report_bindings_moved_by_guard(&arm.pattern, program, &mut arm_state, reporter);
        }
        arm_state.start(&arm.body);
        check_body(&arm.body, program, &mut arm_state, reporter);
        if arm_state.reachable {
            let origins = borrow_origins_from_expr(&arm.body, program, &arm_state);
            if let Some(origin) = split_ended(origins, &arm.body, &arm_state).1.first() {
                let span = expr_span(&arm.body);
                reporter.push(escaped_origin(origin, span, Some(end_of_span(span))));
            }
            check_scope_end_escapes(&arm.body, expr_span(&arm.body), &arm_state, reporter);
        }
        arm_state.pop_scope();
        arm_state.kept.truncate(kept);
        branch_states.push(arm_state);
    }
    if !branch_states.is_empty() {
        merge_many_branch_states(&before, &branch_states, state);
    }
}

/// A guard may reject its arm, so it can't give away what the pattern bound.
fn report_bindings_moved_by_guard(
    pattern: &Pat,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let mut ids = HashSet::new();
    collect_pattern_ids(pattern, &program.locals, &mut ids);
    let mut ids: Vec<_> = ids.into_iter().collect();
    ids.sort();
    for id in ids {
        let Some(binding) = state.binding_by_id_mut(Some(id)) else { continue };
        let Some(moved_at) = binding.moved_at.take() else { continue };
        let name = &binding.name;
        reporter.push(
            Diagnostic::error(
                "PACO-E0504",
                moved_at,
                format!("cannot move out of `{name}`: it is bound by an arm this guard may reject; borrow it or `clone()` it"),
            )
            .with_note(format!("`&{name}` borrows it and `{name}.clone()` copies it"))
            .with_fix(Applicability::Review, "clone it", vec![after(moved_at, ".clone()")]),
        );
    }
}

/// What the names a `match` on `scrutinee` binds may borrow.
fn match_origins(scrutinee: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let Some(&mutable) = program.borrowed_matches.get(scrutinee) else {
        return borrow_origins_from_expr(scrutinee, program, state);
    };
    places::place_borrow_origins(scrutinee, mutable, expr_span(scrutinee), program, state)
}

fn pattern_names_value(pattern: &Pat, program: &Program) -> bool {
    let mut ids = HashSet::new();
    collect_pattern_ids(pattern, &program.locals, &mut ids);
    !ids.is_empty()
}

/// Borrow-checks a `quote { .. }` template's splice points only
/// (`phase-9-comptime` Decision 7) — mirrors `paco-resolve`'s/
/// `paco-types`' own quote handling: the template's own literal
/// structure is not real code yet, only each splice's own inner
/// expression is.
fn check_quote_splices(body: &QuoteBody, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    visit_splices(body, &mut |splice| check_expr(splice, program, state, reporter));
}

fn visit_splices(body: &QuoteBody, visit: &mut dyn FnMut(&Expr)) {
    struct Splices<'v>(&'v mut dyn FnMut(&Expr));
    impl Visit for Splices<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            match expr {
                Expr::Splice(inner, _) => self.0(inner),
                _ => walk_expr(self, expr),
            }
        }

        fn visit_item(&mut self, item: &Item) {
            if let Item::Methods(block) = item
                && let Ty::Splice(inner, _) = &block.target
            {
                self.0(inner);
            }
            ast::walk_item(self, item);
        }
    }
    ast::walk_quote_body(&mut Splices(visit), body);
    ast::visit_template_ty_splices(body, visit);
}

/// Whether reading `expr` copies it, or its type was already reported.
fn expr_is_copy_or_unknown(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    match program.expr_types.get(expr) {
        Some(Type::Error | Type::Unknown | Type::Never) => true,
        _ => expr_is_copy(expr, program, state),
    }
}

/// Whether `expr` is the `self` of a method that borrows it, read as a value
/// that does not copy. The type checker gives such a `self` its referent's
/// type, or the borrow where one is expected.
fn moves_borrowed_self(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    matches!(expr, Expr::Ident(name, _) if name == "self")
        && state.get(expr).is_some_and(|binding| matches!(binding.ty, Some(Type::Borrow { .. })))
        && program.expr_types.get(expr).is_some_and(|ty| {
            !matches!(ty, Type::Borrow { .. } | Type::Error | Type::Unknown | Type::Never)
                && !paco_types::is_copy(ty, &state.copy_names)
        })
}

/// Why the place `expr` can't be moved out of.
fn unowned_reason(expr: &Expr, program: &Program, state: &OwnershipState) -> &'static str {
    match expr {
        _ if program.opens_owned_box(expr) => "inside a `Box`",
        Expr::Field { base, .. } if shared_value(base, program).is_some() => "inside an `Rc` or `Arc`",
        Expr::Index { .. } => "an element of a collection",
        Expr::Unary { op: UnaryOp::Deref, expr, .. } if program.is_box(expr) => unowned_reason(expr, program, state),
        Expr::Unary { op: UnaryOp::Deref, .. } => "behind a borrow",
        Expr::Field { base, .. } if program.opens_owned_box(base) => "inside a `Box`",
        Expr::Field { base, .. }
            if !expr_ty(base, program, state).is_some_and(|ty| matches!(ty, Type::Borrow { .. })) =>
        {
            unowned_reason(base, program, state)
        }
        _ => "behind a borrow",
    }
}

fn report_move_out_of_drop_type(base: &Expr, span: Span, reporter: &mut Reporter) {
    reporter.push(Diagnostic::error(
        "PACO-E0503",
        span,
        format!(
            "cannot move a field out of `{}`: its type has a `drop` method (moving out of a borrow, an index or a capture is `PACO-E0504`)",
            paco_syntax::fmt::format_expr(base)
        ),
    ));
}

/// A method that takes `self` by value, called on the value an `Rc` holds.
fn report_move_out_of_shared(receiver: &Expr, reporter: &mut Reporter) {
    let place = paco_syntax::fmt::format_expr(receiver);
    let message =
        format!("cannot move the value out of `{place}`: other owners may share it; borrow it or `clone()` it");
    reporter.push(
        Diagnostic::error("PACO-E0504", expr_span(receiver), message)
            .with_note(format!("`{place}.get()` borrows it and `{place}.get().clone()` copies it"))
            .with_fix(Applicability::Review, "clone it", vec![after(expr_span(receiver), ".get().clone()")]),
    );
}

/// A method that takes `self` moves the receiver, so a borrow of a value that is
/// not `Copy` can't be one. Consuming the receiver reports a place behind a
/// shared borrow; a borrow itself, and a place behind a `&mut`, are left to here.
fn check_receiver_is_owned(
    receiver: &Expr,
    method: &str,
    program: &Program,
    state: &OwnershipState,
    reporter: &mut Reporter,
) {
    if lends_owned_value(receiver, program, state) {
        report_method_moves_out_of_borrow(receiver, method, reporter);
    } else if place_root(receiver).is_some()
        && is_unique_borrow(receiver, program, state)
        && !expr_is_copy(receiver, program, state)
    {
        report_move_out_of_place(receiver, "behind a borrow", reporter);
    }
}

/// Whether `receiver` is a borrow of a value that is not `Copy`, which a method
/// that takes `self` would move out of its owner.
fn lends_owned_value(receiver: &Expr, program: &Program, state: &OwnershipState) -> bool {
    let Some(mut ty) = program.expr_types.get(receiver) else { return false };
    if !matches!(ty, Type::Borrow { .. }) {
        return false;
    }
    while let Type::Borrow { ty: inner, .. } = ty {
        ty = inner;
    }
    type_is_copy(ty, &state.copy_names) == Some(false)
}

fn report_method_moves_out_of_borrow(receiver: &Expr, method: &str, reporter: &mut Reporter) {
    let (owner, moved) = match receiver {
        Expr::Borrow { expr, .. } => (expr.as_ref(), ""),
        _ => (receiver, "*"),
    };
    let place = paco_syntax::fmt::format_expr(owner);
    let message = format!("cannot move out of `{moved}{place}`: it is behind a borrow; borrow it or `clone()` it");
    reporter.push(
        Diagnostic::error("PACO-E0504", expr_span(receiver), message)
            .with_note(format!("`{method}` takes `self` by value; `{place}.clone()` copies it"))
            .with_fix(
                Applicability::Review,
                format!("use `{place}.clone()`"),
                vec![Edit::new(expr_span(receiver), format!("{place}.clone()"))],
            ),
    );
}

/// `text` written right after `span`.
fn after(span: Span, text: &str) -> Edit {
    Edit::new(span.with_range(span.end(), span.end()), text)
}

fn report_move_out_of_place(expr: &Expr, reason: &str, reporter: &mut Reporter) {
    let place = paco_syntax::fmt::format_expr(expr);
    let (borrow, clone) = match expr {
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => {
            let pointer = paco_syntax::fmt::format_expr(expr);
            (pointer.clone(), format!("{pointer}.clone()"))
        }
        _ => (format!("&{place}"), format!("{place}.clone()")),
    };
    reporter.push(
        Diagnostic::error(
            "PACO-E0504",
            expr_span(expr),
            format!("cannot move out of `{place}`: it is {reason}; borrow it or `clone()` it"),
        )
        .with_note(format!("`{borrow}` borrows it and `{clone}` copies it"))
        .with_fix(Applicability::Review, format!("use `{clone}`"), vec![Edit::new(expr_span(expr), clone)]),
    );
}

/// Whether `*expr`, with `expr` a `Box`, is a place this function owns, so
/// that its value can move out: a local, or a part of one reached through
/// fields and `*` only.
fn owns_boxed_place(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    let borrowed = |ty: Option<Type>| matches!(ty, Some(Type::Borrow { .. } | Type::RawPointer { .. }));
    match expr {
        _ if program.opens_owned_box(expr) => false,
        Expr::Ident(..) => !borrowed(state.get(expr).and_then(|binding| binding.ty.clone())),
        Expr::Field { base, .. } => !borrowed(expr_ty(base, program, state)) && owns_boxed_place(base, program, state),
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => program.is_box(expr) && owns_boxed_place(expr, program, state),
        Expr::Index { .. } => false,
        _ => true,
    }
}

/// The first part of the place `expr` whose type has a `drop` of its own.
fn part_with_drop<'e>(expr: &'e Expr, program: &Program, state: &OwnershipState) -> Option<&'e Expr> {
    let inner = match expr {
        Expr::Field { base, .. } => part_with_drop(base, program, state),
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => part_with_drop(expr, program, state),
        _ => None,
    };
    inner.or_else(|| expr_ty(expr, program, state).is_some_and(|ty| ty_has_drop(&ty, program)).then_some(expr))
}

fn consume_expr(expr: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    match expr {
        _ if program.opens_owned_box(expr) => {
            check_expr(expr, program, state, reporter);
            if !expr_is_copy_or_unknown(expr, program, state) {
                report_move_out_of_place(expr, "inside a `Box`", reporter);
            }
        }
        Expr::Ident(_, span) => {
            if moves_borrowed_self(expr, program, state) {
                check_expr(expr, program, state, reporter);
                report_move_out_of_place(expr, "behind a borrow", reporter);
            } else if state.get(expr).is_some_and(|binding| binding.copy) || reads_copy(expr, program, state) {
                check_expr(expr, program, state, reporter);
            } else if let Some(id) = state.id(expr) {
                consume_local(id, *span, state, reporter);
            }
        }
        Expr::Field { base, field, span, .. } => {
            if expr_is_copy_or_unknown(expr, program, state) {
                check_expr(base, program, state, reporter);
                return;
            }
            let root = place_root(base);
            let root_ty = root.and_then(|root| expr_ty(root, program, state));
            let owned_root = matches!(root, Some(Expr::Ident(..)))
                && !program.opens_owned_box(base)
                && !root_ty.as_ref().is_some_and(|ty| matches!(ty, Type::Borrow { .. } | Type::RawPointer { .. }));
            let owned_root = owned_root && !is_shared_place(expr, program);
            let has_index = place_has_index(base);
            // Moving a non-`Copy` field out of an owned local is an ordinary
            // partial move: this checker has no per-field state, so it
            // conservatively treats it as moving the whole root binding —
            // sound, since nothing later can use a remaining field without
            // the flat, whole-binding move tracking flagging it.
            if owned_root && !has_index {
                if let Some(part) = part_with_drop(base, program, state) {
                    check_expr(base, program, state, reporter);
                    report_move_out_of_drop_type(part, *span, reporter);
                } else {
                    let keeps = siblings_use_borrow(base, field, program, state);
                    consume_expr(base, program, state, reporter);
                    if keeps {
                        keep_rest(base, program, state);
                    }
                }
                return;
            }
            check_value(base, program, state, reporter);
            if root.is_none() && siblings_use_borrow(base, field, program, state) {
                keep_rest(base, program, state);
            }
            if root.is_none() {
                if is_shared_place(expr, program) {
                    report_move_out_of_place(expr, unowned_reason(expr, program, state), reporter);
                    return;
                }
                // The rest of a temporary is dropped, unless it has a `drop`.
                let base_ty = expr_ty(base, program, state);
                if base_ty.is_some_and(|ty| !matches!(ty, Type::Borrow { .. }) && ty_has_drop(&ty, program)) {
                    report_move_out_of_drop_type(base, *span, reporter);
                }
                return;
            }
            report_move_out_of_place(expr, unowned_reason(expr, program, state), reporter);
        }
        Expr::Unary { op: UnaryOp::Deref, expr: pointer, .. }
            if program.is_box(pointer)
                && !expr_is_copy_or_unknown(expr, program, state)
                && owns_boxed_place(pointer, program, state) =>
        {
            consume_expr(pointer, program, state, reporter)
        }
        Expr::Index { .. } | Expr::Unary { op: UnaryOp::Deref, .. } => {
            check_expr(expr, program, state, reporter);
            if !expr_is_copy_or_unknown(expr, program, state) {
                report_move_out_of_place(expr, unowned_reason(expr, program, state), reporter);
            }
        }
        Expr::Block(block) | Expr::Unsafe(block, _) => consume_block(block, program, state, reporter),
        Expr::If { condition, then_branch, else_branch, .. } => {
            check_to_end(condition, program, state, reporter);
            let before = state.clone();
            let mut then_state = before.clone();
            consume_block(then_branch, program, &mut then_state, reporter);
            let mut else_state = before.clone();
            if let Some(else_branch) = else_branch {
                else_state.start(else_branch);
                consume_expr(else_branch, program, &mut else_state, reporter);
            }
            merge_branch_states(&before, &then_state, &else_state, state);
        }
        Expr::Match { scrutinee, arms, .. } => consume_match(scrutinee, arms, program, state, reporter),
        Expr::Select { arms, default, .. } => {
            check_select(arms, default.as_ref(), consume_expr, program, state, reporter)
        }
        _ => check_value(expr, program, state, reporter),
    }
}

/// `value` gave away a part, and what is left of it is dropped as it would have
/// been: a variable at the end of its scope, a temporary at the end of its
/// statement.
fn keep_rest(value: &Expr, program: &Program, state: &mut OwnershipState) {
    let Some(root) = place_root(value) else {
        let origins = borrow_origins_from_expr(value, program, state);
        state.kept.extend(origins);
        return;
    };
    if let Some(binding) = state.get_mut(root) {
        binding.maybe_kept = binding.moved_at.is_some();
    }
}

/// Whether dropping what is left of a `ty` once `pattern` has moved what it
/// binds runs a `drop` that can use a borrow.
fn rest_uses_borrow(pattern: &Pat, ty: &Type, program: &Program) -> bool {
    if !drop_uses_borrow(ty, program) {
        return false;
    }
    let members = || program.typed.task_types().member_types(ty).into_iter().flatten();
    match pattern {
        Pat::Ident(..) if program.locals.pat(pattern).is_some() => false,
        Pat::Binding { .. } => false,
        Pat::Or(items, _) => items.iter().any(|item| rest_uses_borrow(item, ty, program)),
        Pat::Wildcard(_) | Pat::Literal(..) | Pat::Range { .. } | Pat::Reference { .. } | Pat::Splice(..) => true,
        _ if ty_has_drop(ty, program) => true,
        // A variant with no parts.
        Pat::Ident(..) => false,
        Pat::Tuple(items, _) => {
            let Type::Tuple(types) = ty else { return true };
            items.iter().zip(types).any(|(item, ty)| rest_uses_borrow(item, ty, program))
        }
        Pat::Enum { path, fields, .. } => members()
            .filter(|(variant, _)| Some(*variant) == path.last().map(String::as_str))
            .zip(fields)
            .any(|((_, ty), field)| rest_uses_borrow(field, &ty, program)),
        // shortcut: counts the fields of the other variants too, needs the variant's own list
        Pat::Struct { fields, .. } => {
            members().any(|(name, ty)| match fields.iter().find(|(field, _)| field == name) {
                Some((_, field)) => rest_uses_borrow(field, &ty, program),
                None => drop_uses_borrow(&ty, program),
            })
        }
    }
}

/// Whether dropping the fields of `base` other than `field` uses a borrow.
fn siblings_use_borrow(base: &Expr, field: &str, program: &Program, state: &OwnershipState) -> bool {
    let Some(ty) = expr_ty(base, program, state) else { return false };
    if !drop_uses_borrow(&ty, program) {
        return false;
    }
    if let Type::Tuple(items) = &ty {
        let others = items.iter().enumerate().filter(|(index, _)| index.to_string() != field);
        return others.into_iter().any(|(_, ty)| drop_uses_borrow(ty, program));
    }
    let members = program.typed.task_types().member_types(&ty);
    members.into_iter().flatten().any(|(name, ty)| name != field && drop_uses_borrow(&ty, program))
}

fn check_let(statement: &LetStmt, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    let value = statement.value.as_ref().map(|value| for_iter_value(value, program, state));
    let declared = program.locals.pat(&statement.pattern).and_then(|id| program.typed.type_of_local(id));
    let copy = match declared {
        Some(ty) => is_copy(ty, &state.copy_names),
        None => value.is_some_and(|value| expr_is_copy(value, program, state)),
    };
    if let Some(value) = value {
        if copy {
            check_expr(value, program, state, reporter);
        } else {
            consume_expr(value, program, state, reporter);
        }
    }
    if let Some(value) = value.filter(|_| !copy)
        && expr_ty(value, program, state).is_some_and(|ty| rest_uses_borrow(&statement.pattern, &ty, program))
    {
        keep_rest(value, program, state);
    }
    let mut borrows = value.map_or_else(Vec::new, |value| borrow_origins_from_expr(value, program, state));
    keep_loop_temporaries(&statement.pattern, &mut borrows, state);
    define_let_pattern(
        &statement.pattern,
        matches!(value, Some(Expr::Borrow { .. } | Expr::Closure { .. })),
        borrows,
        program,
        state,
        reporter,
    );
}

fn is_for_cursor(pattern: &Pat) -> bool {
    matches!(pattern, Pat::Ident(name, _) if name.starts_with(ast::FOR_CURSOR_PREFIX))
}

/// The temporaries that `e` makes in `for x in e` live until the loop ends, so
/// they have an owner in the loop's own scope.
fn keep_loop_temporaries(pattern: &Pat, borrows: &mut [BorrowOrigin], state: &mut OwnershipState) {
    if !is_for_cursor(pattern) {
        return;
    }
    let Some(cursor) = state.locals.pat(pattern) else { return };
    let owner = Owner::local(Some(OwnerId::LoopTemporaries(cursor)), TEMPORARY_BORROW_OWNER.to_string());
    let mut kept = false;
    for borrow in borrows.iter_mut().filter(|borrow| borrow.owner.is_temporary()) {
        borrow.owner = owner.clone();
        kept = true;
    }
    if kept {
        state.define_owner(owner);
    }
}

/// A desugared `for`'s `e.$iter()` (`ast::FOR_ITER_METHOD`) is `e` itself
/// when `e` is already an iterator, so it moves `e` like `let it = e`;
/// otherwise it stays the call `method_signature` reads as `e.iter()`.
fn for_iter_value<'e>(value: &'e Expr, program: &Program, state: &OwnershipState) -> &'e Expr {
    match value {
        Expr::MethodCall { receiver, method, .. }
            if method == ast::FOR_ITER_METHOD
                && (method_signature(receiver, "next", program, state).is_some()
                    || method_signature(receiver, method, program, state).is_none()) =>
        {
            receiver
        }
        _ => value,
    }
}

fn consume_block(block: &Block, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    check_block_with(block, consume_expr, program, state, reporter);
}

fn consume_match(
    scrutinee: &Expr,
    arms: &[MatchArm],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    check_match_with(scrutinee, arms, consume_expr, program, state, reporter);
}

fn check_discarded_expr(expr: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    if expr_is_copy(expr, program, state) {
        check_expr(expr, program, state, reporter);
    } else {
        consume_expr(expr, program, state, reporter);
    }
}

/// Checks a call's argument. A `&mut T` place is reborrowed for the call, so
/// its binding stays usable afterwards; a value that copies is read, and any
/// other one moves.
fn check_argument(
    arg: &Expr,
    param: Option<&Type>,
    temporaries: &[BorrowOrigin],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let read = typed_copy(arg, program, state) == Some(true)
        || param.is_some_and(|ty| matches!(ty, Type::Borrow { .. }) || is_copy(ty, &state.copy_names))
        || (place_root(arg).is_some() && is_unique_borrow(arg, program, state));
    if read {
        check_expr_with_temporary_borrows(arg, temporaries, program, state, reporter);
    } else {
        consume_expr_with_temporary_borrows(arg, temporaries, program, state, reporter);
    }
}

fn is_unique_borrow(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    // The recorded type of a receiver may already be the referent's, as for
    // `self.len()` with `self: &mut []T`; its declared type says it is a borrow.
    matches!(program.expr_types.get(expr), Some(Type::Borrow { mutable: true, .. }))
        || matches!(expr_ty(expr, program, state), Some(Type::Borrow { mutable: true, .. }))
}

fn check_ident_use(expr: &Expr, state: &OwnershipState, reporter: &mut Reporter) {
    if let Some(binding) = state.get(expr) {
        check_local_use(binding, expr_span(expr), reporter);
    }
}

/// Reports a read of the place `expr` that something else can change through a
/// live `&mut`. A use that borrows the place reports that conflict itself.
fn check_read_while_mutably_borrowed(expr: &Expr, state: &OwnershipState, reporter: &mut Reporter) {
    let span = expr_span(expr);
    let reported = reporter.diagnostics().iter().any(|diagnostic| {
        let primary = diagnostic.primary().span;
        matches!(diagnostic.code(), "PACO-E0604" | "PACO-E0605" | "PACO-E0607")
            && primary.anchor() == span.anchor()
            && primary.start() <= span.start()
            && span.end() <= primary.end()
    });
    let Some(read) = held_place(expr, state).filter(|_| !reported) else { return };
    let changed = state
        .scopes
        .iter()
        .flat_map(|scope| scope.values())
        .filter(|holder| state.last_use(holder).is_some())
        .flat_map(|holder| &holder.borrows)
        .chain(state.replaced_in_use().map(|(_, borrow, _)| borrow))
        .chain(&state.kept)
        .any(|borrow| borrow.mutable && borrow.owner.overlaps(&read.owner));
    if changed {
        check_borrow_conflict(span, &read, state, reporter);
    }
}

/// Going through a borrow that the local `place` starts from needs that local
/// to be free too: a closure may hold a borrow of the binding itself.
fn check_reborrow_conflict(place: &Expr, mutable: bool, span: Span, state: &OwnershipState, reporter: &mut Reporter) {
    let Some(root) = place_root(place) else { return };
    let reborrows = state
        .get(root)
        .is_some_and(|binding| !binding.borrows.is_empty() && !holds_by_value(binding) && !lends_exclusively(binding));
    if reborrows && let Some(mut borrow) = held_place(root, state) {
        borrow.mutable = mutable;
        check_borrow_conflict(span, &borrow, state, reporter);
    }
}

fn check_local_use(binding: &BindingState, span: Span, reporter: &mut Reporter) {
    if let Some(moved_at) = binding.moved_at {
        reporter.push(
            Diagnostic::error("PACO-E0501", span, format!("use of moved value `{}`", binding.name))
                .with_secondary(moved_at, "value moved here"),
        );
    }
}

/// Moves the value out of local `id` at `span`.
fn consume_local(id: OwnerId, span: Span, state: &mut OwnershipState, reporter: &mut Reporter) {
    let Some(binding) = state.binding_by_id(Some(id)) else {
        return;
    };
    check_local_use(binding, span, reporter);
    let owner = Owner::local(Some(id), binding.name.clone());
    let called = || state.called.iter().find(|called| called.owner.overlaps(&owner));
    if let Some(existing) = active_borrows_of(&owner, state).map(|(_, borrow)| borrow).next().or_else(called) {
        reporter.push(with_borrow_labels(
            Diagnostic::error("PACO-E0606", span, format!("cannot move `{}` while it is borrowed", owner.name)),
            existing,
            state,
        ));
    }
    if let Some(binding) = state.binding_by_id_mut(Some(id))
        && !binding.copy
    {
        binding.moved_at = Some(span);
        binding.maybe_kept = false;
        binding.move_count += 1;
    }
}

fn merge_many_branch_states(before: &OwnershipState, branches: &[OwnershipState], target: &mut OwnershipState) {
    if branches.is_empty() {
        return;
    }
    for scope_index in 0..before.scopes.len() {
        for name in before.scopes[scope_index].keys() {
            let max_move_count = branches
                .iter()
                .filter_map(|branch| {
                    branch.scopes.get(scope_index).and_then(|scope| scope.get(name)).map(|binding| binding.move_count)
                })
                .max();
            if let Some(max_move_count) = max_move_count
                && let Some(binding) = target.scopes.get_mut(scope_index).and_then(|scope| scope.get_mut(name))
            {
                binding.move_count = max_move_count;
            }
        }
    }

    let reachable_branches: Vec<_> = branches.iter().filter(|branch| branch.reachable).collect();
    if reachable_branches.is_empty() {
        target.reachable = false;
        return;
    }
    target.reachable = true;
    reachable_branches.iter().for_each(|branch| join_replaced(target, branch));
    for borrow in reachable_branches.iter().flat_map(|branch| &branch.kept) {
        if !holds_borrow(&target.kept, borrow) {
            target.kept.push(borrow.clone());
        }
    }
    // A binding moved on only some paths counts as moved after the merge
    // (spec §3, "Drop"): codegen's per-local drop flag frees it on the
    // paths that kept it.
    for scope_index in 0..before.scopes.len() {
        for name in before.scopes[scope_index].keys() {
            let moved_at = reachable_branches.iter().find_map(|branch| {
                branch.scopes.get(scope_index).and_then(|scope| scope.get(name)).and_then(|binding| binding.moved_at)
            });
            if let Some(binding) = target.scopes.get_mut(scope_index).and_then(|scope| scope.get_mut(name)) {
                binding.moved_at = moved_at;
                binding.maybe_kept = moved_at.is_some()
                    && reachable_branches
                        .iter()
                        .filter_map(|branch| branch.scopes.get(scope_index)?.get(name))
                        .any(|kept| kept.moved_at.is_none() || kept.maybe_kept);
                // What it borrows on any path, it may borrow after the merge.
                let mut borrows: Vec<BorrowOrigin> = Vec::new();
                for branch in &reachable_branches {
                    let held = branch.scopes.get(scope_index).and_then(|scope| scope.get(name));
                    for borrow in held.into_iter().flat_map(|held| &held.borrows) {
                        if !holds_borrow(&borrows, borrow) {
                            borrows.push(borrow.clone());
                        }
                    }
                }
                binding.borrows = borrows;
            }
        }
    }
}

fn merge_branch_states(
    before: &OwnershipState,
    left: &OwnershipState,
    right: &OwnershipState,
    target: &mut OwnershipState,
) {
    merge_many_branch_states(before, &[left.clone(), right.clone()], target);
}

/// Defines the locals that `pattern` binds.
fn bind_pattern(pattern: &Pat, program: &Program, state: &mut OwnershipState) {
    match pattern {
        Pat::Ident(..) => define_local(pattern, Vec::new(), program, state),
        Pat::Binding { pattern: inner, .. } => {
            define_local(pattern, Vec::new(), program, state);
            bind_pattern(inner, program, state);
        }
        Pat::Tuple(items, _) | Pat::Enum { fields: items, .. } | Pat::Or(items, _) => {
            items.iter().for_each(|item| bind_pattern(item, program, state));
        }
        Pat::Struct { fields, .. } => fields.iter().for_each(|(_, item)| bind_pattern(item, program, state)),
        Pat::Reference { pattern: inner, .. } => bind_pattern(inner, program, state),
        Pat::Range { .. } | Pat::Wildcard(_) | Pat::Literal(..) | Pat::Splice(..) => {}
    }
}

fn define_local(pattern: &Pat, borrows: Vec<BorrowOrigin>, program: &Program, state: &mut OwnershipState) {
    let ty = program.locals.pat(pattern).and_then(|id| program.typed.type_of_local(id));
    state.define(pattern, ty.cloned(), borrows);
}

fn define_let_pattern(
    pattern: &Pat,
    borrow_checked_at_value: bool,
    borrows: Vec<BorrowOrigin>,
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if let Pat::Ident(_, span) = pattern {
        for borrow in &borrows {
            if borrow.owner.is_temporary() {
                // One value may borrow several temporaries: say it once.
                reporter.push(escaped_borrow(TEMPORARY_BORROW_OWNER, *span, None));
                break;
            } else if !borrow_checked_at_value && borrow.created_at.start() >= state.current_statement {
                check_borrow_conflict(*span, borrow, state, reporter);
            }
        }
        define_local(pattern, borrows, program, state);
    } else {
        bind_destructuring_pattern(pattern, borrows, program, state);
        let mut ids = HashSet::new();
        collect_pattern_ids(pattern, &program.locals, &mut ids);
        let bound = ids.into_iter().filter_map(|id| state.binding_by_id(Some(id)));
        let mut held = bound.filter(|binding| binding.ty.as_ref().is_some_and(|ty| program.type_holds(ty)));
        let temporary = held.find_map(|binding| binding.borrows.iter().find(|borrow| borrow.owner.is_temporary()));
        if let Some(borrow) = temporary {
            reporter.push(escaped_borrow(TEMPORARY_BORROW_OWNER, borrow.created_at, None));
        }
    }
}

fn bind_destructuring_pattern(
    pattern: &Pat,
    borrows: Vec<BorrowOrigin>,
    program: &Program,
    state: &mut OwnershipState,
) {
    bind_pattern(pattern, program, state);
    bind_pattern_origins(pattern, &borrows, program, state);
}

fn borrow_origins_from_expr(expr: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    match expr {
        Expr::Borrow { mutable, expr, span } => places::borrow_expr_origins(expr, *mutable, *span, program, state),
        Expr::Ident(..) => state
            .get(expr)
            .filter(|binding| {
                matches!(binding.ty, Some(Type::Borrow { .. }))
                    || program.expr_types.get(expr).is_none_or(|ty| *ty == Type::Unknown || program.type_may_hold(ty))
            })
            .map(|binding| {
                let held = binding.borrows.iter().map(|borrow| BorrowOrigin {
                    owner: borrow.owner.clone(),
                    mutable: borrow.mutable,
                    created_at: borrow.created_at,
                    field_path: borrow.field_path.clone(),
                });
                held.chain(lenders::given_origin(binding, expr_span(expr), program, state)).collect()
            })
            .unwrap_or_default(),
        Expr::Call { callee, args, .. } if program.calls_value(expr) => {
            method_call_borrow_origins(expr, callee, ast::CALL_METHOD, args, program, state)
        }
        Expr::Call { callee, args, .. } => call_borrow_origins(expr, callee, args, program, state),
        Expr::MethodCall { receiver, method, args, .. } => {
            method_call_borrow_origins(expr, receiver, method, args, program, state)
        }
        Expr::Block(block) | Expr::Unsafe(block, _) => borrow_origins_from_block(block, program, state),
        Expr::Try { expr: inner, .. } => try_origins(expr, inner, program, state),
        Expr::Select { arms, default, .. } => arms
            .iter()
            .map(|arm| &arm.body)
            .chain(default)
            .flat_map(|body| borrow_origins_from_block(body, program, state))
            .collect(),
        Expr::Binary { op, left, right, .. } => operator_origins(expr, *op, left, right, program, state),
        Expr::Field { .. } | Expr::Index { .. } | Expr::Unary { op: UnaryOp::Deref, .. } => {
            places::read_origins(expr, program, state)
        }
        Expr::StructLiteral { fields, .. } => fields
            .iter()
            .flat_map(|(field, value)| {
                borrow_origins_from_expr(value, program, state)
                    .into_iter()
                    .map(|origin| prefix_origin_field_path(origin, std::slice::from_ref(field)))
            })
            .collect(),
        Expr::Tuple(items, _) | Expr::Array(items, _) => {
            items.iter().flat_map(|item| borrow_origins_from_expr(item, program, state)).collect()
        }
        Expr::ArrayRepeat { value, .. } => borrow_origins_from_expr(value, program, state),
        Expr::Closure { body, is_move, .. } => closure_origins(expr, *is_move, body, program, state),
        Expr::Loop { body, span } => loop_origins(expr, *span, body, program, state),
        Expr::If { then_branch, else_branch, .. } => {
            let mut origins = borrow_origins_from_block(then_branch, program, state);
            if let Some(else_branch) = else_branch.as_deref() {
                origins.extend(borrow_origins_from_expr(else_branch, program, state));
            }
            origins
        }
        Expr::AssociatedCall { ty, function, args, .. } => {
            if let Some((receiver, args)) = program.trait_path_receiver(ty, args) {
                return method_call_borrow_origins(expr, receiver, function, args, program, state);
            }
            if let Some(signature) = program.module_function(ty, function) {
                return signature_borrow_origins(expr, None, signature, args, program, state);
            }
            let Some(name) = type_name(ty) else {
                return Vec::new();
            };
            if program.typed.is_variant(&name, function) {
                return args.iter().flat_map(|arg| borrow_origins_from_expr(arg, program, state)).collect();
            }
            match program.associated(ty, function) {
                Some(signature) => signature_borrow_origins(expr, None, signature, args, program, state),
                None => Vec::new(),
            }
        }
        Expr::Match { scrutinee, arms, .. } => arm_origins(scrutinee, arms, program, state),
        _ => Vec::new(),
    }
}

/// What the value of a `match` borrows, by way of any arm.
fn arm_origins(
    scrutinee: &Expr,
    arms: &[ast::MatchArm],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let scrutinee_origins = match_origins(scrutinee, program, state);
    arms.iter()
        .flat_map(|arm| {
            let mut arm_state = state.clone();
            arm_state.push_scope(expr_span(&arm.body));
            bind_pattern(&arm.pattern, program, &mut arm_state);
            bind_pattern_origins(&arm.pattern, &scrutinee_origins, program, &mut arm_state);
            split_ended(borrow_origins_from_expr(&arm.body, program, &arm_state), &arm.body, &arm_state).0
        })
        .collect()
}

/// What `inner?` takes out holds what the `Result` or `Option` did.
fn try_origins(expr: &Expr, inner: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let holds = program.expr_types.get(expr).is_none_or(|ty| program.type_may_hold(ty));
    if holds { borrow_origins_from_expr(inner, program, state) } else { Vec::new() }
}

/// An overloaded operator gives what its method returns.
fn operator_origins(
    expr: &Expr,
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let Some(method) = operator_method(op) else { return Vec::new() };
    method_call_borrow_origins(expr, left, method, std::slice::from_ref(right), program, state)
}

fn call_borrow_origins(
    expr: &Expr,
    callee: &Expr,
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let Expr::Ident(function_name, _) = callee else {
        return value_call_origins(expr, callee, args, program, state);
    };
    if state.get(callee).is_some() {
        return value_call_origins(expr, callee, args, program, state);
    }
    if is_variant_constructor(function_name, program) {
        return args.iter().flat_map(|arg| borrow_origins_from_expr(arg, program, state)).collect();
    }
    let Some(signature) = program.typed.function(function_name) else {
        return Vec::new();
    };
    signature_borrow_origins(expr, None, signature, args, program, state)
}

fn method_call_borrow_origins(
    expr: &Expr,
    receiver: &Expr,
    method: &str,
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let Some(signature) = method_signature(receiver, method, program, state) else {
        if method != "clone" || !is_native_method(receiver, method, program) {
            return Vec::new();
        }
        // A tuple's clone holds the borrows the tuple does.
        return places::held_behind(receiver, program, state);
    };
    let mut origins = signature_borrow_origins(expr, Some((receiver, method)), signature, args, program, state);
    if method == "join" {
        scopes::leave_scopes(&mut origins, state);
    }
    origins
}

/// What the result of `call` borrows, by the signature of what it calls.
fn signature_borrow_origins(
    call: &Expr,
    receiver: Option<(&Expr, &str)>,
    signature: &FunctionSig,
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let return_ty = signature.return_ty();
    if *return_ty == Type::Unit {
        return Vec::new();
    }
    let params = signature.all_params();
    let mut lenders = lenders::lenders(&params, return_ty, signature.lifetimes(), receiver.is_some(), program);
    let mut origins = match return_ty {
        Type::Borrow { mutable, .. } => {
            let receiver = receiver.map(|(receiver, _)| receiver);
            borrow_origins_from_params(&params, &lenders, args, receiver, *mutable, program, state)
        }
        _ => {
            // A generator keeps all its `iter fn` was given, whatever its items
            // borrow.
            if program.expr_types.get(call).is_some_and(|ty| is_generator(ty, program)) {
                lenders.fill(true);
            }
            held_borrow_origins(call, receiver, signature, &lenders, args, program, state)
        }
    };
    if !origins.is_empty()
        && let Some(holder) = expr_ty(call, program, state)
    {
        origins.retain(|origin| program.has_room_for_borrow_of(&holder, &origin.owner, state));
    }
    origins
}

fn held_borrow_origins(
    call: &Expr,
    receiver: Option<(&Expr, &str)>,
    signature: &FunctionSig,
    lenders: &[bool],
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    if !program.expr_types.get(call).is_some_and(|ty| program.type_holds(ty)) {
        return Vec::new();
    }
    let lent_self = receiver.filter(|_| lenders.first() == Some(&true));
    let mut origins = lent_self.map_or_else(Vec::new, |(receiver, method)| {
        // A method that takes `self` keeps a `&mut` receiver as an argument is.
        let mut origins = if program.takes_borrow_as_self(receiver, method) {
            kept_origins(receiver, program, state)
        } else {
            borrow_origins_from_expr(receiver, program, state)
        };
        // `&self` lends the `&mut` a receiver is or holds as shared, unless the
        // result may give it back, as a lock's guard does.
        if signature.first_borrow() == Some(false)
            && expr_ty(call, program, state).is_some_and(|ty| !holds_mutable_borrow(&ty, program))
        {
            origins.iter_mut().for_each(|origin| origin.mutable = false);
        }
        origins.extend(lent_by_receiver(call, receiver, method, signature, program, state));
        origins
    });
    let arg_lenders = lenders.get(usize::from(receiver.is_some())..).unwrap_or_default();
    for (_, arg) in arg_lenders.iter().zip(args).filter(|(lent, _)| **lent) {
        origins.extend(kept_origins(arg, program, state));
    }
    origins
}

/// The borrow of the receiver itself that `receiver.method()` returns inside
/// another value, as `Vec::get` does in its `Option<&T>`. None when the result
/// holds a borrow only through a type argument (`Vec<&T>::pop`), and none for
/// an iterator whose items are detached: they borrow what it borrows.
fn lent_by_receiver(
    call: &Expr,
    receiver: &Expr,
    method: &str,
    signature: &FunctionSig,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let Some(takes_mut) = signature.first_borrow() else { return Vec::new() };
    let iterator = (method == "next").then(|| typed_type_name(receiver, program)).flatten();
    // Its `T` is what the body lends from the generator itself.
    let lends_item = iterator.as_deref() == Some(LENDING_GENERATOR);
    let item = lends_item.then(|| expr_ty(call, program, state)).flatten();
    let return_ty = item.as_ref().unwrap_or(signature.return_ty());
    if !lends_item && !program.type_holds(return_ty) || iterator.is_some_and(|name| program.typed.is_detached(&name)) {
        return Vec::new();
    }
    if let Some(origins) = places::origins_behind_receiver(receiver, program, state) {
        return origins;
    }
    // A generator holds the receiver as its method took it.
    let mutable = holds_mutable_borrow(return_ty, program)
        || takes_mut && program.typed.task_types().reaches(return_ty, &|ty| is_generator(ty, program));
    let owners = match place_root(receiver) {
        // `for x in &xs` is `(&xs).iter()`: a borrow even where the type of
        // `xs` is not known here.
        None if matches!(receiver, Expr::Borrow { expr, .. } if place_root(expr).is_some()) => Vec::new(),
        None if !takes_mut && is_static_string(receiver, program, state) => Vec::new(),
        None => vec![(Owner::temporary(), mutable)],
        Some(root) if places::is_reference(root, program, state) => {
            places::owners_behind(receiver, borrow_owners(receiver, mutable, state), program, state)
        }
        Some(_) => state.place(receiver).map(|owner| (owner, mutable)).into_iter().collect(),
    };
    owners
        .into_iter()
        .map(|(owner, mutable)| BorrowOrigin { owner, mutable, created_at: expr_span(receiver), field_path: None })
        .collect()
}

/// What the value of `block` borrows. A block that wasn't checked yet is read
/// for its `let`s only: what its statements store in a local is not seen.
fn borrow_origins_from_block(block: &Block, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    if let Some(origins) = program.block_origins.borrow().get(block) {
        return origins.clone();
    }
    let mut local_state = state.clone();
    local_state.push_scope(block.span);
    for statement in &block.stmts {
        let Stmt::Let(statement) = statement else {
            continue;
        };
        if let Some(value) = &statement.value {
            declare_envs(value, program, &mut local_state);
        }
        let borrows = statement.value.as_ref();
        let borrows = borrows.map_or_else(Vec::new, |value| borrow_origins_from_expr(value, program, &local_state));
        define_pattern_for_origin(&statement.pattern, borrows, program, &mut local_state);
    }
    if let Some(tail) = &block.tail {
        declare_envs(tail, program, &mut local_state);
    }
    block.tail.as_deref().map_or_else(Vec::new, |tail| {
        split_ended(borrow_origins_from_expr(tail, program, &local_state), tail, &local_state).0
    })
}

fn define_pattern_for_origin(pattern: &Pat, borrows: Vec<BorrowOrigin>, program: &Program, state: &mut OwnershipState) {
    if let Pat::Ident(..) = pattern {
        define_local(pattern, borrows, program, state);
    } else {
        bind_destructuring_pattern(pattern, borrows, program, state);
    }
}

fn borrow_origins_from_params(
    params: &[Type],
    lenders: &[bool],
    args: &[Expr],
    receiver: Option<&Expr>,
    returned_mutable: bool,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let mut origins = Vec::new();
    for (index, param_ty) in params.iter().enumerate().filter(|(index, _)| lenders[*index]) {
        let borrows_receiver = index == 0 && matches!(param_ty, Type::Borrow { .. });
        let param_origins = if borrows_receiver && receiver.is_some() {
            receiver
                .map(|receiver| {
                    let span = expr_span(receiver);
                    places::receiver_borrow_origins(receiver, returned_mutable, span, program, state)
                })
                .unwrap_or_default()
        } else {
            let arg = match receiver {
                Some(receiver) if index == 0 => Some(receiver),
                Some(_) => args.get(index - 1),
                None => args.get(index),
            };
            arg.map(|arg| {
                borrow_origins_from_expr(arg, program, state)
                    .into_iter()
                    .chain(lent_referents(arg, returned_mutable, program, state))
                    .map(|origin| BorrowOrigin {
                        owner: origin.owner,
                        mutable: returned_mutable,
                        created_at: origin.created_at,
                        field_path: None,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
        };
        origins.extend(param_origins);
    }
    origins
}

fn temporary_borrow_bindings(mutable: bool, expr: &Expr, span: Span, state: &OwnershipState) -> Vec<BorrowOrigin> {
    conflicting_owners(expr, mutable, state)
        .into_iter()
        .map(|(owner, mutable)| BorrowOrigin { owner, mutable, created_at: span, field_path: None })
        .collect()
}

fn borrow_owners_or_temporary(
    expr: &Expr,
    mutable: bool,
    program: &Program,
    state: &OwnershipState,
) -> Vec<(Owner, bool)> {
    let owners = borrow_owners(expr, mutable, state);
    // A constant is written like a local, but each use makes a new value.
    let is_const = place_root(expr).is_some_and(|root| {
        state.id(root).is_none() && !matches!(program.expr_types.get(root), None | Some(Type::Fn(..)))
    });
    if !owners.is_empty() && !is_const {
        owners
    } else if place_root(expr).is_some_and(|root| state.get(root).is_some())
        || !mutable && is_static_string(expr, program, state)
        || matches!(program.expr_types.get(expr), Some(Type::Never))
    {
        Vec::new()
    } else {
        vec![(Owner::temporary(), mutable)]
    }
}

/// Whether `expr` is a string literal or a constant that is one, which lives
/// as long as the program.
fn is_static_string(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    let is_string = || matches!(program.expr_types.get(expr), Some(Type::String));
    match expr {
        Expr::Literal(Literal::String(_), _) => true,
        Expr::Ident(..) => state.get(expr).is_none() && is_string(),
        _ => program.string_consts.contains(expr),
    }
}

fn target_identifier(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Ident(..) => Some(expr),
        _ => None,
    }
}

fn prefix_origin_field_path(mut origin: BorrowOrigin, prefix: &[String]) -> BorrowOrigin {
    let mut field_path = prefix.to_vec();
    if let Some(existing) = origin.field_path.take() {
        field_path.extend(existing);
    }
    origin.field_path = Some(field_path);
    origin
}

fn prefix_borrow_field_path(mut borrow: BorrowOrigin, prefix: &[String]) -> BorrowOrigin {
    let mut field_path = prefix.to_vec();
    if let Some(existing) = borrow.field_path.take() {
        field_path.extend(existing);
    }
    borrow.field_path = Some(field_path);
    borrow
}

fn borrow_field_path_starts_with(borrow: &BorrowOrigin, prefix: &[String]) -> bool {
    borrow.field_path.as_ref().is_some_and(|field_path| field_path.starts_with(prefix))
}

fn place_field_path(expr: &Expr) -> Option<Vec<String>> {
    match expr {
        Expr::Ident(_, _) => Some(Vec::new()),
        Expr::Field { base, field, .. } => {
            let mut path = place_field_path(base)?;
            path.push(field.clone());
            Some(path)
        }
        _ => None,
    }
}

/// Reborrowing through a reference reaches the owners of what it borrows, but
/// never more mutably than the held borrow itself. Those are borrowed whole,
/// since the reference may point to any part of them. A value that only holds
/// borrows, such as an iterator, is an owner too.
fn borrow_owners(expr: &Expr, mutable: bool, state: &OwnershipState) -> Vec<(Owner, bool)> {
    let Some(root) = place_root(expr) else {
        return Vec::new();
    };
    let own = state.place(expr).map(|owner| (owner, mutable));
    let Some(binding) = state.get(root).filter(|binding| !binding.borrows.is_empty()) else {
        return own.into_iter().collect();
    };
    let via = lends_exclusively(binding).then_some(binding.id);
    let held = binding.borrows.iter().map(|borrow| {
        let mut owner = borrow.owner.clone();
        // What `binding` itself went through stays as it is.
        if via.is_some() && !owner.is_referent() {
            owner.via = via;
        }
        (owner, mutable && borrow.mutable)
    });
    if holds_by_value(binding) {
        own.into_iter().chain(held).collect()
    } else if via.is_some() {
        own.map(|(owner, mutable)| (Owner { via, ..owner }, mutable)).into_iter().chain(held).collect()
    } else {
        held.collect()
    }
}

/// Whether `binding` is a `&mut` to something borrowed here: a borrow through
/// it keeps it from being used, as a borrow of a local does.
fn lends_exclusively(binding: &BindingState) -> bool {
    !holds_by_value(binding) && binding.borrows.iter().any(|borrow| borrow.mutable)
}

/// The owners a borrow of `expr` may conflict over: `borrow_owners`, without
/// what a value or a `&mut` holds, whose own borrows are what keeps those
/// owners busy.
fn conflicting_owners(expr: &Expr, mutable: bool, state: &OwnershipState) -> Vec<(Owner, bool)> {
    let mut owners = borrow_owners(expr, mutable, state);
    if place_root(expr)
        .and_then(|root| state.get(root))
        .is_some_and(|binding| holds_by_value(binding) || lends_exclusively(binding))
    {
        owners.truncate(1);
    }
    owners
}

/// The locals whose `&mut` a borrow of `owner` went through, the last first.
/// Their own borrows are what the new one was made from.
fn reached_through(owner: &Owner, state: &OwnershipState) -> Vec<OwnerId> {
    let mut through: Vec<OwnerId> = owner.via.into_iter().collect();
    let mut index = 0;
    while let Some(id) = through.get(index).copied() {
        index += 1;
        for borrow in state.binding_by_id(Some(id)).map_or(&[][..], |binding| &binding.borrows) {
            if let Some(via) = borrow.owner.via.filter(|via| !through.contains(via)) {
                through.push(via);
            }
        }
    }
    through
}

/// What a value holds once a call has kept `arg` in it: the borrows of `arg`
/// and, when it is a `&mut` variable, the use of that variable.
fn kept_origins(arg: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let mut origins = borrow_origins_from_expr(arg, program, state);
    origins.extend(lent_referents(arg, true, program, state));
    origins
}

/// `lent_referent` of each place that `arg` can give: of every branch, when it
/// is an `if`, a `match` or a block.
fn lent_referents(arg: &Expr, mutable: bool, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let tail = |block: &Block| {
        block.tail.as_deref().map_or_else(Vec::new, |tail| lent_referents(tail, mutable, program, state))
    };
    match arg {
        Expr::Block(block) | Expr::Unsafe(block, _) => tail(block),
        Expr::If { then_branch, else_branch, .. } => {
            let mut origins = tail(then_branch);
            if let Some(other) = else_branch {
                origins.extend(lent_referents(other, mutable, program, state));
            }
            origins
        }
        Expr::Match { arms, .. } => {
            arms.iter().flat_map(|arm| lent_referents(&arm.body, mutable, program, state)).collect()
        }
        Expr::Select { arms, default, .. } => arms.iter().map(|arm| &arm.body).chain(default).flat_map(tail).collect(),
        _ => lent_referent(arg, mutable, program, state).into_iter().collect(),
    }
}

/// What a call borrows of the referent when it is passed `arg`, a place that
/// is a `&mut`: the place can't be used while the call's result is.
fn lent_referent(arg: &Expr, mutable: bool, program: &Program, state: &OwnershipState) -> Option<BorrowOrigin> {
    place_root(arg).and_then(|root| state.get(root))?;
    if !is_unique_borrow(arg, program, state) {
        return None;
    }
    let mut owner = state.place(arg)?;
    owner.via = owner.id;
    Some(BorrowOrigin { owner, mutable, created_at: expr_span(arg), field_path: None })
}

/// Whether the borrows of `binding` are held in it, or in what it points to,
/// and not what it points to itself.
fn holds_by_value(binding: &BindingState) -> bool {
    binding.ty.as_ref().is_some_and(|ty| !matches!(ty, Type::Borrow { .. })) || binding_is_reference(binding)
}

fn check_borrow_conflict(span: Span, new_borrow: &BorrowOrigin, state: &OwnershipState, reporter: &mut Reporter) {
    if was_checked_at_via(&new_borrow.owner, state) {
        return;
    }
    let through = reached_through(&new_borrow.owner, state);
    let holders = state.scopes.iter().flat_map(|scope| scope.values());
    let lenders: Vec<&BorrowOrigin> =
        holders.filter(|holder| through.contains(&holder.id)).flat_map(|holder| &holder.borrows).collect();
    if let Some((holder, existing)) = active_borrows_of(&new_borrow.owner, state).find(|(_, existing)| {
        (new_borrow.mutable || existing.mutable) && !lenders.iter().any(|lender| std::ptr::eq(*lender, *existing))
    }) {
        let holder = scopes::holder_name(holder);
        reporter.push(with_borrow_labels(
            Diagnostic::error(
                "PACO-E0604",
                span,
                format!(
                    "cannot borrow `{}` as {} because it is already borrowed by {holder}",
                    new_borrow.owner.place(),
                    if new_borrow.mutable { "mutable" } else { "shared" },
                ),
            ),
            existing,
            state,
        ));
    }
}

/// Whether `owner` is reached through a live `&mut` that keeps it from being
/// used in any other way. What that `&mut` conflicts with was reported when it
/// was made, and what it lent is found in the borrows of its own referent.
fn was_checked_at_via(owner: &Owner, state: &OwnershipState) -> bool {
    owner.id != owner.via
        && state
            .binding_by_id(owner.via)
            .is_some_and(|via| via.borrows.iter().any(|held| held.mutable && held.owner.id == owner.id))
}

fn with_borrow_labels(diagnostic: Diagnostic, borrow: &BorrowOrigin, state: &OwnershipState) -> Diagnostic {
    let diagnostic = diagnostic.with_secondary(borrow.created_at, "first borrow is here");
    if let Some((_, _, used)) = state.replaced_in_use().find(|(_, held, _)| std::ptr::eq(*held, borrow)) {
        return diagnostic.with_secondary(used, "borrow is still used here");
    }
    if state.kept.iter().any(|held| std::ptr::eq(held, borrow)) {
        return diagnostic.with_note(
            "a temporary value holds the borrow, and its `drop` runs at the end of the statement; \
             use the value in a statement of its own",
        );
    }
    let mut holders = state.scopes.iter().flat_map(|scope| scope.values());
    let holder = holders.find(|holder| holder.borrows.iter().any(|held| std::ptr::eq(held, borrow)));
    let Some((holder, last_use)) = holder.and_then(|holder| Some((holder, state.last_use(holder)?))) else {
        return diagnostic;
    };
    match holder.id {
        _ if holder.drop_uses.is_some() => diagnostic
            .with_secondary(last_use, format!("the `drop` of `{}` runs here and may use the borrow", holder.name)),
        OwnerId::Local(_) => diagnostic.with_secondary(last_use, "borrow is still used here"),
        _ => diagnostic,
    }
}

fn check_assignment_while_borrowed(place: &Expr, span: Span, state: &OwnershipState, reporter: &mut Reporter) {
    let Some(owner) = state.place(place) else { return };
    let called = || state.called.iter().find(|called| called.owner.overlaps(&owner));
    if let Some(existing) = active_borrows_of(&owner, state).map(|(_, borrow)| borrow).next().or_else(called) {
        reporter.push(with_borrow_labels(
            Diagnostic::error("PACO-E0607", span, format!("cannot assign to `{}` while it is borrowed", owner.place())),
            existing,
            state,
        ));
    }
}

fn root_place_name(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Ident(..) => Some(expr),
        Expr::Field { base, .. } => root_place_name(base),
        _ => None,
    }
}

/// The call that `expr`, a place such as `*f(x)` or `f(x).field[i]`, starts from.
fn place_source(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Field { base, .. } | Expr::Index { base, .. } => place_source(base),
        Expr::Unary { op: paco_syntax::ast::UnaryOp::Deref, expr, .. } => place_source(expr),
        Expr::Call { .. } | Expr::MethodCall { .. } | Expr::AssociatedCall { .. } => Some(expr),
        _ => None,
    }
}

/// Live borrows that overlap `owner`, each with the name of the binding holding it.
fn active_borrows_of<'a>(
    owner: &'a Owner,
    state: &'a OwnershipState,
) -> impl Iterator<Item = (&'a str, &'a BorrowOrigin)> {
    state
        .scopes
        .iter()
        .flat_map(|scope| scope.values())
        .filter(|binding| state.last_use(binding).is_some())
        .flat_map(|binding| binding.borrows.iter().map(|borrow| (binding.name.as_str(), borrow)))
        .chain(state.replaced_in_use().map(|(id, borrow, _)| {
            (state.binding_by_id(Some(id)).map_or(TEMPORARY_BORROW_OWNER, |binding| &binding.name), borrow)
        }))
        .chain(state.temporary_borrows.iter().chain(&state.kept).map(|borrow| (TEMPORARY_BORROW_OWNER, borrow)))
        .filter(move |(_, borrow)| borrow.owner.overlaps(owner))
}

fn statement_position(statement: &Stmt) -> usize {
    match statement {
        Stmt::Let(statement) => statement.span.start(),
        Stmt::Expr(expr) => expr_span(expr).start(),
        Stmt::Item(_) => 0,
    }
}

/// A value of `expr`'s type crossing into another task: `Some(true)` when it
/// is a borrow, `Some(false)` when it holds one, `None` when it holds none.
fn bare_reference(expr: &Expr, program: &Program) -> Option<bool> {
    // A generator has an error of its own.
    if let Some(Type::Struct(name, _)) = program.expr_types.get(expr)
        && [GENERATOR, LENDING_GENERATOR].contains(&name.as_str())
    {
        return None;
    }
    let ty = program.expr_types.get(expr)?;
    holds_reference(ty, program).then_some(matches!(ty, Type::Borrow { .. }))
}

/// The locals that `expr` names.
fn named_locals(expr: &Expr, locals: &Locals) -> HashSet<OwnerId> {
    struct Named<'a>(&'a Locals, HashSet<OwnerId>);
    impl Visit for Named<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            self.1.extend(self.0.expr(expr).map(OwnerId::Local));
            walk_expr(self, expr);
        }
    }
    let mut named = Named(locals, HashSet::new());
    named.visit_expr(expr);
    named.1
}

/// Whether a value of the resolved type `ty` is copied rather than moved;
/// `None` when the type is not known.
fn type_is_copy(ty: &Type, copy_names: &HashSet<String>) -> Option<bool> {
    match ty {
        Type::Unknown | Type::Error => None,
        _ => Some(paco_types::is_copy(ty, copy_names)),
    }
}

fn typed_copy(expr: &Expr, program: &Program, state: &OwnershipState) -> Option<bool> {
    type_is_copy(program.expr_types.get(expr)?, &state.copy_names)
}

/// Whether the type checker says that `expr` copies. A binding made by a
/// pattern, as in `for i in 1..=3`, may not have a type of its own here.
fn reads_copy(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    typed_copy(expr, program, state) == Some(true)
}

fn expr_is_copy(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    typed_copy(expr, program, state).unwrap_or(false)
}

/// The value a method receiver or a field base holds in an `Rc` or `Arc`, when
/// it is used through one.
fn shared_value<'p>(expr: &Expr, program: &'p Program) -> Option<&'p Type> {
    let mut ty = paco_types::see_through(program.expr_types.get(expr)?, *program.seen_through.get(expr)?);
    while let Type::Borrow { ty: inner, .. } = ty {
        ty = inner;
    }
    Some(ty)
}

/// Whether the place `expr` is a part of a value in an `Rc` or `Arc`.
fn is_shared_place(expr: &Expr, program: &Program) -> bool {
    match expr {
        Expr::Field { base, .. } | Expr::Index { base, .. } => {
            shared_value(base, program).is_some() || is_shared_place(base, program)
        }
        _ => false,
    }
}

/// The type `expr` has as a method receiver or a field base: that of the value,
/// when it is used through an `Rc` or `Arc`.
fn used_type<'p>(expr: &Expr, program: &'p Program) -> Option<&'p Type> {
    shared_value(expr, program).or_else(|| program.expr_types.get(expr))
}

/// The type of `expr`. The type checker records what `self` points to, and a
/// `&mut` variable as the `&` it is used as, so whether a variable is a borrow,
/// and of which kind, is what its binding says.
fn expr_ty(expr: &Expr, program: &Program, state: &OwnershipState) -> Option<Type> {
    let typed = program.expr_types.get(expr)?.clone();
    if !matches!(expr, Expr::Ident(..)) || program.opened.contains_key(expr) {
        return Some(typed);
    }
    match state.get(expr).and_then(|binding| binding.ty.as_ref()) {
        Some(bound) if typed == Type::Unknown => Some(bound.clone()),
        Some(Type::Borrow { mutable, .. }) => Some(borrow_ty(without_borrow(typed), *mutable)),
        _ => Some(typed),
    }
}

/// The type of `param`. The type checker has what a borrowed `self` points to.
fn param_type(param: &ast::Param, program: &Program) -> Option<Type> {
    let ty = program.typed.type_of_param(param)?.clone();
    let is_self = matches!(&param.pattern, Pat::Ident(name, _) if name == "self");
    Some(match &param.ty {
        Ty::Borrow { mutable, .. } if is_self => borrow_ty(ty, *mutable),
        _ => ty,
    })
}

/// A match with an arm that looks inside a borrow only reads the borrow, so
/// it never moves the scrutinee.
fn matches_referent(scrutinee: &Expr, program: &Program) -> bool {
    program.referent_matches.contains(scrutinee)
}

fn borrow_ty(ty: Type, mutable: bool) -> Type {
    Type::Borrow { mutable, ty: Box::new(ty) }
}

fn equality_method(op: BinaryOp) -> Option<&'static str> {
    matches!(op, BinaryOp::Eq | BinaryOp::Ne).then_some("eq")
}

fn ordering_method(op: BinaryOp) -> Option<&'static str> {
    matches!(op, BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge).then_some("cmp")
}

fn operator_method(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Add => Some("add"),
        BinaryOp::Sub => Some("sub"),
        BinaryOp::Mul => Some("mul"),
        BinaryOp::Div => Some("div"),
        BinaryOp::Rem => Some("rem"),
        _ => None,
    }
}

fn method_signature<'p>(
    receiver: &Expr,
    method: &str,
    program: &Program<'p>,
    state: &OwnershipState,
) -> Option<&'p FunctionSig> {
    // `for_iter_value` has already turned an iterator's `$iter` into the iterator itself.
    let method = if method == ast::FOR_ITER_METHOD { for_iter_method(receiver, program) } else { method };
    if let Some(name) = program.object_trait(receiver, method) {
        return program.typed.trait_method(name, method);
    }
    let site = receiver.node();
    let ty = referent(used_type(receiver, program)?);
    let declared = paco_types::target_type_name(ty).and_then(|name| program.method(&name, method, site));
    declared.or_else(|| program.typed.shape_method(method)).or_else(|| match ty {
        Type::Generic(name) => bound_method(name, method, site, program, state),
        _ => None,
    })
}

/// `method` as the trait the type checker resolved the call at `site` to
/// declares it, or else the first bound of the type parameter `param` that
/// has it.
fn bound_method<'p>(
    param: &str,
    method: &str,
    site: Option<NodeId>,
    program: &Program<'p>,
    state: &OwnershipState,
) -> Option<&'p FunctionSig> {
    let resolved = program.trait_calls.get(site).filter(|call| call.method == method);
    resolved
        .and_then(|call| program.typed.trait_method(&call.trait_id, method))
        .or_else(|| state.bounds.get(param)?.iter().find_map(|bound| program.typed.trait_method(bound, method)))
}

/// The method a desugared `for` calls on `iterated` (`paco_types::for_iter_method`).
fn for_iter_method(iterated: &Expr, program: &Program) -> &'static str {
    program.expr_types.get(iterated).map_or("into_iter", paco_types::for_iter_method)
}

fn typed_type_name(expr: &Expr, program: &Program) -> Option<String> {
    paco_types::target_type_name(referent(used_type(expr, program)?))
}

fn associated_function_params(ty: &Ty, function: &str, program: &Program) -> Option<Vec<Type>> {
    program.module_function(ty, function).or_else(|| program.associated(ty, function)).map(FunctionSig::all_params)
}

fn type_name(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Path(path, _) | Ty::Generic { path, .. } => Some(path.join("::")),
        Ty::Slice(..) => Some(paco_types::SLICE_TYPE_NAME.to_string()),
        Ty::Array(..) => Some(paco_types::ARRAY_TYPE_NAME.to_string()),
        Ty::Borrow { ty, .. } => type_name(ty),
        _ => None,
    }
}

fn is_copy(ty: &Type, copy_names: &HashSet<String>) -> bool {
    type_is_copy(ty, copy_names) == Some(true)
}

#[cfg(test)]
mod tests {
    use paco_types::{FloatWidth, IntWidth};

    use super::*;

    #[test]
    fn numbers_and_shared_borrows_copy_and_strings_and_unique_borrows_move() {
        let copies = |ty: &Type| is_copy(ty, &HashSet::new());
        for ty in [Type::Int(IntWidth::U8), Type::Float(FloatWidth::F8E4M3), Type::Bool, Type::Char] {
            assert!(copies(&ty), "{} should be Copy", ty.name());
        }
        assert!(!copies(&Type::String));
        assert!(copies(&borrow_ty(Type::String, false)));
        assert!(!copies(&borrow_ty(Type::String, true)));
    }
}
