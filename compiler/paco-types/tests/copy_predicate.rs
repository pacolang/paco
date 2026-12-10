use std::collections::HashSet;

use paco_types::{FloatWidth, IntWidth, Type, is_copy};

fn copy_types(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn primitives_and_shared_borrows_are_copy() {
    let none = HashSet::new();
    assert!(is_copy(&Type::Int(IntWidth::I64), &none));
    assert!(is_copy(&Type::Float(FloatWidth::F64), &none));
    assert!(is_copy(&Type::Bool, &none));
    assert!(is_copy(&Type::Char, &none));
    assert!(is_copy(&Type::Unit, &none));
    assert!(is_copy(&Type::Borrow { mutable: false, ty: Box::new(Type::String) }, &none));
    assert!(is_copy(&Type::RawPointer { mutable: false, ty: Box::new(Type::Unit) }, &none));
}

#[test]
fn a_mutable_borrow_is_not_copy() {
    assert!(!is_copy(&Type::Borrow { mutable: true, ty: Box::new(Type::Int(IntWidth::I64)) }, &HashSet::new()));
}

#[test]
fn only_an_extern_function_pointer_is_copy() {
    let none = HashSet::new();
    let params = vec![Type::Int(IntWidth::I64)];
    assert!(is_copy(&Type::Fn(params.clone(), Box::new(Type::Int(IntWidth::I64)), Some("C".to_string()), true), &none));
    assert!(!is_copy(&Type::Fn(params, Box::new(Type::Int(IntWidth::I64)), None, false), &none));
}

#[test]
fn a_derived_type_is_copy_when_its_arguments_are() {
    let set = copy_types(&["Option", "Point"]);
    assert!(is_copy(&Type::Enum("Option".to_string(), vec![Type::Int(IntWidth::I64)]), &set));
    assert!(!is_copy(&Type::Enum("Option".to_string(), vec![Type::String]), &set));
    assert!(is_copy(&Type::Struct("Point".to_string(), Vec::new()), &set));
}

#[test]
fn a_tuple_is_copy_when_every_element_is() {
    let none = HashSet::new();
    assert!(is_copy(&Type::Tuple(vec![Type::Int(IntWidth::I64), Type::Bool]), &none));
    assert!(!is_copy(&Type::Tuple(vec![Type::Int(IntWidth::I64), Type::String]), &none));
}
