//! Ergonomic builder helpers for constructing [`BirModule`] and [`BirFn`] instances by hand
//! (in `bag-lower`, `tests/bir-fixtures`, and Lane D/E unit tests).

use bag_span::{FileId, Span};

use crate::ir::{
    BirBinOp, BirCallee, BirEnum, BirExpr, BirExprKind, BirField, BirFn, BirLit, BirLocal,
    BirModule, BirParam, BirStmt, BirStmtKind, BirStruct, BirVariant,
};
use crate::types::{
    BirType, BorrowMode, DeriveKind, EnumId, FnId, GenericParam, LocalId, SmartPtrKind, StructId,
};

/// Builder for a [`BirModule`].
pub struct ModuleBuilder {
    module: BirModule,
}

impl ModuleBuilder {
    pub fn new(name: impl Into<String>, file: FileId) -> Self {
        Self {
            module: BirModule::new(name, file),
        }
    }

    /// Declares a struct and returns its assigned [`StructId`].
    pub fn add_struct(
        &mut self,
        name: impl Into<String>,
        is_pub: bool,
        fields: Vec<(&str, BirType, bool)>,
        derives: Vec<DeriveKind>,
    ) -> StructId {
        let id = StructId(self.module.structs.len() as u32);
        let bir_fields = fields
            .into_iter()
            .map(|(fname, ty, fpub)| {
                let ptr = match &ty {
                    BirType::SmartPtr { kind, .. } => *kind,
                    _ => SmartPtrKind::None,
                };
                BirField {
                    name: fname.to_owned(),
                    ty,
                    is_pub: fpub,
                    ptr,
                    span: Span::dummy(),
                }
            })
            .collect();
        self.module.structs.push(BirStruct {
            id,
            name: name.into(),
            is_pub,
            generics: Vec::new(),
            fields: bir_fields,
            derives,
            methods: Vec::new(),
            span: Span::dummy(),
        });
        id
    }

    /// Declares an enum and returns its assigned [`EnumId`].
    pub fn add_enum(
        &mut self,
        name: impl Into<String>,
        is_pub: bool,
        variants: Vec<(&str, Vec<(&str, BirType)>)>,
        derives: Vec<DeriveKind>,
    ) -> EnumId {
        let id = EnumId(self.module.enums.len() as u32);
        let bir_variants = variants
            .into_iter()
            .map(|(vname, vfields)| BirVariant {
                name: vname.to_owned(),
                fields: vfields
                    .into_iter()
                    .map(|(fnm, ty)| BirField {
                        name: fnm.to_owned(),
                        ty,
                        is_pub: true,
                        ptr: SmartPtrKind::None,
                        span: Span::dummy(),
                    })
                    .collect(),
                span: Span::dummy(),
            })
            .collect();
        self.module.enums.push(BirEnum {
            id,
            name: name.into(),
            is_pub,
            generics: Vec::new(),
            variants: bir_variants,
            derives,
            methods: Vec::new(),
            span: Span::dummy(),
        });
        id
    }

    /// Reserves the next [`FnId`] without pushing yet (useful for recursive calls).
    pub fn next_fn_id(&self) -> FnId {
        FnId(self.module.functions.len() as u32)
    }

    /// Starts building a function with the next available [`FnId`].
    pub fn start_fn(&self, name: impl Into<String>, ret_ty: BirType) -> FnBuilder {
        FnBuilder::new(self.next_fn_id(), name, ret_ty)
    }

    /// Appends a finished [`BirFn`] to the module and returns its [`FnId`].
    pub fn push_fn(&mut self, func: BirFn) -> FnId {
        let id = func.id;
        self.module.functions.push(func);
        id
    }

    /// Finishes building and returns the [`BirModule`].
    pub fn build(self) -> BirModule {
        self.module
    }
}

/// Builder for a [`BirFn`].
pub struct FnBuilder {
    func: BirFn,
}

impl FnBuilder {
    pub fn new(id: FnId, name: impl Into<String>, ret_ty: BirType) -> Self {
        Self {
            func: BirFn {
                id,
                name: name.into(),
                is_pub: false,
                is_async: false,
                generics: Vec::new(),
                params: Vec::new(),
                ret_ty,
                err_ty: None,
                locals: Vec::new(),
                body: Vec::new(),
                span: Span::dummy(),
            },
        }
    }

    pub fn set_pub(mut self, is_pub: bool) -> Self {
        self.func.is_pub = is_pub;
        self
    }

    pub fn set_async(mut self, is_async: bool) -> Self {
        self.func.is_async = is_async;
        self
    }

    pub fn set_raises(mut self, err_ty: BirType) -> Self {
        self.func.err_ty = Some(err_ty);
        self
    }

    pub fn add_generic(&mut self, param: GenericParam) {
        self.func.generics.push(param);
    }

    /// Adds a parameter and its backing [`BirLocal`], returning its [`LocalId`].
    pub fn add_param(
        &mut self,
        name: impl Into<String>,
        ty: BirType,
        borrow: BorrowMode,
    ) -> LocalId {
        let name = name.into();
        let id = LocalId(self.func.locals.len() as u32);
        self.func.locals.push(BirLocal {
            id,
            name: name.clone(),
            ty: ty.clone(),
            is_mut: borrow == BorrowMode::MutRef,
            ptr: SmartPtrKind::None,
            span: Span::dummy(),
        });
        self.func.params.push(BirParam {
            local: id,
            name,
            ty,
            borrow,
            is_self: false,
            span: Span::dummy(),
        });
        id
    }

    /// Adds a local variable slot and returns its [`LocalId`].
    pub fn add_local(&mut self, name: impl Into<String>, ty: BirType, is_mut: bool) -> LocalId {
        let id = LocalId(self.func.locals.len() as u32);
        let ptr = match &ty {
            BirType::SmartPtr { kind, .. } => *kind,
            _ => SmartPtrKind::None,
        };
        self.func.locals.push(BirLocal {
            id,
            name: name.into(),
            ty,
            is_mut,
            ptr,
            span: Span::dummy(),
        });
        id
    }

    pub fn push_stmt(&mut self, stmt: BirStmt) {
        self.func.body.push(stmt);
    }

    pub fn stmt_let(&mut self, local: LocalId, value: BirExpr) {
        self.push_stmt(BirStmt::new(
            BirStmtKind::Let { local, value },
            Span::dummy(),
        ));
    }

    pub fn stmt_expr(&mut self, expr: BirExpr) {
        self.push_stmt(BirStmt::new(BirStmtKind::Expr(expr), Span::dummy()));
    }

    pub fn stmt_return(&mut self, expr: Option<BirExpr>) {
        self.push_stmt(BirStmt::new(BirStmtKind::Return(expr), Span::dummy()));
    }

    pub fn stmt_if(&mut self, cond: BirExpr, then_body: Vec<BirStmt>, else_body: Vec<BirStmt>) {
        self.push_stmt(BirStmt::new(
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            },
            Span::dummy(),
        ));
    }

    pub fn build(self) -> BirFn {
        self.func
    }
}

// --- Concise expression constructors ---

pub fn expr_i32(v: i32) -> BirExpr {
    BirExpr::new(
        BirExprKind::Lit(BirLit::Int(v as i128)),
        BirType::I32,
        Span::dummy(),
    )
}

pub fn expr_bool(v: bool) -> BirExpr {
    BirExpr::new(
        BirExprKind::Lit(BirLit::Bool(v)),
        BirType::Bool,
        Span::dummy(),
    )
}

pub fn expr_str(s: impl Into<String>) -> BirExpr {
    BirExpr::new(
        BirExprKind::Lit(BirLit::Str(s.into())),
        BirType::Str,
        Span::dummy(),
    )
}

pub fn expr_local(id: LocalId, ty: BirType) -> BirExpr {
    BirExpr::new(BirExprKind::Local(id), ty, Span::dummy())
}

pub fn expr_copy(inner: BirExpr) -> BirExpr {
    let ty = inner.ty.clone();
    BirExpr::new(BirExprKind::Copy(Box::new(inner)), ty, Span::dummy())
}

pub fn expr_move(inner: BirExpr) -> BirExpr {
    let ty = inner.ty.clone();
    BirExpr::new(BirExprKind::Move(Box::new(inner)), ty, Span::dummy())
}

pub fn expr_borrow(inner: BirExpr) -> BirExpr {
    let ty = BirType::borrowed(BorrowMode::SharedRef, inner.ty.clone());
    BirExpr::new(BirExprKind::Borrow(Box::new(inner)), ty, Span::dummy())
}

pub fn expr_binary(op: BirBinOp, lhs: BirExpr, rhs: BirExpr, ty: BirType) -> BirExpr {
    BirExpr::new(
        BirExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        ty,
        Span::dummy(),
    )
}

pub fn expr_call_fn(
    fn_id: FnId,
    name: impl Into<String>,
    args: Vec<BirExpr>,
    ret_ty: BirType,
) -> BirExpr {
    BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Fn(fn_id, name.into()),
            type_args: Vec::new(),
            args,
        },
        ret_ty,
        Span::dummy(),
    )
}

pub fn expr_call_builtin(name: impl Into<String>, args: Vec<BirExpr>, ret_ty: BirType) -> BirExpr {
    BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Builtin(name.into()),
            type_args: Vec::new(),
            args,
        },
        ret_ty,
        Span::dummy(),
    )
}

pub fn expr_await(inner: BirExpr, output_ty: BirType) -> BirExpr {
    BirExpr::new(
        BirExprKind::Await {
            inner: Box::new(inner),
        },
        output_ty,
        Span::dummy(),
    )
}
