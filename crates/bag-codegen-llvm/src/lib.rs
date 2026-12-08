//! Baguette direct LLVM 18+ IR backend (`bag-codegen-llvm`).
//!
//! Lowers a verified [`BirModule`] directly into self-contained, mem2reg-ready textual SSA
//! LLVM IR (`.ll`) with zero external dependencies, a strict built-in structural IR verifier,
//! and optional native compilation via `opt` + `clang` when installed on the host.

mod emitter;
mod toolchain;
mod types;
mod verifier;

use std::path::PathBuf;

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;

pub use toolchain::{
    collect_linux_llvm_dirs, compile_ir_to_native, discover_llvm_tools, discover_llvm_tools_with,
    fallback_llvm_dirs, NativeCompileError, NativeCompileOutput,
};
pub use types::{datalayout_for_triple, default_target_triple};
pub use verifier::verify_llvm_ir;

/// Configuration options for LLVM IR emission.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LlvmCodegenOptions {
    /// Optional target triple override (e.g. `"x86_64-pc-windows-msvc"`).
    pub target_triple: Option<String>,
    /// Optimization level (`0`..=`3`).
    pub opt_level: u8,
    /// Emit BIR provenance comments inside generated LLVM IR.
    pub emit_comments: bool,
}

/// Output produced by [`emit_llvm_ir`].
#[derive(Clone, Debug)]
pub struct LlvmCodegenOutput {
    pub ir: String,
    pub diagnostics: DiagnosticBag,
}

/// Discovered native LLVM toolchain binaries on the host system.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeToolPaths {
    pub opt: Option<PathBuf>,
    pub llc: Option<PathBuf>,
    pub clang: Option<PathBuf>,
}

/// Emits self-contained textual LLVM 18+ IR from a verified [`BirModule`].
pub fn emit_llvm_ir(module: &BirModule, opts: &LlvmCodegenOptions) -> LlvmCodegenOutput {
    emitter::emit_module(module, opts)
}
