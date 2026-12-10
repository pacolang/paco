//! `&dyn Trait` and `&mut dyn Trait` (spec §6): a `paco_types::dyn_pair`
//! of the value's address and its type's vtable, a constant table holding
//! the address of each of the trait's methods in declaration order.

use super::*;

impl Lowerer<'_> {
    /// `expr`, a `&T` or `&mut T`, as the pair its coercion to
    /// `&dyn trait_name` makes.
    pub(super) fn lower_dyn_coercion(&mut self, expr: &Expr, trait_name: &str) -> Operand {
        let outer = self.uncoerced.replace(expr as *const Expr);
        let data = self.lower_operand(expr);
        self.uncoerced = outer;
        let concrete = strip_borrow(&self.type_of(expr)).clone();
        let type_name = type_name_of(&concrete).unwrap_or_else(|| concrete.name());
        let symbolic = nominal_type_args(strip_borrow(&self.symbolic_type_of(expr))).to_vec();
        let typed = self.typed;
        let methods = typed
            .dyn_methods(trait_name)
            .iter()
            .map(|method| {
                let base = self.registry.symbol(&format!("{type_name}::{method}"));
                let callee = self.registry.find_method_decl(&type_name, method).map(|(decl, _)| decl);
                let (key, slots) = self.instance_of(Some(&type_name), callee, &symbolic);
                // The type checker rejects these (`PACO-E0364`): a vtable call passes none.
                assert!(slots.is_empty(), "`{type_name}::{method}` takes hidden dimension arguments");
                self.instantiations.record(&base, &key)
            })
            .collect();
        let address = Type::RawPointer { mutable: false, ty: Box::new(Type::Unit) };
        let vtable = self.declare_local(None, address, false);
        self.push(Statement::Assign(Place::Local(vtable), Rvalue::Vtable(methods)));
        let pair_ty = paco_types::dyn_pair();
        let pair = self.declare_local(None, pair_ty.clone(), false);
        self.push(Statement::Assign(
            Place::Local(pair),
            Rvalue::Aggregate { ty: pair_ty, variant: None, fields: vec![data, Operand::Copy(Place::Local(vtable))] },
        ));
        Operand::Copy(Place::Local(pair))
    }

    /// `receiver.method(args)` through the vtable of a `&dyn trait_name`
    /// receiver, behind any number of further borrows.
    pub(super) fn lower_dyn_method_call(
        &mut self,
        receiver: &Expr,
        trait_name: &str,
        method: &str,
        args: &[Expr],
        call_expr: &Expr,
    ) -> Operand {
        let typed = self.typed;
        let methods = typed.dyn_methods(trait_name);
        let index = methods.iter().position(|name| name == method).expect("the type checker found the method");
        let address = Type::RawPointer { mutable: false, ty: Box::new(Type::Unit) };
        let table_ty = Type::Tuple(vec![address; methods.len()]);
        let mut operand = self.lower_operand(receiver);
        let mut ty = self.symbolic_type_of(receiver);
        while let Type::Borrow { ty: inner, .. } = ty
            && matches!(inner.as_ref(), Type::Borrow { .. })
        {
            let pointee = paco_types::erase_symbolic(&inner);
            operand = Operand::Copy(Place::Deref { address: Box::new(operand), ty: pointee });
            ty = *inner;
        }
        let pair = match operand {
            Operand::Copy(place) | Operand::Move(place) => place,
            constant @ Operand::Constant(_) => {
                let local = self.declare_local(None, paco_types::dyn_pair(), false);
                self.push(Statement::Assign(Place::Local(local), Rvalue::Use(constant)));
                Place::Local(local)
            }
        };
        let field = |base: Place, index: usize| Place::Field { base: Box::new(base), field: index.to_string() };
        let vtable = Operand::Copy(field(pair.clone(), 1));
        let callee = Operand::Copy(field(Place::Deref { address: Box::new(vtable), ty: table_ty }, index));
        let mut call_args = vec![Operand::Copy(field(pair, 0))];
        call_args.extend(args.iter().map(|arg| self.lower_operand(arg)));
        let ty = self.type_of(call_expr);
        let destination = if matches!(ty, Type::Unit) {
            None
        } else {
            Some(Place::Local(self.declare_local(None, ty.clone(), false)))
        };
        let resume = self.reserve_block();
        self.finish_current(Terminator::CallIndirect {
            callee,
            args: call_args,
            destination: destination.clone(),
            resume,
        });
        self.switch_to(resume);
        match destination {
            Some(place) if self.is_copy(&ty) => Operand::Copy(place),
            Some(place) => Operand::Move(place),
            None => Operand::Constant(Constant::Unit),
        }
    }
}

/// The trait of a `&dyn Trait` value behind any number of borrows.
pub(super) fn dyn_trait_of(ty: &Type) -> Option<&str> {
    match ty {
        Type::Dyn(name) => Some(name),
        Type::Borrow { ty, .. } => dyn_trait_of(ty),
        _ => None,
    }
}
