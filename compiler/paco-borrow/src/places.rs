//! What a place reached through a borrow borrows, and what a borrow read out
//! of a place borrows.

use super::{
    BorrowOrigin, Expr, Owner, OwnershipState, Program, Span, Type, UnaryOp, borrow_origins_from_expr,
    borrow_owners_or_temporary, expr_ty, extend_place_path, is_unique_borrow, kept_origins, place_root,
};

/// The expression a place expression goes through next: `a.b` in `a.b.c`.
/// Whether `expr` names a place, or is a constant, so reading it makes no value.
pub(super) fn is_place(expr: &Expr) -> bool {
    matches!(expr, Expr::Ident(..) | Expr::Literal(..)) || place_base(expr).is_some()
}

fn place_base(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Field { base, .. } | Expr::Index { base, .. } => Some(base),
        Expr::Unary { op: UnaryOp::Deref, expr, .. } => Some(expr),
        _ => None,
    }
}

pub(super) fn is_reference(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    matches!(program.expr_types.get(expr), Some(Type::Borrow { .. }))
        || matches!(expr_ty(expr, program, state), Some(Type::Borrow { .. }))
}

/// Whether the last pointer the place `expr` goes through is a raw one. What it
/// points to isn't the local that holds it, and the `unsafe` code that reads it
/// answers for how long that lives.
fn is_behind_raw_pointer(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    let is_raw = |expr: &Expr| matches!(program.expr_types.get(expr), Some(Type::RawPointer { .. }));
    std::iter::successors(place_base(expr), |expr| place_base(expr))
        .find(|expr| is_raw(expr) || is_reference(expr, program, state))
        .is_some_and(is_raw)
}

/// The origins of `&expr` or `&mut expr`. `&reference` is of the local too, and
/// not only of what that points to.
pub(super) fn borrow_expr_origins(
    expr: &Expr,
    mutable: bool,
    span: Span,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    let mut origins = place_borrow_origins(expr, mutable, span, program, state);
    // `self` stands for what it points to, so `&self` is no borrow of a borrow.
    if matches!(expr, Expr::Ident(..))
        && matches!(program.expr_types.get(expr), Some(Type::Borrow { .. }))
        && let Some(local) = state.place(expr)
    {
        origins.retain(|origin| origin.owner.id != local.id);
        let owner = Owner { is_reference: true, ..local };
        let own = BorrowOrigin { owner, mutable, created_at: span, field_path: None };
        origins.insert(0, own);
    }
    origins
}

/// The origins of a borrow of the place `expr`.
///
/// A place reached through a borrow belongs to what the borrow is of, and not
/// to the local or the temporary that holds it: `&self.inner().items` borrows
/// `self`.
pub(super) fn place_borrow_origins(
    expr: &Expr,
    mutable: bool,
    span: Span,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    if is_behind_raw_pointer(expr, program, state) {
        return Vec::new();
    }
    origins_behind(place_base(expr), program, state).unwrap_or_else(|| {
        let mut owners = borrow_owners_or_temporary(expr, mutable, program, state);
        if !mutable && place_base(expr).is_some() {
            owners = owners_behind(expr, owners, program, state);
        }
        // A reborrow of a temporary doesn't make it: it keeps where it was made,
        // which says how long it lives. The temporaries come in the order the
        // borrows that the root holds are in.
        let mut made = place_root(expr)
            .and_then(|root| state.get(root))
            .into_iter()
            .flat_map(|binding| &binding.borrows)
            .filter(|borrow| borrow.owner.is_temporary())
            .map(|borrow| borrow.created_at);
        owners
            .into_iter()
            .map(|(owner, mutable)| {
                let created_at = owner.is_temporary().then(|| made.next()).flatten().unwrap_or(span);
                BorrowOrigin { owner, mutable, created_at, field_path: None }
            })
            .collect()
    })
}

/// The origins of the borrow a method takes of its receiver, which may be a
/// borrow already.
pub(super) fn receiver_borrow_origins(
    receiver: &Expr,
    mutable: bool,
    span: Span,
    program: &Program,
    state: &OwnershipState,
) -> Vec<BorrowOrigin> {
    if let Some(origins) = origins_behind(Some(receiver), program, state) {
        return origins;
    }
    let mut origins = place_borrow_origins(receiver, mutable, span, program, state);
    if reads_reference(receiver, program, state) {
        origins.iter_mut().for_each(|origin| leave_reference(&mut origin.owner, receiver, state));
    }
    origins
}

/// The `owners` of a borrow taken through the place `expr`, which starts from a
/// reference.
pub(super) fn owners_behind(
    expr: &Expr,
    mut owners: Vec<(Owner, bool)>,
    program: &Program,
    state: &OwnershipState,
) -> Vec<(Owner, bool)> {
    if reads_reference(expr, program, state) {
        owners.iter_mut().for_each(|(owner, _)| leave_reference(owner, expr, state));
    }
    owners
}

fn reads_reference(expr: &Expr, program: &Program, state: &OwnershipState) -> bool {
    place_root(expr).is_some_and(|root| is_reference(root, program, state))
}

/// Makes `owner` what the local that `expr` starts from points to, when it is
/// that local. The caller owns what such a reference points to, so a borrow of
/// it outlives the local.
fn leave_reference(owner: &mut Owner, expr: &Expr, state: &OwnershipState) {
    if owner.id.is_some() && owner.id == place_root(expr).and_then(|root| state.id(root)) {
        owner.via = owner.id;
    }
}

/// The origins that a method's receiver adds to those of its own value, when
/// it is behind a borrow `reborrow_origins` follows.
pub(super) fn origins_behind_receiver(
    receiver: &Expr,
    program: &Program,
    state: &OwnershipState,
) -> Option<Vec<BorrowOrigin>> {
    if is_reference(receiver, program, state) && reborrow_origins(receiver, program, state).is_some() {
        return Some(Vec::new());
    }
    origins_behind(place_base(receiver), program, state)
}

/// The origins of the last borrow that the place `expr` goes through, `expr`
/// included.
fn origins_behind(expr: Option<&Expr>, program: &Program, state: &OwnershipState) -> Option<Vec<BorrowOrigin>> {
    let reference =
        std::iter::successors(expr, |expr| place_base(expr)).find(|expr| is_reference(expr, program, state))?;
    reborrow_origins(reference, program, state)
}

/// The origins of what `reference` points to. `None` for a local, and for a
/// `&mut` in a place, which a reborrow also keeps from being used:
/// `borrow_owners` knows both.
fn reborrow_origins(reference: &Expr, program: &Program, state: &OwnershipState) -> Option<Vec<BorrowOrigin>> {
    if matches!(reference, Expr::Ident(..))
        || place_root(reference).is_some() && is_unique_borrow(reference, program, state)
    {
        return None;
    }
    let whole = |origin| BorrowOrigin { field_path: None, ..origin };
    Some(kept_origins(reference, program, state).into_iter().map(whole).collect())
}

/// The origins of the value read from the place `expr`, `holder.part` or
/// `parts[0]`, when it is a borrow or holds one.
pub(super) fn read_origins(expr: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let checked = program.expr_types.get(expr);
    if !is_reference(expr, program, state) && !checked.is_some_and(|ty| program.type_may_hold(ty)) {
        return Vec::new();
    }
    let (mut root, mut references) = (expr, 0);
    while let Some(base) = place_base(root) {
        root = base;
        references += usize::from(is_reference(root, program, state));
    }
    let mut path = Vec::new();
    let exact = extend_place_path(expr, &program.union_bases, &mut path);
    let mut origins: Vec<BorrowOrigin> = borrow_origins_from_expr(root, program, state)
        .into_iter()
        .filter_map(|mut origin| {
            if let Some(held_at) = origin.field_path.take() {
                if !held_at.iter().zip(&path).all(|(held, read)| held == read) {
                    return None;
                }
                origin.field_path =
                    held_at.get(path.len()..).filter(|rest| exact && !rest.is_empty()).map(<[String]>::to_vec);
            }
            Some(origin)
        })
        .collect();
    // A shared borrow copied out of a value doesn't borrow that value.
    if !is_unique_borrow(expr, program, state) {
        for _ in 0..references {
            leave_holder(&mut origins, program, state);
        }
    }
    origins
}

/// What the value holds that `expr` is or refers to, without the borrow of it.
pub(super) fn held_behind(expr: &Expr, program: &Program, state: &OwnershipState) -> Vec<BorrowOrigin> {
    let Some(mut ty) = program.expr_types.get(expr) else { return Vec::new() };
    let mut origins = borrow_origins_from_expr(expr, program, state);
    while let Type::Borrow { ty: referent, .. } = ty {
        leave_holder(&mut origins, program, state);
        ty = referent;
    }
    if !program.type_may_hold(ty) {
        origins.clear();
    }
    origins
}

/// Removes from the origins of a reference the local it points to, when that
/// local holds all the others: a borrow read through the reference is one of
/// those the local holds.
fn leave_holder(origins: &mut Vec<BorrowOrigin>, program: &Program, state: &OwnershipState) {
    let holder = origins.iter().filter(|origin| !origin.owner.is_referent()).find_map(|origin| {
        let binding = state.binding_by_id(origin.owner.id)?;
        let ty = binding.ty.as_ref().filter(|ty| origin.owner.is_reference || !matches!(ty, Type::Borrow { .. }))?;
        let holds = |other: &BorrowOrigin| {
            other.owner.id == Some(binding.id) || binding.borrows.iter().any(|held| held.owner.id == other.owner.id)
        };
        (program.type_holds(ty) && origins.iter().all(holds)).then_some(binding.id)
    });
    if let Some(holder) = holder {
        origins.retain(|origin| origin.owner.id != Some(holder));
    }
}
