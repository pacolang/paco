//! What a closure borrows, and what may leave it (spec §3, "Closures").

use paco_types::{CaptureMode, ScopeRole};

use super::scopes::{captured_origins, check_task, scope_escapes};
use super::tasks::check_move_captures;
use super::*;

/// The name of the hidden local that holds the environment of a closure
/// written without `move`.
const CLOSURE_ENV: &str = "<closure>";

/// The closure whose body is being checked.
#[derive(Debug)]
pub(super) struct ClosureFrame {
    /// The state where the closure is written.
    pub(super) outer: OwnershipState,
    /// What each parameter that holds a borrow borrows: something that lives
    /// only for the call.
    pub(super) params: Vec<OwnerId>,
    /// What a `move` closure owns.
    owned: Vec<OwnerId>,
    pub(super) role: Option<ScopeRole>,
    /// What the closure can change, which its result may not borrow.
    exclusive: Vec<Owner>,
    pub(super) span: Span,
    /// Borrows the body stores in outer locals.
    pub(super) stored: RefCell<Vec<(OwnerId, BorrowOrigin)>>,
}

impl ClosureFrame {
    /// How many scopes lie outside the closure.
    pub(super) fn depth(&self) -> usize {
        self.outer.scopes.len()
    }
}

impl Owner {
    pub(super) fn is_env(&self) -> bool {
        matches!(self.id, Some(OwnerId::Closure(_)))
    }
}

impl Program<'_> {
    /// A new number for an owner that the source doesn't name.
    pub(super) fn next_owner(&self) -> u32 {
        self.owners.replace(self.owners.get() + 1)
    }

    fn env_owner(&self, closure: &Expr) -> Owner {
        let id = *self.envs.borrow_mut().get_or_insert_with(closure, || self.next_owner());
        Owner::local(Some(OwnerId::Closure(id)), CLOSURE_ENV.to_string())
    }

    fn captures_of(&self, closure: &Expr, body: &Expr, state: &OwnershipState) -> Vec<(OwnerId, CaptureMode)> {
        match self.captures.get(closure) {
            Some(captures) => captures.iter().map(|(id, mode)| (OwnerId::Local(*id), *mode)).collect(),
            None => {
                let named = named_locals(body, &state.locals).into_iter();
                let mut ids: Vec<_> = named.filter(|id| state.binding_by_id(Some(*id)).is_some()).collect();
                ids.sort();
                ids.into_iter().map(|id| (id, CaptureMode::Ref)).collect()
            }
        }
    }

    /// Whether a value of type `ty` may hold a borrow, a type parameter's
    /// value included.
    pub(super) fn type_may_hold(&self, ty: &Type) -> bool {
        let types = self.typed.task_types();
        let mut params = HashSet::new();
        types.holds_borrow(ty, &mut params) || !params.is_empty() || types.holds_borrow_or_fn(ty)
    }

    /// `type_may_hold` for what `ty` says itself, whatever its parameters are
    /// bound to.
    pub(super) fn type_holds(&self, ty: &Type) -> bool {
        self.typed.task_types().holds_borrow_or_fn(ty)
    }
}

/// Declares the hidden locals of the closures that `expr` writes, in the
/// innermost scope. The tail of a nested block is part of the statement that
/// holds the block, so the closure it is outlives the block.
pub(super) fn declare_envs(expr: &Expr, program: &Program, state: &mut OwnershipState) {
    struct Envs<'a> {
        program: &'a Program<'a>,
        found: Vec<Owner>,
    }
    impl Visit for Envs<'_> {
        fn visit_block(&mut self, block: &Block) {
            block.tail.iter().for_each(|tail| self.visit_expr(tail));
        }

        fn visit_expr(&mut self, expr: &Expr) {
            match expr {
                Expr::Closure { is_move: false, .. } => self.found.push(self.program.env_owner(expr)),
                // Each runs in a frame, or an iteration, of its own.
                Expr::Closure { .. } | Expr::Loop { .. } | Expr::While { .. } | Expr::Quote(..) => {}
                Expr::Spawn { expr, .. } if matches!(expr.as_ref(), Expr::Block(_)) => {}
                _ => walk_expr(self, expr),
            }
        }
    }
    let mut envs = Envs { program, found: Vec::new() };
    envs.visit_expr(expr);
    for owner in envs.found {
        if state.binding_by_id(owner.id).is_none() {
            state.define_hidden(owner);
        }
    }
}

/// What the value of a closure expression borrows: its environment, and each
/// local it captured by reference with what that local borrows. A `move`
/// closure borrows nothing, unless it is a task of a `scope`. What a scope runs
/// is run once and never kept, so its environment lends nothing.
pub(super) fn closure_origins(
    closure: &Expr,
    is_move: bool,
    body: &Expr,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let role = program.scope_role(closure);
    if is_move && role != Some(ScopeRole::Task) {
        return Vec::new();
    }
    let created_at = expr_span(closure);
    let env = BorrowOrigin { owner: program.env_owner(closure), mutable: false, created_at, field_path: None };
    let mut origins: Vec<_> = role.is_none().then_some(env).into_iter().collect();
    origins.extend(captured_origins(&program.captures_of(closure, body, state), created_at, state));
    if role == Some(ScopeRole::Task) {
        // The scope holds all of it; the handle holds what the result can.
        origins.retain(|origin| !origin.mutable);
    }
    origins
}

pub(super) fn check_closure(closure: &Expr, program: &Program, state: &mut OwnershipState, reporter: &mut Reporter) {
    let Expr::Closure { body, is_move, span, .. } = closure else { return };
    let span = *span;
    let captures = program.captures_of(closure, body, state);
    let errors = reporter.diagnostics().len();
    let role = program.scope_role(closure);
    let tasks = (role == Some(ScopeRole::Body)).then(|| state.declare_scope_tasks(program));

    let mut entry = state.clone();
    let (mut inner, stored) = check_call_of(closure, &captures, tasks, &entry, program, reporter);
    // What a scope runs, it runs once.
    let mut carried = carry_stored(&mut entry, &stored) && role.is_none();
    let mut kept = stored;
    // A borrow that one call leaves in a captured local is live when the next
    // one starts, so the body is checked again until no call leaves a new one.
    while carried {
        let (again, stored) =
            check_again(program, reporter, |again| check_call_of(closure, &captures, None, &entry, program, again));
        inner = again;
        carried = carry_stored(&mut entry, &stored);
        kept.extend(stored);
    }
    report_captures_moved_by_the_closure(&captures, state, &inner, reporter);

    if *is_move {
        if role == Some(ScopeRole::Task) {
            check_task(closure, &captures, program, state, reporter);
        } else {
            check_move_captures(closure, body, span, program, state, reporter);
        }
        for &(id, _) in &captures {
            consume_local(id, span, state, reporter);
        }
    } else if reporter.diagnostics().len() == errors {
        for &(id, mode) in &captures {
            let Some(binding) = state.binding_by_id(Some(id)) else { continue };
            if matches!(mode, CaptureMode::Ref | CaptureMode::RefMut) {
                let borrow = BorrowOrigin {
                    owner: Owner::local(Some(id), binding.name.clone()),
                    mutable: mode == CaptureMode::RefMut,
                    created_at: span,
                    field_path: None,
                };
                check_borrow_conflict(span, &borrow, state, reporter);
            }
        }
    }
    if role == Some(ScopeRole::Task) && !is_move {
        check_task(closure, &captures, program, state, reporter);
    }
    if let Some(tasks) = tasks {
        state.end_scope_tasks(tasks);
    }
    for (id, borrow) in kept {
        if state.holds_scope_tasks(id) {
            state.lend_to_tasks(id, borrow);
        } else if let Some(binding) = state.binding_by_id_mut(Some(id)) {
            binding.borrows.push(borrow);
        }
    }
}

/// Checks one call of `closure`, started in the state `entry`. Returns the state
/// at its end and the borrows it stored in outer locals. `tasks` is what the
/// tasks of the `scope` that calls it borrow.
fn check_call_of(
    closure: &Expr,
    captures: &[(OwnerId, CaptureMode)],
    tasks: Option<OwnerId>,
    entry: &OwnershipState,
    program: &Program,
    reporter: &mut Reporter,
) -> (OwnershipState, Vec<(OwnerId, BorrowOrigin)>) {
    let Expr::Closure { params, body, is_move, span } = closure else { return (entry.clone(), Vec::new()) };
    let span = *span;
    let mut inner = entry.clone();
    inner.loop_boundaries.clear();
    inner.loop_exits.clear();
    inner.return_body = None;
    inner.reachable = true;
    inner.push_scope(span);
    let param_owners = bind_params(closure, params, program, &mut inner);
    let exclusive = captures
        .iter()
        .filter_map(|(id, mode)| Some((entry.binding_by_id(Some(*id))?, *mode == CaptureMode::RefMut)))
        .flat_map(|(binding, changed)| {
            let own = changed.then(|| Owner::local(Some(binding.id), binding.name.clone()));
            // What a `&mut` that the closure takes with it points to is the
            // closure's alone too.
            let taken = move |borrow: &&BorrowOrigin| changed || *is_move && borrow.mutable;
            own.into_iter().chain(binding.borrows.iter().filter(taken).map(|borrow| borrow.owner.clone()))
        })
        .collect();
    let frame = Rc::new(ClosureFrame {
        outer: entry.clone(),
        params: param_owners,
        owned: captures.iter().filter(|_| *is_move).map(|(id, _)| *id).collect(),
        role: program.scope_role(closure),
        exclusive,
        span,
        stored: RefCell::default(),
    });
    inner.closure = Some(frame.clone());
    if let Some(tasks) = tasks {
        inner.open_scope(&frame.params, tasks, frame.clone());
    }
    inner.start(body);
    declare_envs(body, program, &mut inner);
    consume_expr(body, program, &mut inner, reporter);
    if inner.reachable {
        check_closure_result(&frame, body, program, &inner, reporter);
        check_closure_stores(&frame, &inner, reporter);
    }
    let stored = frame.stored.take();
    (inner, stored)
}

/// Adds the borrows a call left in outer locals to the state the next call
/// starts in, and returns whether there was a new one.
fn carry_stored(entry: &mut OwnershipState, stored: &[(OwnerId, BorrowOrigin)]) -> bool {
    let mut carried = false;
    for (id, borrow) in stored {
        if let Some(binding) = entry.binding_by_id_mut(Some(*id))
            && !holds_borrow(&binding.borrows, borrow)
        {
            binding.borrows.push(borrow.clone());
            carried = true;
        }
    }
    carried
}

/// Binds a closure's parameters. One that may hold a borrow holds one of a
/// hidden local, which stands for whatever the caller lends.
fn bind_params(closure: &Expr, params: &[ClosureParam], program: &Program, state: &mut OwnershipState) -> Vec<OwnerId> {
    let types = match program.expr_types.get(closure) {
        Some(Type::Fn(types, ..)) => types.as_slice(),
        _ => &[],
    };
    let mut owners = Vec::new();
    for (index, param) in params.iter().enumerate() {
        let known = types.get(index);
        bind_pattern(&param.pattern, program, state);
        if !known.is_some_and(|known| program.type_may_hold(known)) {
            continue;
        }
        let name = match &param.pattern {
            Pat::Ident(name, _) | Pat::Binding { name, .. } => name.clone(),
            _ => "the parameter".to_string(),
        };
        let owner = Owner::local(Some(OwnerId::Argument(program.next_owner())), name);
        owners.extend(owner.id);
        state.define_hidden(owner.clone());
        let mutable = !matches!(known, Some(Type::Borrow { mutable: false, .. }));
        let origin = BorrowOrigin { owner, mutable, created_at: param.span, field_path: None };
        bind_pattern_origins(&param.pattern, &[origin], program, state);
    }
    owners
}

/// Checks that the value a closure returns borrows only what outlives every
/// call of the closure and what the closure can't change.
pub(super) fn check_closure_result(
    frame: &ClosureFrame,
    value: &Expr,
    program: &Program,
    state: &OwnershipState,
    reporter: &mut Reporter,
) {
    let holds = program.expr_types.get(value).is_none_or(|ty| program.type_may_hold(ty));
    if !holds {
        return;
    }
    for origin in borrow_origins_from_expr(value, program, state) {
        let owner = &origin.owner;
        if let Some(diagnostic) = scope_escapes(frame, owner, expr_span(value), state) {
            reporter.push(diagnostic);
            return;
        }
        if owner.id.is_some_and(|id| frame.params.contains(&id)) {
            continue;
        }
        let outer = owner.is_referent() || owner.is_given() || frame.outer.binding_by_id(owner.id).is_some();
        let (message, note) = if !outer {
            reporter.push(escaped_origin(&origin, expr_span(value), None));
            return;
        } else if owner.id.is_some_and(|id| frame.owned.contains(&id)) {
            (
                format!("a `move` closure cannot return a borrow of `{}`, which it owns", owner.name),
                "the borrow would dangle once the closure is dropped; return an owned value",
            )
        } else if frame.exclusive.iter().any(|changed| changed.overlaps(owner)) {
            (
                format!("a closure that changes `{}` cannot return a borrow of it", owner.name),
                "the next call could change it while the first result is still held; return an owned value",
            )
        } else {
            continue;
        };
        reporter.push(
            Diagnostic::error("PACO-E0602", expr_span(value), message)
                .with_secondary(origin.created_at, "borrowed here")
                .with_note(note),
        );
        return;
    }
}

/// Checks what the body stored in outer locals, and through its parameters: a
/// borrow that lives only for the call can't stay there.
pub(super) fn check_closure_stores(frame: &ClosureFrame, state: &OwnershipState, reporter: &mut Reporter) {
    let leak = |owner: &Owner, holder: &str, created_at: Span| {
        if owner.is_env() {
            return escaped_env(frame.span, created_at);
        }
        let message =
            format!("borrow of `{}` is stored in `{holder}`, which outlives the call of this closure", owner.name);
        Diagnostic::error("PACO-E0602", frame.span, message).with_secondary(created_at, "borrowed here")
    };
    for id in &frame.params {
        let Some(param) = state.binding_by_id(Some(*id)) else { continue };
        if let Some(borrow) = param.borrows.iter().find(|borrow| borrow.owner.id != Some(*id)) {
            reporter.push(leak(&borrow.owner, &param.name, borrow.created_at));
        }
    }
    let mut outer: Vec<_> = state.scopes[..frame.depth()].iter().flat_map(|scope| scope.values()).collect();
    outer.sort_by_key(|binding| binding.id);
    // `lend_to_tasks` has recorded what tasks borrow.
    for binding in outer.into_iter().filter(|binding| !state.holds_scope_tasks(binding.id)) {
        let before = frame.outer.binding_by_id(Some(binding.id)).map_or(&[][..], |before| &before.borrows);
        for borrow in &binding.borrows {
            if before.iter().any(|before| same_borrow(before, borrow) && before.created_at == borrow.created_at) {
                continue;
            }
            if !borrow.owner.is_referent()
                && !borrow.owner.is_given()
                && frame.outer.binding_by_id(borrow.owner.id).is_none()
            {
                reporter.push(leak(&borrow.owner, &binding.name, borrow.created_at));
                break;
            }
            frame.stored.borrow_mut().push((binding.id, borrow.clone()));
        }
    }
}

/// A closure may run more than once, so it cannot hand a captured value away:
/// the second run would move a value it no longer owns.
fn report_captures_moved_by_the_closure(
    captures: &[(OwnerId, CaptureMode)],
    outer: &OwnershipState,
    inner: &OwnershipState,
    reporter: &mut Reporter,
) {
    for (id, _) in captures {
        let before = outer.binding_by_id(Some(*id)).and_then(|binding| binding.moved_at);
        let after = inner.binding_by_id(Some(*id)).and_then(|binding| binding.moved_at);
        if let Some(moved_at) = after
            && Some(moved_at) != before
            && let Some(binding) = outer.binding_by_id(Some(*id))
        {
            let name = &binding.name;
            reporter.push(
                Diagnostic::error(
                    "PACO-E0504",
                    moved_at,
                    format!("cannot move out of `{name}`: it is captured by a closure; borrow it or `clone()` it"),
                )
                .with_note(format!("a closure may run more than once; `clone()` `{name}` or pass it as an argument")),
            );
        }
    }
}

/// A closure value that leaves the block its environment lives in.
pub(super) fn escaped_env(span: Span, closure: Span) -> Diagnostic {
    let message = "a closure written without `move` cannot outlive the block it is written in";
    let diagnostic = Diagnostic::error("PACO-E0602", span, message)
        .with_note("it borrows what it captures; write `move` on it, so that it owns its captures");
    if closure == span { diagnostic } else { diagnostic.with_secondary(closure, "this closure") }
}

/// The function type of a callee that is a value, not an item's name.
pub(super) fn callee_type<'p>(callee: &Expr, program: &'p Program) -> Option<&'p Type> {
    let mut ty = program.expr_types.get(callee)?;
    while let Type::Borrow { ty: inner, .. } = ty {
        ty = inner;
    }
    matches!(ty, Type::Fn(..)).then_some(ty)
}

/// Checks a call of a function value. Calling a `fn` needs exclusive access to
/// the place that holds it, from when its arguments have run.
pub(super) fn check_value_call(
    callee: &Expr,
    args: &[Expr],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    if matches!(callee, Expr::Ident(..)) {
        check_ident_use(callee, state, reporter);
    } else {
        declare_envs(callee, program, state);
        check_expr(callee, program, state, reporter);
    }
    let ty = callee_type(callee, program);
    let exclusive = ty.is_some_and(Type::is_exclusive_fn);
    let mut held = held_place(callee, state);
    let errors = reporter.diagnostics().len();
    if let Some(borrow) = &mut held
        && exclusive
    {
        borrow.mutable = true;
        check_borrow_conflict(expr_span(callee), borrow, state, reporter);
    }
    let held: Vec<_> = held.into_iter().filter(|_| reporter.diagnostics().len() == errors).collect();
    let count = held.len();
    let mut temporaries = check_argument_temporary_borrow_conflicts_with(args, held, program, state, reporter);
    let called = state.called.len();
    if exclusive {
        state.called.extend(temporaries.drain(..count));
    }
    let params = match ty {
        Some(Type::Fn(params, ..)) => params.as_slice(),
        _ => &[],
    };
    for (index, arg) in args.iter().enumerate() {
        check_argument(arg, params.get(index), &temporaries, program, state, reporter);
    }
    state.called.truncate(called);
    store_argument_borrows(None, args, params, program, state, reporter);
}

/// What the result of calling a function value may borrow: what its arguments
/// do, and what the function value holds. The result of a lending callback is
/// never a borrow of the argument itself, only of what the argument holds.
pub(super) fn value_call_origins(
    call: &Expr,
    callee: &Expr,
    args: &[Expr],
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    if !program.expr_types.get(call).is_some_and(|ty| program.type_may_hold(ty)) {
        return Vec::new();
    }
    let lends = state.id(callee).is_some_and(|id| program.lending_callbacks.borrow().contains(&id));
    let held = place_root(callee).and_then(|root| state.get(root)).map_or(&[][..], |binding| &binding.borrows);
    held.iter()
        // A closure can't return a borrow of what it holds exclusively.
        .filter(|borrow| !borrow.owner.is_env() && !borrow.mutable)
        .map(|borrow| BorrowOrigin {
            owner: borrow.owner.clone(),
            mutable: borrow.mutable,
            created_at: borrow.created_at,
            field_path: None,
        })
        .chain(args.iter().flat_map(|arg| match arg {
            Expr::Borrow { expr, .. } if lends => borrow_origins_from_expr(expr, program, state),
            // A `&mut` passed on is borrowed again for the call.
            Expr::Ident(..) if lends => {
                let mut origins = kept_origins(arg, program, state);
                origins.retain(|origin| origin.owner.id.is_none() || origin.owner.id != state.id(arg));
                origins
            }
            _ => kept_origins(arg, program, state),
        }))
        .collect()
}
