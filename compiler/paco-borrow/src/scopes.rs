//! What the tasks of a `scope` borrow (spec §8, "Scopes, limits and
//! cancellation"): anything declared outside the `scope` call, until it returns.

use paco_types::{CaptureMode, ScopeRole};

use super::closures::ClosureFrame;
use super::tasks::{check_move_captures, check_scoped_captures};
use super::*;

/// The name of the hidden local that holds what the tasks of a scope borrow.
const SCOPE_TASKS: &str = "<tasks>";

/// A `scope(|s| ..)` whose closure is being checked.
#[derive(Debug)]
pub(super) struct OpenScope {
    /// What `s` borrows.
    param: OwnerId,
    tasks: OwnerId,
    frame: Rc<ClosureFrame>,
}

impl OpenScope {
    fn is_outlived_by(&self, origin: &BorrowOrigin) -> bool {
        origin.owner.is_given() || self.frame.outer.binding_by_id(origin.owner.id).is_some()
    }
}

impl Program<'_> {
    pub(super) fn scope_role(&self, closure: &Expr) -> Option<ScopeRole> {
        self.scope_roles.get(closure).copied()
    }
}

impl OwnershipState {
    pub(super) fn holds_scope_tasks(&self, id: OwnerId) -> bool {
        self.open_scopes.iter().any(|scope| scope.tasks == id)
    }

    fn is_scope(&self, owner: &Owner) -> bool {
        self.open_scopes.iter().any(|scope| owner.id == Some(scope.param))
    }

    /// Declares what the tasks of the `scope` call about to be checked borrow.
    pub(super) fn declare_scope_tasks(&mut self, program: &Program) -> OwnerId {
        let id = OwnerId::Tasks(program.next_owner());
        self.define_hidden(Owner::local(Some(id), SCOPE_TASKS.to_string()));
        id
    }

    pub(super) fn end_scope_tasks(&mut self, tasks: OwnerId) {
        self.scopes.iter_mut().for_each(|scope| {
            scope.remove(&tasks);
        });
    }

    pub(super) fn open_scope(&mut self, params: &[OwnerId], tasks: OwnerId, frame: Rc<ClosureFrame>) {
        if let [param] = params {
            self.open_scopes.push(Rc::new(OpenScope { param: *param, tasks, frame }));
        }
    }

    /// Adds to a scope's tasks what one of them borrows, and to the closure that
    /// starts it, for when the closure's own end is never reached.
    pub(super) fn lend_to_tasks(&mut self, tasks: OwnerId, borrow: BorrowOrigin) {
        if let Some(frame) = &self.closure {
            frame.stored.borrow_mut().push((tasks, borrow.clone()));
        }
        if let Some(binding) = self.binding_by_id_mut(Some(tasks)) {
            binding.borrows.push(borrow);
        }
    }
}

/// How a diagnostic names what holds a borrow.
pub(super) fn holder_name(holder: &str) -> String {
    match holder {
        SCOPE_TASKS => "a task of this `scope`".to_string(),
        TEMPORARY_BORROW_OWNER => "a temporary value".to_string(),
        // The iterator a `for` keeps has no name in the source.
        holder if holder.starts_with('$') => "the `for` loop".to_string(),
        holder => format!("`{holder}`"),
    }
}

/// The scopes `receiver`, a `&Scope`, may be, when each is one that a `scope`
/// call around this code opened.
fn scopes_of(receiver: &Expr, program: &Program, state: &OwnershipState) -> Option<Vec<Rc<OpenScope>>> {
    let origins = borrow_origins_from_expr(receiver, program, state);
    let scope = |origin: &BorrowOrigin| state.open_scopes.iter().find(|scope| origin.owner.id == Some(scope.param));
    let scopes: Option<Vec<_>> = origins.iter().map(|origin| scope(origin).cloned()).collect();
    scopes.filter(|scopes| !scopes.is_empty())
}

/// Notes which scope the task written in `receiver.spawn(args)` belongs to.
pub(super) fn note_spawn(receiver: &Expr, args: &[Expr], program: &Program, state: &OwnershipState) {
    if let [task] = args
        && program.scope_role(task) == Some(ScopeRole::Task)
    {
        program.task_scopes.borrow_mut().insert(task, scopes_of(receiver, program, state));
    }
}

/// Checks what the closure of a `Scope::spawn` captures, and holds it borrowed
/// until the `scope` call returns.
pub(super) fn check_task(
    closure: &Expr,
    captures: &[(OwnerId, CaptureMode)],
    program: &Program,
    state: &mut OwnershipState,
    reporter: &mut Reporter,
) {
    let Expr::Closure { body, is_move, span, .. } = closure else { return };
    let scopes = program.task_scopes.borrow().get(closure).cloned().flatten();
    let Some(scopes) = scopes else {
        if *is_move {
            check_move_captures(closure, body, *span, program, state, reporter);
        } else {
            let message = "only a closure written inside the `scope(|s| ..)` that opened the scope may borrow";
            reporter.push(
                Diagnostic::error("PACO-E0505", *span, message.to_string())
                    .with_note("this function's locals may be gone before the task ends; write `move` on the closure"),
            );
        }
        return;
    };
    let errors = reporter.diagnostics().len();
    check_scoped_captures(body, *span, program, state, reporter);
    if reporter.diagnostics().len() > errors {
        return;
    }
    for scope in scopes {
        for origin in captured_origins(captures, *span, state) {
            if origin.owner.id == Some(scope.param) {
                continue;
            }
            if !scope.is_outlived_by(&origin) {
                reporter.push(borrows_inside_scope(&origin, *span, &scope));
                return;
            }
            let borrow =
                BorrowOrigin { owner: origin.owner, mutable: origin.mutable, created_at: *span, field_path: None };
            state.lend_to_tasks(scope.tasks, borrow);
        }
    }
}

/// Each local a closure captures by reference, and what every captured local
/// borrows.
pub(super) fn captured_origins(
    captures: &[(OwnerId, CaptureMode)],
    created_at: Span,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let mut origins = Vec::new();
    for (id, mode) in captures {
        let Some(binding) = state.binding_by_id(Some(*id)) else { continue };
        if matches!(mode, CaptureMode::Ref | CaptureMode::RefMut) {
            let owner = Owner::local(Some(*id), binding.name.clone());
            let mutable = *mode == CaptureMode::RefMut;
            origins.push(BorrowOrigin { owner, mutable, created_at, field_path: None });
        }
        origins.extend(binding.borrows.iter().map(|borrow| BorrowOrigin {
            owner: borrow.owner.clone(),
            mutable: borrow.mutable && *mode != CaptureMode::Ref,
            created_at: borrow.created_at,
            field_path: None,
        }));
    }
    origins
}

fn borrows_inside_scope(origin: &BorrowOrigin, span: Span, scope: &OpenScope) -> Diagnostic {
    let message = if origin.owner.is_temporary() {
        "a task cannot borrow a temporary value made inside its `scope`".to_string()
    } else {
        format!("a task cannot borrow `{}`, which is declared inside its `scope`", origin.owner.name)
    };
    let diagnostic = Diagnostic::error("PACO-E0602", span, message)
        .with_secondary(scope.frame.span, "this closure returns before the task has to end")
        .with_note(
            "declare it before the `scope` call, write `move` on the closure, or open a `scope` around the task",
        );
    if origin.created_at == span { diagnostic } else { diagnostic.with_secondary(origin.created_at, "borrowed here") }
}

/// `PACO-E0602` for a closure whose result keeps the scope, as a handle does.
pub(super) fn scope_escapes(
    frame: &ClosureFrame,
    owner: &Owner,
    value: Span,
    state: &OwnershipState,
) -> Option<Diagnostic> {
    let (message, note) = match frame.role? {
        ScopeRole::Body if owner.id.is_some_and(|id| frame.params.contains(&id)) => (
            format!("the closure of a `scope` cannot return a borrow of `{}`", owner.name),
            "a task's handle holds one: join it here, or let `scope` wait for the task",
        ),
        ScopeRole::Task if state.is_scope(owner) => (
            format!("a task cannot return a borrow of `{}`", owner.name),
            "a task's handle holds one: join it in the task that started it",
        ),
        _ => return None,
    };
    Some(Diagnostic::error("PACO-E0602", value, message).with_note(note))
}

/// Leaves out of what `handle.join()` borrows the scope the handle does: the
/// result never holds it, by [`scope_escapes`].
pub(super) fn leave_scopes(origins: &mut Vec<BorrowOrigin>, state: &OwnershipState) {
    origins.retain(|origin| !state.is_scope(&origin.owner));
}
