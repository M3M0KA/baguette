//! Multi-module Rust code generation.
//!
//! Combines an entry [`BirModule`] and its local `.bag` dependency submodules into a single
//! warning-free Rust crate with nested `pub mod <name> { ... }` blocks, a single shared runtime
//! prelude (zero duplicate `extern crate bag_std;` / `mod __bag_rt`), `use crate::...;` imports,
//! and line-shifted [`GeneratedSpan`] mappings for `bag-diagmap`.

use std::collections::{BTreeMap, HashSet};

use bag_bir::{BirModule, BirType, FnId};
use bag_diag::DiagnosticBag;

use crate::{CodegenConfig, CodegenOutput, GeneratedSpan};

/// Input unit for multi-module Rust emission (a module path plus its lowered BIR).
#[derive(Clone, Debug)]
pub struct ModuleCodegenUnit<'a> {
    pub path: Vec<String>,
    pub module: &'a BirModule,
}

#[derive(Default)]
struct ModTreeNode<'a> {
    module: Option<&'a BirModule>,
    children: BTreeMap<String, ModTreeNode<'a>>,
}

impl<'a> ModTreeNode<'a> {
    fn insert(&mut self, path: &[String], module: &'a BirModule) {
        if let Some((first, rest)) = path.split_first() {
            let child = self.children.entry(first.clone()).or_default();
            if rest.is_empty() {
                child.module = Some(module);
            } else {
                child.insert(rest, module);
            }
        }
    }
}

struct MultiModuleEmitter<'a> {
    local_roots: &'a HashSet<String>,
    config: &'a CodegenConfig,
    diags: &'a mut DiagnosticBag,
    out: &'a mut String,
    span_map: &'a mut Vec<GeneratedSpan>,
    current_line: &'a mut u32,
}

impl<'a> MultiModuleEmitter<'a> {
    fn emit_mod_node(&mut self, name: &str, node: &ModTreeNode<'_>, depth: usize) {
        let pad = "    ".repeat(depth);
        let inner_pad = "    ".repeat(depth + 1);

        self.out.push('\n');
        *self.current_line += 1;

        self.out.push_str(&pad);
        self.out.push_str("#[allow(dead_code, unused_imports)]\n");
        *self.current_line += 1;

        self.out.push_str(&pad);
        self.out.push_str("pub mod ");
        self.out.push_str(&sanitize_mod_ident(name));
        self.out.push_str(" {\n");
        *self.current_line += 1;

        if let Some(sub_bir) = node.module {
            let mut sub_clone = sub_bir.clone();
            rewrite_module_imports(&mut sub_clone, self.local_roots, false);
            promote_public_type_members(&mut sub_clone);
            // Ensure a library submodule never introduces a conflicting top-level entry `main` if
            // anything expects only the crate root `main`. (Inside `pub mod`, a private `fn main`
            // would still trigger dead-code unless stripped or allowed; keep only non-entry fns.)
            sub_clone.functions.retain(|f| f.name != "main" || f.is_pub);

            let sub_out = crate::emit_rust(&sub_clone, self.config, self.diags);
            let (body, stripped_lines) =
                strip_emitted_prelude(&sub_out.rust_source, &sub_clone.name, self.config);

            // Bring the shared crate runtime prelude into scope without re-emitting it.
            self.out.push_str(&inner_pad);
            self.out.push_str("#[allow(unused_imports)]\n");
            *self.current_line += 1;

            self.out.push_str(&inner_pad);
            if self.config.link_extern_bag_std {
                self.out.push_str("use bag_std::prelude::*;\n");
            } else {
                self.out.push_str("use crate::__bag_rt::*;\n");
            }
            *self.current_line += 1;

            let body_start_line = *self.current_line;
            let col_shift = ((depth + 1) * 4) as u32;

            for line in body.lines() {
                if !line.is_empty() {
                    self.out.push_str(&inner_pad);
                    self.out.push_str(line);
                }
                self.out.push('\n');
                *self.current_line += 1;
            }

            for g in sub_out.span_map {
                if g.rs_line > stripped_lines {
                    self.span_map.push(GeneratedSpan {
                        rs_line: (g.rs_line - stripped_lines) + (body_start_line - 1),
                        rs_col: g.rs_col + col_shift,
                        bag_span: g.bag_span,
                    });
                }
            }
        }

        for (child_name, child_node) in &node.children {
            self.emit_mod_node(child_name, child_node, depth + 1);
        }

        self.out.push_str(&pad);
        self.out.push_str("}\n");
        *self.current_line += 1;
    }
}

/// Emits a combined, warning-free Rust crate from an entry module plus imported local submodules.
pub fn emit_multi_module(
    entry: &BirModule,
    submodules: &[ModuleCodegenUnit<'_>],
    config: &CodegenConfig,
    diags: &mut DiagnosticBag,
) -> CodegenOutput {
    if submodules.is_empty() {
        return crate::emit_rust(entry, config, diags);
    }

    let mut local_roots: HashSet<String> = HashSet::new();
    let mut tree = ModTreeNode::default();
    for unit in submodules {
        if let Some(root) = unit.path.first() {
            local_roots.insert(root.clone());
        }
        tree.insert(&unit.path, unit.module);
    }

    // Rewrite entry-module local imports so root-level `import utils` / `import models.user`
    // do not collide with `pub mod utils` / `pub mod models`, while aliases and `from`-imports
    // emit clean `use crate::...;` paths.
    let mut entry_bir = entry.clone();
    rewrite_module_imports(&mut entry_bir, &local_roots, true);

    let entry_out = crate::emit_rust(&entry_bir, config, diags);

    let mut rust_source =
        String::with_capacity(entry_out.rust_source.len() + submodules.len() * 1024);
    let mut span_map = Vec::with_capacity(entry_out.span_map.len() + submodules.len() * 16);

    // Silence unused-import warnings on `use crate::...;` lines when cross-module calls are
    // emitted using canonical `crate::...` paths.
    rust_source.push_str("#![allow(unused_imports)]\n");
    rust_source.push_str(&entry_out.rust_source);
    if !rust_source.ends_with('\n') {
        rust_source.push('\n');
    }

    for g in entry_out.span_map {
        span_map.push(GeneratedSpan {
            rs_line: g.rs_line + 1,
            rs_col: g.rs_col,
            bag_span: g.bag_span,
        });
    }

    let mut current_line: u32 = rust_source.bytes().filter(|&b| b == b'\n').count() as u32 + 1;

    let mut emitter = MultiModuleEmitter {
        local_roots: &local_roots,
        config,
        diags,
        out: &mut rust_source,
        span_map: &mut span_map,
        current_line: &mut current_line,
    };

    for (name, node) in &tree.children {
        emitter.emit_mod_node(name, node, 0);
    }

    CodegenOutput {
        rust_source,
        span_map,
    }
}

/// Rewrites local `.bag` [`bag_bir::BirImport`] paths for multi-module Rust crates.
fn rewrite_module_imports(module: &mut BirModule, local_roots: &HashSet<String>, is_entry: bool) {
    let mut rewritten = Vec::with_capacity(module.imports.len());
    let mut seen_root_uses: HashSet<String> = HashSet::new();

    for mut imp in std::mem::take(&mut module.imports) {
        let Some(first) = imp.path.first() else {
            continue;
        };
        if !local_roots.contains(first) {
            rewritten.push(imp);
            continue;
        }

        let is_plain_module_import = imp.alias.is_none() && imp.items.is_empty() && !imp.wildcard;
        if is_plain_module_import {
            if is_entry {
                // `pub mod <first>` is already in scope at crate root; emitting `use <first>;`
                // would cause E0255 duplicate definition in rustc.
                continue;
            }
            // Inside a submodule, bind the root local module (`use crate::<first>;`) once.
            if seen_root_uses.insert(first.clone()) {
                imp.path = vec!["crate".to_owned(), first.clone()];
                rewritten.push(imp);
            }
            continue;
        }

        // Aliased module import (`import utils as u`), `from ... import ...`, or wildcard:
        // qualify from `crate::`.
        if imp.path.first().map(String::as_str) != Some("crate") {
            imp.path.insert(0, "crate".to_owned());
        }
        rewritten.push(imp);
    }

    module.imports = rewritten;
}

/// Promotes fields and inherent methods of `pub struct` / `pub enum` declarations in submodules
/// so dependent modules can construct structs, read fields, and call inherent methods cleanly.
fn promote_public_type_members(module: &mut BirModule) {
    let mut pub_method_ids: HashSet<FnId> = HashSet::new();
    let mut pub_type_names: HashSet<String> = HashSet::new();

    for s in &mut module.structs {
        if s.is_pub {
            pub_type_names.insert(s.name.clone());
            for f in &mut s.fields {
                f.is_pub = true;
            }
            for &mid in &s.methods {
                pub_method_ids.insert(mid);
            }
        }
    }

    for e in &mut module.enums {
        if e.is_pub {
            pub_type_names.insert(e.name.clone());
            for &mid in &e.methods {
                pub_method_ids.insert(mid);
            }
        }
    }

    for imp in &module.impls {
        if imp.protocol.is_none() {
            let target_is_pub = match &imp.target_ty {
                BirType::Struct { name, .. } | BirType::Enum { name, .. } => {
                    pub_type_names.contains(name)
                }
                _ => false,
            };
            if target_is_pub {
                for &mid in &imp.methods {
                    pub_method_ids.insert(mid);
                }
            }
        }
    }

    for func in &mut module.functions {
        if pub_method_ids.contains(&func.id) {
            func.is_pub = true;
        }
    }
}

/// Strips the leading module comment + prelude emitted by `emitter::emit_module` and returns
/// `(body_slice, stripped_line_count)`.
fn strip_emitted_prelude<'a>(
    rust_source: &'a str,
    module_name: &str,
    config: &CodegenConfig,
) -> (&'a str, u32) {
    let comment =
        format!("// Generated by Baguette (bag-codegen-rust) for module `{module_name}`\n");
    let header = if config.link_extern_bag_std {
        format!(
            "{comment}extern crate bag_std;\n#[allow(unused_imports)]\nuse bag_std::prelude::*;\n\n"
        )
    } else {
        format!("{comment}{}\n", bag_std::EMBEDDED_PRELUDE)
    };

    if let Some(rest) = rust_source.strip_prefix(&header) {
        let stripped = header.bytes().filter(|&b| b == b'\n').count() as u32;
        return (rest, stripped);
    }

    // Fallback: strip leading comment line if present.
    if let Some(rest) = rust_source.strip_prefix(&comment) {
        return (rest, 1);
    }
    (rust_source, 0)
}

fn sanitize_mod_ident(name: &str) -> String {
    match name {
        "as" | "async" | "await" | "break" | "const" | "continue" | "crate" | "dyn" | "else"
        | "enum" | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop"
        | "match" | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "self" | "Self"
        | "static" | "struct" | "super" | "trait" | "true" | "type" | "unsafe" | "use"
        | "where" | "while" => format!("r#{name}"),
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::builder::*;
    use bag_bir::{
        BirCallee, BirExpr, BirExprKind, BirImport, BirStmt, BirStmtKind, BirType, BorrowMode,
    };
    use bag_span::{FileId, Span};

    #[test]
    fn emits_nested_pub_mods_with_single_prelude_and_crate_imports() {
        // Submodule `models.user`
        let mut user_mb = ModuleBuilder::new("user", FileId(1));
        let user_sid = user_mb.add_struct(
            "User",
            true,
            vec![("name", BirType::Str, false), ("age", BirType::I32, false)],
            vec![bag_bir::DeriveKind::Debug, bag_bir::DeriveKind::Clone],
        );
        let mut greet_fn = user_mb.start_fn("greet", BirType::Str).set_pub(true);
        let _u = greet_fn.add_param(
            "u",
            BirType::Struct {
                id: user_sid,
                name: "User".into(),
                type_args: vec![],
            },
            BorrowMode::SharedRef,
        );
        greet_fn.stmt_return(Some(expr_str("hi")));
        user_mb.push_fn(greet_fn.build());
        let user_bir = user_mb.build();

        // Entry module `main`
        let mut main_mb = ModuleBuilder::new("main", FileId(0));
        let mut main_fn = main_mb.start_fn("main", BirType::Unit);
        main_fn.push_stmt(BirStmt::new(
            BirStmtKind::Expr(BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::External("crate::models::user::greet".into()),
                    type_args: vec![],
                    args: vec![],
                },
                BirType::Str,
                Span::new(FileId(0), 20, 35),
            )),
            Span::new(FileId(0), 20, 35),
        ));
        main_mb.push_fn(main_fn.build());
        let mut main_bir = main_mb.build();
        main_bir.imports.push(BirImport {
            path: vec!["models".into(), "user".into()],
            alias: None,
            items: vec![("User".into(), None), ("greet".into(), None)],
            wildcard: false,
            span: Span::new(FileId(0), 0, 18),
        });

        let units = vec![ModuleCodegenUnit {
            path: vec!["models".into(), "user".into()],
            module: &user_bir,
        }];

        let mut diags = DiagnosticBag::new();
        let cfg = CodegenConfig {
            link_extern_bag_std: true,
            ..CodegenConfig::default()
        };
        let out = emit_multi_module(&main_bir, &units, &cfg, &mut diags);
        assert!(!diags.has_errors());

        // Single `extern crate bag_std;` and single `fn main()`.
        assert_eq!(out.rust_source.matches("extern crate bag_std;").count(), 1);
        assert_eq!(out.rust_source.matches("fn main()").count(), 1);

        // Nested modules and crate-qualified `use`.
        assert!(out.rust_source.contains("pub mod models {"));
        assert!(out.rust_source.contains("pub mod user {"));
        assert!(out
            .rust_source
            .contains("use crate::models::user::{User, greet};"));
        // Promoted pub struct fields for cross-module construction.
        assert!(out.rust_source.contains("pub name: String,"));
        assert!(out.rust_source.contains("pub age: i32,"));
    }

    #[test]
    fn embedded_prelude_is_not_duplicated_across_submodules() {
        let mut sub_mb = ModuleBuilder::new("utils", FileId(1));
        let mut f = sub_mb.start_fn("one", BirType::I32).set_pub(true);
        f.stmt_return(Some(expr_i32(1)));
        sub_mb.push_fn(f.build());
        let sub_bir = sub_mb.build();

        let mut entry_mb = ModuleBuilder::new("main", FileId(0));
        let m = entry_mb.start_fn("main", BirType::Unit);
        entry_mb.push_fn(m.build());
        let entry_bir = entry_mb.build();

        let units = vec![ModuleCodegenUnit {
            path: vec!["utils".into()],
            module: &sub_bir,
        }];

        let mut diags = DiagnosticBag::new();
        let cfg = CodegenConfig {
            link_extern_bag_std: false,
            ..CodegenConfig::default()
        };
        let out = emit_multi_module(&entry_bir, &units, &cfg, &mut diags);
        assert!(!diags.has_errors());
        assert_eq!(out.rust_source.matches("mod __bag_rt {").count(), 1);
        assert!(out.rust_source.contains("use crate::__bag_rt::*;"));
        assert!(out.rust_source.contains("pub mod utils {"));
    }
}
