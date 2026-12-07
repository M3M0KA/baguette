//! Ownership, borrow-mode, mutability, implicit-clone, and minimal smart-pointer inference (Lane D).

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;

/// Configuration for the BIR ownership analysis pass.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnershipConfig {
    /// Promote `implicit-clone` and `implicit-pointer` lints to hard errors.
    pub strict: bool,
}

/// Annotates `module` in place with inferred `mut` locals, parameter `BorrowMode`s, last-use
/// `Move`/`Copy`/`Borrow`, `Clone { implicit: true }`, and minimal `SmartPtrKind` wrappers.
///
/// Phase 0 stub — Lane D replaces this implementation.
pub fn analyze(_module: &mut BirModule, _config: &OwnershipConfig, _diags: &mut DiagnosticBag) {}
