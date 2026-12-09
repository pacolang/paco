//! Where `///` comments may stand: directly above an item, field, variant,
//! method or trait method, with only attributes between. Any other `///` is
//! `PACO-E0116`.

use std::collections::{HashMap, HashSet};

use paco_span::Span;

use crate::ast::{Block, FnDecl, Item, Module, Stmt};
use crate::lex::{Comment, CommentKind};

pub fn misplaced_doc_comments(module: &Module, source: &str, comments: &[Comment]) -> Vec<Span> {
    let lines: Vec<&str> = source.lines().collect();
    let starts = line_starts(source);
    let mut documentable = HashSet::new();
    collect_module(module, &starts, &mut documentable);

    let docs: HashMap<usize, &Comment> = comments
        .iter()
        .filter(|comment| comment.kind == CommentKind::Doc)
        .map(|comment| (line_of(&starts, comment.span.start()), comment))
        .collect();

    let mut misplaced = Vec::new();
    let mut line = 0;
    while line < lines.len() {
        let Some(comment) = docs.get(&line) else {
            line += 1;
            continue;
        };
        let mut end = line;
        while docs.contains_key(&(end + 1)) {
            end += 1;
        }
        let mut next = end + 1;
        while let Some(text) = lines.get(next).map(|text| text.trim()) {
            if text.starts_with("#[") || text.starts_with("#![") {
                next += 1;
            } else {
                break;
            }
        }
        if !documentable.contains(&next) {
            misplaced.push(comment.span);
        }
        line = end + 1;
    }
    misplaced
}

fn collect_module(module: &Module, starts: &[usize], documentable: &mut HashSet<usize>) {
    for item in &module.items {
        match item {
            Item::Fn(function) => collect_function(function, starts, documentable),
            Item::Struct(decl) => {
                add(decl.span, starts, documentable);
                for field in &decl.fields {
                    add(field.span, starts, documentable);
                }
                for method in &decl.methods {
                    collect_function(method, starts, documentable);
                }
                for constant in &decl.consts {
                    add(constant.span, starts, documentable);
                }
                for assoc in &decl.assoc_types {
                    add(assoc.span, starts, documentable);
                }
            }
            Item::Enum(decl) => {
                add(decl.span, starts, documentable);
                for variant in &decl.variants {
                    add(variant.span, starts, documentable);
                }
                for method in &decl.methods {
                    collect_function(method, starts, documentable);
                }
                for constant in &decl.consts {
                    add(constant.span, starts, documentable);
                }
            }
            Item::Trait(decl) => {
                add(decl.span, starts, documentable);
                for method in &decl.methods {
                    add(method.span, starts, documentable);
                }
                for constant in &decl.consts {
                    add(constant.span, starts, documentable);
                }
                for assoc in &decl.assoc_types {
                    add(assoc.span, starts, documentable);
                }
            }
            Item::Methods(block) => {
                add(block.span, starts, documentable);
                for method in &block.methods {
                    collect_function(method, starts, documentable);
                }
                for constant in &block.consts {
                    add(constant.span, starts, documentable);
                }
            }
            Item::Use(decl) => add(decl.span, starts, documentable),
            Item::Const(decl) => add(decl.span, starts, documentable),
            Item::Extern(block) => add(block.span, starts, documentable),
        }
    }
}

fn collect_function(function: &FnDecl, starts: &[usize], documentable: &mut HashSet<usize>) {
    add(function.span, starts, documentable);
    // A function body may hold items (`Stmt::Item`), which can be documented.
    collect_block(&function.body, starts, documentable);
}

fn collect_block(block: &Block, starts: &[usize], documentable: &mut HashSet<usize>) {
    for stmt in &block.stmts {
        if let Stmt::Item(item) = stmt {
            match item {
                Item::Fn(function) => collect_function(function, starts, documentable),
                Item::Struct(decl) => add(decl.span, starts, documentable),
                Item::Enum(decl) => add(decl.span, starts, documentable),
                Item::Trait(decl) => add(decl.span, starts, documentable),
                Item::Methods(block) => add(block.span, starts, documentable),
                Item::Use(decl) => add(decl.span, starts, documentable),
                Item::Const(decl) => add(decl.span, starts, documentable),
                Item::Extern(block) => add(block.span, starts, documentable),
            }
        }
    }
}

fn add(span: Span, starts: &[usize], documentable: &mut HashSet<usize>) {
    documentable.insert(line_of(starts, span.start()));
}

fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(source.char_indices().filter_map(|(index, ch)| (ch == '\n').then_some(index + 1)));
    starts
}

fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.binary_search(&offset).unwrap_or_else(|index| index.saturating_sub(1))
}
