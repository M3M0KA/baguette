//! Baguette direct LLVM IR backend (`bag-codegen-llvm`).

use std::path::PathBuf;

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;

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

/// Emits LLVM IR text from a verified [`BirModule`].
pub fn emit_llvm_ir(module: &BirModule, opts: &LlvmCodegenOptions) -> LlvmCodegenOutput {
    let _ = (module, opts);
    LlvmCodegenOutput {
        ir: String::new(),
        diagnostics: DiagnosticBag::new(),
    }
}

/// Validates generated LLVM IR text for basic structural well-formedness.
pub fn verify_llvm_ir(ir: &str) -> Result<(), Vec<String>> {
    let _ = ir;
    Ok(())
}

/// Discovers available native LLVM toolchain binaries (`opt`, `llc`, `clang`) on `PATH`.
pub fn discover_llvm_tools() -> NativeToolPaths {
    NativeToolPaths::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::builder::ModuleBuilder;
    use bag_span::FileId;

    #[test]
    fn stub_llvm_backend_signatures_compile() {
        let module = ModuleBuilder::new("demo", FileId(0)).build();
        let opts = LlvmCodegenOptions::default();
        let out = emit_llvm_ir(&module, &opts);
        assert!(!out.diagnostics.has_errors());
        assert!(verify_llvm_ir(&out.ir).is_ok());
        let _tools = discover_llvm_tools();
    }
}
