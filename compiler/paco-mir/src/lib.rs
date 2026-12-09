//! Paco's backend-independent mid-level IR (MIR).

pub mod autodiff;
pub mod backend;
pub mod body;
pub mod comptime;
pub mod dims;
pub mod glue;
pub mod layout;
pub mod lower;
pub mod type_layout;

pub use backend::{Backend, ENTRY_RETURNS_VALUE_SYMBOL, ENTRY_SYMBOL, ObjectFile, SourceLocator, Target};
pub use body::{
    BasicBlock, BasicBlockId, BinOp, BlockSpans, Body, CallTarget, Constant, Local, LocalDecl, MathOp, Operand, Place,
    Profile, QuoteTemplate, Rvalue, Statement, Terminator, UnOp,
};
pub use comptime::{ComptimeKey, ComptimeValue, splice_sites};
pub use layout::{FieldLayout, Layout, Repr, scalar_layout, struct_layout};
pub use lower::{
    ComptimeSite, GRAD_PREFIX, InstantiationRegistry, PANIC_SYMBOL, TypeRegistry, collect_symbols, is_comptime_only,
    is_primitive_type_name, lower_function, lower_function_with_substitutions, lower_instance, lower_iter_fn,
    lower_iter_fn_with_substitutions, mangled_name,
};
pub use type_layout::TypeLayouts;
