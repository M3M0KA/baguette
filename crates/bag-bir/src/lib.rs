//! Baguette Intermediate Representation (BIR) — typed, ownership-annotated mid-level IR.
//!
//! All compiler backends (`bag-codegen-rust` in v1, and future `bag-codegen-llvm` / Cranelift)
//! consume [`BirModule`] exclusively.

pub mod bagi;
pub mod builder;
pub mod ir;
pub mod pretty;
pub mod types;

pub use bagi::{BagiEnum, BagiFn, BagiInterface, BagiProtocol, BagiStruct};
pub use ir::*;
pub use pretty::{format_expr, format_generics, format_type, pretty_print};
pub use types::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::*;
    use bag_span::{FileId, Span};

    #[test]
    fn default_int_is_i32_and_smart_ptrs_format_cleanly() {
        assert_eq!(BirType::int(), BirType::I32);
        assert!(BirType::I32.is_copy_primitive());
        assert!(!BirType::Str.is_copy_primitive());

        let boxed = BirType::smart_ptr(SmartPtrKind::Box, BirType::I32);
        assert_eq!(format_type(&boxed), "Box<i32>");
        let shared_mut = BirType::smart_ptr(SmartPtrKind::ArcMutex, BirType::Str);
        assert_eq!(format_type(&shared_mut), "Arc<Mutex<str>>");
        let rc_cell = BirType::smart_ptr(SmartPtrKind::RcRefCell, BirType::Bool);
        assert_eq!(format_type(&rc_cell), "Rc<RefCell<bool>>");
    }

    #[test]
    fn builds_and_pretty_prints_module_and_bagi() {
        let mut mb = ModuleBuilder::new("demo", FileId(0));
        let mut f = mb.start_fn("add", BirType::I32).set_pub(true);
        let t_id = TypeParamId(0);
        f.add_generic(GenericParam {
            id: t_id,
            name: "T".into(),
            bounds: vec![TraitBound::simple("Add")],
        });
        let t_ty = BirType::TypeParam {
            id: t_id,
            name: "T".into(),
        };
        let a = f.add_param("a", t_ty.clone(), BorrowMode::Owned);
        let b = f.add_param("b", t_ty.clone(), BorrowMode::Owned);
        let mut built = f.build();
        built.ret_ty = t_ty.clone();
        built.body.push(BirStmt::new(
            BirStmtKind::Return(Some(expr_binary(
                BirBinOp::Add,
                expr_move(expr_local(a, t_ty.clone())),
                expr_move(expr_local(b, t_ty.clone())),
                t_ty,
            ))),
            Span::dummy(),
        ));
        mb.push_fn(built);

        let module = mb.build();
        let printed = pretty_print(&module);
        assert!(printed.contains("pub fn add[T: Add](_0/a: T, _1/b: T) -> T"));
        assert!(printed.contains("return (move(_0) + move(_1));"));

        let bagi = BagiInterface::from_module(&module);
        let bagi_text = bagi.to_string();
        assert!(bagi_text.contains("pub def add[T: Add](a: T, b: T) -> T"));
    }

    #[test]
    fn ownership_annotations_print_deterministically() {
        let local = expr_local(LocalId(0), BirType::Str);
        let cloned = BirExpr::new(
            BirExprKind::Clone {
                expr: Box::new(local.clone()),
                implicit: true,
            },
            BirType::Str,
            Span::dummy(),
        );
        assert_eq!(format_expr(&cloned), "implicit_clone(_0)");

        let wrapped = BirExpr::new(
            BirExprKind::WrapPtr {
                kind: SmartPtrKind::Box,
                expr: Box::new(local),
                implicit: true,
            },
            BirType::smart_ptr(SmartPtrKind::Box, BirType::Str),
            Span::dummy(),
        );
        assert_eq!(format_expr(&wrapped), "implicit_wrap<Box>(_0)");
    }
}
