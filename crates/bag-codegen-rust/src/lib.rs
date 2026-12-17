//! Rust code generator consuming BIR (Lane E).
//!
//! Writes emitted Rust directly into a pre-sized `String` buffer without a `syn`/`quote`
//! round-trip and records generated-line to `.bag` [`Span`] mappings for `bag-diagmap`.

mod emitter;
pub mod multi_module;

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;
use bag_span::Span;

/// Async runtime target for `async def main()` code generation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum AsyncRuntime {
    /// Built-in zero-dependency executor (`bag_std::async_rt::block_on`).
    #[default]
    Builtin,
    /// Tokio runtime (`#[tokio::main] async fn main()`).
    Tokio,
}

/// Configuration for Rust code emission.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CodegenConfig {
    /// Emit `// @bag:file:start:end` source mapping comments.
    pub emit_line_directives: bool,
    /// Pretty-format generated Rust (optional `--pretty` flag).
    pub pretty: bool,
    /// Link against an externally compiled `libbag_std.rlib` (`extern crate bag_std; use bag_std::prelude::*;`)
    /// instead of inlining `bag_std::EMBEDDED_PRELUDE`.
    pub link_extern_bag_std: bool,
    /// Async runtime used to drive `async def main()`.
    pub async_runtime: AsyncRuntime,
}

/// Alias for [`CodegenConfig`].
pub type CodegenOptions = CodegenConfig;

/// Mapping from a 1-indexed generated Rust `(line, col)` to its original `.bag` [`Span`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GeneratedSpan {
    pub rs_line: u32,
    pub rs_col: u32,
    pub bag_span: Span,
}

/// Output of Rust code generation.
#[derive(Clone, Debug, Default)]
pub struct CodegenOutput {
    pub rust_source: String,
    pub span_map: Vec<GeneratedSpan>,
}

/// Emits standalone, warning-free Rust source code for `module`.
pub fn emit_rust(
    module: &BirModule,
    config: &CodegenConfig,
    diags: &mut DiagnosticBag,
) -> CodegenOutput {
    emitter::emit_module(module, config, diags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::builder::*;
    use bag_bir::{
        BirBinOp, BirExpr, BirExprKind, BirImpl, BirLocal, BirParam, BirPlace, BirProtocol,
        BirProtocolMethod, BirStmt, BirStmtKind, BirType, BorrowMode, DeriveKind, LocalId,
        ProtocolId, SmartPtrKind, TraitBound,
    };
    use bag_span::{FileId, Span};

    #[test]
    fn emits_protocol_and_trait_impl_without_pub_on_impl_methods() {
        let mut mb = ModuleBuilder::new("proto_demo", FileId(0));
        let dog_id = mb.add_struct("Dog", true, vec![], vec![DeriveKind::Debug]);
        let dog_ty = BirType::Struct {
            id: dog_id,
            name: "Dog".into(),
            type_args: Vec::new(),
        };

        let mut speak_fn = mb.start_fn("speak", BirType::Str).set_pub(true).build();
        speak_fn.locals.push(BirLocal {
            id: LocalId(0),
            name: "self".into(),
            ty: dog_ty.clone(),
            is_mut: false,
            ptr: SmartPtrKind::None,
            span: Span::dummy(),
        });
        speak_fn.params.push(BirParam {
            local: LocalId(0),
            name: "self".into(),
            ty: dog_ty.clone(),
            borrow: BorrowMode::SharedRef,
            is_self: true,
            span: Span::dummy(),
        });
        speak_fn.body.push(BirStmt::new(
            BirStmtKind::Return(Some(expr_str("woof"))),
            Span::new(FileId(0), 10, 25),
        ));
        let speak_id = mb.push_fn(speak_fn);

        let mut module = mb.build();
        module.protocols.push(BirProtocol {
            id: ProtocolId(0),
            name: "Greeter".into(),
            is_pub: true,
            generics: Vec::new(),
            super_traits: Vec::new(),
            methods: vec![BirProtocolMethod {
                name: "speak".into(),
                generics: Vec::new(),
                params: vec![BirParam {
                    local: LocalId(0),
                    name: "self".into(),
                    ty: BirType::Opaque("Self".into()),
                    borrow: BorrowMode::SharedRef,
                    is_self: true,
                    span: Span::dummy(),
                }],
                ret_ty: BirType::Str,
                err_ty: None,
                default_body: None,
                span: Span::dummy(),
            }],
            span: Span::dummy(),
        });
        module.impls.push(BirImpl {
            protocol: Some(TraitBound::simple("Greeter")),
            target_ty: dog_ty,
            generics: Vec::new(),
            methods: vec![speak_id],
            span: Span::dummy(),
        });

        let mut diags = DiagnosticBag::new();
        let out = emit_rust(&module, &CodegenConfig::default(), &mut diags);
        assert!(!diags.has_errors());
        assert!(out.rust_source.contains("pub trait Greeter {"));
        assert!(out.rust_source.contains("impl Greeter for Dog {"));
        // Trait impl method must NOT have `pub fn` and must NOT be emitted twice.
        assert_eq!(
            out.rust_source.matches("fn speak(&self) -> String").count(),
            2
        ); // 1 in trait + 1 in impl
        assert!(!out.rust_source.contains("pub fn speak("));
        assert_eq!(out.span_map.len(), 1);
        assert_eq!(out.span_map[0].bag_span, Span::new(FileId(0), 10, 25));
    }

    #[test]
    fn emits_smart_pointers_while_unsafe_and_inline_rust() {
        let mut mb = ModuleBuilder::new("ptrs", FileId(0));
        let mut f = mb.start_fn("demo", BirType::Unit).set_pub(true);
        let rc = f.add_local(
            "rc",
            BirType::smart_ptr(SmartPtrKind::RcRefCell, BirType::I32),
            false,
        );
        f.stmt_let(
            rc,
            BirExpr::new(
                BirExprKind::WrapPtr {
                    kind: SmartPtrKind::RcRefCell,
                    expr: Box::new(expr_i32(1)),
                    implicit: true,
                },
                BirType::smart_ptr(SmartPtrKind::RcRefCell, BirType::I32),
                Span::dummy(),
            ),
        );
        let rw = f.add_local(
            "rw",
            BirType::smart_ptr(SmartPtrKind::ArcRwLock, BirType::I32),
            false,
        );
        f.stmt_let(
            rw,
            BirExpr::new(
                BirExprKind::WrapPtr {
                    kind: SmartPtrKind::ArcRwLock,
                    expr: Box::new(expr_i32(2)),
                    implicit: true,
                },
                BirType::smart_ptr(SmartPtrKind::ArcRwLock, BirType::I32),
                Span::dummy(),
            ),
        );
        f.push_stmt(BirStmt::new(
            BirStmtKind::Assign {
                target: BirPlace::Deref(Box::new(BirPlace::Local(rc))),
                value: expr_i32(5),
            },
            Span::dummy(),
        ));
        f.push_stmt(BirStmt::new(
            BirStmtKind::While {
                cond: expr_binary(BirBinOp::Lt, expr_i32(0), expr_i32(0), BirType::Bool),
                body: vec![BirStmt::new(BirStmtKind::Break, Span::dummy())],
            },
            Span::dummy(),
        ));
        f.push_stmt(BirStmt::new(
            BirStmtKind::UnsafeBlock {
                body: vec![BirStmt::new(
                    BirStmtKind::InlineRust {
                        code: "let _ = 0;".into(),
                    },
                    Span::dummy(),
                )],
            },
            Span::dummy(),
        ));
        mb.push_fn(f.build());

        let mut diags = DiagnosticBag::new();
        let out = emit_rust(&mb.build(), &CodegenConfig::default(), &mut diags);
        assert!(out.rust_source.contains("Rc::new(RefCell::new(1))"));
        assert!(out.rust_source.contains("Arc::new(RwLock::new(2))"));
        assert!(out.rust_source.contains("*rc.borrow_mut() = 5;"));
        assert!(out.rust_source.contains("while 0 < 0 {"));
        assert!(out.rust_source.contains("unsafe {"));
        assert!(out.rust_source.contains("let _ = 0;"));
    }

    #[test]
    fn emits_collection_len_method_as_bag_len_and_result_block_as_iife() {
        use bag_bir::{BirCallee, BirLit};

        let mut mb = ModuleBuilder::new("len_and_try", FileId(0));
        let mut f = mb.start_fn("check", BirType::I32).set_pub(true);
        let s = f.add_param("s", BirType::Str, BorrowMode::SharedRef);
        let n = f.add_local("n", BirType::I32, false);
        f.stmt_let(
            n,
            BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(expr_local(
                            s,
                            BirType::borrowed(BorrowMode::SharedRef, BirType::Str),
                        )),
                        name: "len".into(),
                    },
                    type_args: Vec::new(),
                    args: Vec::new(),
                },
                BirType::I32,
                Span::dummy(),
            ),
        );
        let res_ty = BirType::result(BirType::Unit, BirType::I32);
        let blk = BirExpr::new(
            BirExprKind::Block {
                stmts: vec![BirStmt::new(BirStmtKind::Raise(expr_i32(7)), Span::dummy())],
                tail: Some(Box::new(BirExpr::new(
                    BirExprKind::Ok(Box::new(BirExpr::new(
                        BirExprKind::Lit(BirLit::Unit),
                        BirType::Unit,
                        Span::dummy(),
                    ))),
                    res_ty.clone(),
                    Span::dummy(),
                ))),
            },
            res_ty,
            Span::dummy(),
        );
        f.stmt_expr(blk);
        f.stmt_return(Some(expr_copy(expr_local(n, BirType::I32))));
        mb.push_fn(f.build());

        let mut diags = DiagnosticBag::new();
        let out = emit_rust(&mb.build(), &CodegenConfig::default(), &mut diags);
        assert!(!diags.has_errors());
        assert!(out.rust_source.contains("let n: i32 = bag_len(&s);"));
        assert!(out.rust_source.contains("(|| -> Result<(), i32> {"));
        assert!(out.rust_source.contains("return Result::Err(7);"));
        assert!(out.rust_source.contains("Result::Ok(())"));
    }

    #[test]
    fn emits_async_fn_await_and_builtin_vs_tokio_main() {
        use bag_bir::BirCallee;

        let mut mb = ModuleBuilder::new("async_demo", FileId(0));

        // pub async def helper(x: i32) -> i32 { return x; }
        let mut h = mb
            .start_fn("helper", BirType::I32)
            .set_pub(true)
            .set_async(true);
        let x = h.add_param("x", BirType::I32, BorrowMode::Owned);
        h.stmt_return(Some(expr_copy(expr_local(x, BirType::I32))));
        let helper_id = mb.push_fn(h.build());

        // async def main() { let v = await helper(42); }
        let mut m = mb.start_fn("main", BirType::Unit).set_async(true);
        let v = m.add_local("v", BirType::I32, false);
        let call = BirExpr::new(
            BirExprKind::Call {
                callee: BirCallee::Fn(helper_id, "helper".into()),
                type_args: vec![],
                args: vec![expr_i32(42)],
            },
            BirType::future(BirType::I32),
            Span::dummy(),
        );
        m.stmt_let(v, expr_await(call, BirType::I32));
        mb.push_fn(m.build());

        let module = mb.build();

        // 1. Default Builtin runtime
        let mut diags = DiagnosticBag::new();
        let builtin_cfg = CodegenConfig {
            link_extern_bag_std: true,
            async_runtime: AsyncRuntime::Builtin,
            ..CodegenConfig::default()
        };
        let out_builtin = emit_rust(&module, &builtin_cfg, &mut diags);
        assert!(!diags.has_errors());
        assert!(out_builtin
            .rust_source
            .contains("pub async fn helper(x: i32) -> i32"));
        assert!(out_builtin.rust_source.contains("(helper(42)).await"));
        assert!(out_builtin.rust_source.contains("fn main() {"));
        assert!(out_builtin
            .rust_source
            .contains("bag_std::async_rt::block_on(async move {"));
        assert!(!out_builtin.rust_source.contains("#[tokio::main]"));

        // 2. Tokio runtime
        let tokio_cfg = CodegenConfig {
            link_extern_bag_std: true,
            async_runtime: AsyncRuntime::Tokio,
            ..CodegenConfig::default()
        };
        let out_tokio = emit_rust(&module, &tokio_cfg, &mut diags);
        assert!(!diags.has_errors());
        assert!(out_tokio.rust_source.contains("#[tokio::main]"));
        assert!(out_tokio.rust_source.contains("async fn main() {"));
        assert!(!out_tokio
            .rust_source
            .contains("bag_std::async_rt::block_on"));
    }
}
