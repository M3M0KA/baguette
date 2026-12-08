//! Multi-module Rust code generation hooks for Lane 7 (`modules`).
//!
//! Phase M6-0 freezes this module path and stub data structures so Lane 7 can emit multi-file
//! `mod <name> { ... }` / submodule Rust outputs without editing `emitter.rs`.

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;

use crate::{CodegenConfig, CodegenOutput};

/// Input unit for multi-module Rust emission (a module path plus its lowered BIR).
#[derive(Clone, Debug)]
pub struct ModuleCodegenUnit<'a> {
    pub path: Vec<String>,
    pub module: &'a BirModule,
}

/// Emits a combined Rust crate from an entry module plus imported local submodules (Lane 7 hook).
pub fn emit_multi_module(
    entry: &BirModule,
    _submodules: &[ModuleCodegenUnit<'_>],
    config: &CodegenConfig,
    diags: &mut DiagnosticBag,
) -> CodegenOutput {
    crate::emit_rust(entry, config, diags)
}
