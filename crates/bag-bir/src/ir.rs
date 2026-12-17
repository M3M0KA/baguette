//! Core Baguette IR (BIR) module, declaration, statement, and expression nodes.
//!
//! BIR is designed to serve both the v1 Rust transpiler (`bag-codegen-rust`) and a future direct
//! LLVM / Cranelift backend without modifying any frontend pass.

use bag_span::{FileId, Span};

use crate::types::{
    BirType, BorrowMode, DeriveKind, EnumId, FnId, GenericParam, LocalId, ProtocolId, SmartPtrKind,
    StructId, TraitBound,
};

/// A compiled Baguette module in BIR form.
#[derive(Clone, Debug, PartialEq)]
pub struct BirModule {
    pub name: String,
    pub file: FileId,
    pub imports: Vec<BirImport>,
    pub consts: Vec<BirConst>,
    pub structs: Vec<BirStruct>,
    pub enums: Vec<BirEnum>,
    pub protocols: Vec<BirProtocol>,
    pub impls: Vec<BirImpl>,
    pub functions: Vec<BirFn>,
    pub inline_rust: Vec<(String, Span)>,
}

impl BirModule {
    /// Creates an empty `BirModule`.
    pub fn new(name: impl Into<String>, file: FileId) -> Self {
        Self {
            name: name.into(),
            file,
            imports: Vec::new(),
            consts: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            protocols: Vec::new(),
            impls: Vec::new(),
            functions: Vec::new(),
            inline_rust: Vec::new(),
        }
    }

    /// Looks up a function by [`FnId`].
    pub fn function(&self, id: FnId) -> Option<&BirFn> {
        self.functions.iter().find(|f| f.id == id)
    }

    /// Looks up a struct by [`StructId`].
    pub fn get_struct(&self, id: StructId) -> Option<&BirStruct> {
        self.structs.iter().find(|s| s.id == id)
    }

    /// Looks up an enum by [`EnumId`].
    pub fn get_enum(&self, id: EnumId) -> Option<&BirEnum> {
        self.enums.iter().find(|e| e.id == id)
    }
}

/// Module-level import item lowered to BIR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BirImport {
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub items: Vec<(String, Option<String>)>,
    pub wildcard: bool,
    pub span: Span,
}

/// Module-level constant declaration in BIR (`const PI: f64 = 3.14159`).
#[derive(Clone, Debug, PartialEq)]
pub struct BirConst {
    pub name: String,
    pub is_pub: bool,
    pub ty: BirType,
    pub value: BirExpr,
    pub span: Span,
}

/// Struct declaration in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirStruct {
    pub id: StructId,
    pub name: String,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<BirField>,
    pub derives: Vec<DeriveKind>,
    pub methods: Vec<FnId>,
    pub span: Span,
}

/// Struct or enum-variant field in BIR.
///
/// `ty` holds the final lowered type (including any [`BirType::SmartPtr`] wrapper); `ptr` records
/// the smart pointer kind for fast inspection by ownership/lint passes.
#[derive(Clone, Debug, PartialEq)]
pub struct BirField {
    pub name: String,
    pub ty: BirType,
    pub is_pub: bool,
    pub ptr: SmartPtrKind,
    pub span: Span,
}

/// Algebraic enum declaration in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirEnum {
    pub id: EnumId,
    pub name: String,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<BirVariant>,
    pub derives: Vec<DeriveKind>,
    pub methods: Vec<FnId>,
    pub span: Span,
}

/// One enum variant in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirVariant {
    pub name: String,
    pub fields: Vec<BirField>,
    pub span: Span,
}

/// Protocol (trait) declaration in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirProtocol {
    pub id: ProtocolId,
    pub name: String,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub super_traits: Vec<TraitBound>,
    pub methods: Vec<BirProtocolMethod>,
    pub span: Span,
}

/// Method signature inside a [`BirProtocol`].
#[derive(Clone, Debug, PartialEq)]
pub struct BirProtocolMethod {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub params: Vec<BirParam>,
    pub ret_ty: BirType,
    pub err_ty: Option<BirType>,
    pub default_body: Option<FnId>,
    pub span: Span,
}

/// Inherent or protocol implementation block in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirImpl {
    pub protocol: Option<TraitBound>,
    pub target_ty: BirType,
    pub generics: Vec<GenericParam>,
    pub methods: Vec<FnId>,
    pub span: Span,
}

/// Function parameter with inferred [`BorrowMode`].
#[derive(Clone, Debug, PartialEq)]
pub struct BirParam {
    pub local: LocalId,
    pub name: String,
    pub ty: BirType,
    pub borrow: BorrowMode,
    pub is_self: bool,
    pub span: Span,
}

/// Local variable slot declared within a [`BirFn`], with inferred `is_mut` and [`SmartPtrKind`].
#[derive(Clone, Debug, PartialEq)]
pub struct BirLocal {
    pub id: LocalId,
    pub name: String,
    pub ty: BirType,
    pub is_mut: bool,
    pub ptr: SmartPtrKind,
    pub span: Span,
}

/// Function or method body in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirFn {
    pub id: FnId,
    pub name: String,
    pub is_pub: bool,
    pub is_async: bool,
    pub generics: Vec<GenericParam>,
    pub params: Vec<BirParam>,
    pub ret_ty: BirType,
    /// Present when the function `raises E`; lowers to `Result<ret_ty, err_ty>` in Rust.
    pub err_ty: Option<BirType>,
    pub locals: Vec<BirLocal>,
    pub body: Vec<BirStmt>,
    pub span: Span,
}

impl BirFn {
    /// Looks up a local declaration by [`LocalId`].
    pub fn local(&self, id: LocalId) -> Option<&BirLocal> {
        self.locals.iter().find(|l| l.id == id)
    }

    /// Returns the effective return type (`Result<ret_ty, err_ty>` if `err_ty` is `Some`).
    pub fn effective_ret_ty(&self) -> BirType {
        match &self.err_ty {
            Some(err) => BirType::result(self.ret_ty.clone(), err.clone()),
            None => self.ret_ty.clone(),
        }
    }
}

// ============================================================================
// Statements, places, and patterns
// ============================================================================

/// Assignable memory location.
#[derive(Clone, Debug, PartialEq)]
pub enum BirPlace {
    Local(LocalId),
    Field {
        base: Box<BirPlace>,
        field: String,
    },
    Index {
        base: Box<BirPlace>,
        index: Box<BirExpr>,
    },
    Deref(Box<BirPlace>),
}

/// Match arm in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirMatchArm {
    pub pattern: BirPattern,
    pub guard: Option<BirExpr>,
    pub body: Vec<BirStmt>,
    pub span: Span,
}

/// Pattern in BIR.
#[derive(Clone, Debug, PartialEq)]
pub enum BirPattern {
    Wildcard,
    Bind {
        local: LocalId,
        mode: BorrowMode,
    },
    Literal(BirLit),
    Tuple(Vec<BirPattern>),
    Variant {
        enum_name: String,
        variant: String,
        fields: Vec<(Option<String>, BirPattern)>,
    },
    Struct {
        struct_name: String,
        fields: Vec<(String, BirPattern)>,
    },
    Or(Vec<BirPattern>),
}

/// Statement in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirStmt {
    pub kind: BirStmtKind,
    pub span: Span,
}

impl BirStmt {
    pub fn new(kind: BirStmtKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BirStmtKind {
    /// Initializes a local variable (`let [mut] _id: T = value`).
    Let {
        local: LocalId,
        value: BirExpr,
    },
    /// Assigns to an existing place (`place = value`).
    Assign {
        target: BirPlace,
        value: BirExpr,
    },
    /// Compound assignment (`place op= value`).
    AugAssign {
        target: BirPlace,
        op: BirBinOp,
        value: BirExpr,
    },
    Expr(BirExpr),
    Return(Option<BirExpr>),
    /// Raises an error value (`return Err(expr)` in Rust backend).
    Raise(BirExpr),
    If {
        cond: BirExpr,
        then_body: Vec<BirStmt>,
        else_body: Vec<BirStmt>,
    },
    While {
        cond: BirExpr,
        body: Vec<BirStmt>,
    },
    For {
        binding: LocalId,
        iter: BirExpr,
        by_ref: BorrowMode,
        body: Vec<BirStmt>,
    },
    Match {
        scrutinee: BirExpr,
        arms: Vec<BirMatchArm>,
    },
    Break,
    Continue,
    /// RAII `with` scope.
    WithScope {
        binding: Option<LocalId>,
        resource: BirExpr,
        body: Vec<BirStmt>,
    },
    /// Concurrent `spawn:` task block.
    Spawn {
        body: Vec<BirStmt>,
        captured: Vec<LocalId>,
    },
    /// Explicit `unsafe:` block.
    UnsafeBlock {
        body: Vec<BirStmt>,
    },
    /// Verbatim inline Rust escape hatch (`rust: """..."""`).
    InlineRust {
        code: String,
    },
}

// ============================================================================
// Expressions
// ============================================================================

/// Literal constant value in BIR.
#[derive(Clone, Debug, PartialEq)]
pub enum BirLit {
    Unit,
    Bool(bool),
    Int(i128),
    Uint(u128),
    Float(f64),
    Char(char),
    Str(String),
    None,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BirUnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BirBinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BirBinOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            BirBinOp::Add => "+",
            BirBinOp::Sub => "-",
            BirBinOp::Mul => "*",
            BirBinOp::Div => "/",
            BirBinOp::FloorDiv => "//",
            BirBinOp::Mod => "%",
            BirBinOp::Pow => "**",
            BirBinOp::Eq => "==",
            BirBinOp::Ne => "!=",
            BirBinOp::Lt => "<",
            BirBinOp::Le => "<=",
            BirBinOp::Gt => ">",
            BirBinOp::Ge => ">=",
            BirBinOp::And => "&&",
            BirBinOp::Or => "||",
            BirBinOp::BitAnd => "&",
            BirBinOp::BitOr => "|",
            BirBinOp::BitXor => "^",
            BirBinOp::Shl => "<<",
            BirBinOp::Shr => ">>",
        }
    }
}

/// Target of a [`BirExprKind::Call`].
#[derive(Clone, Debug, PartialEq)]
pub enum BirCallee {
    /// Direct call to a function in the current module.
    Fn(FnId, String),
    /// Built-in compiler/runtime primitive (`print`, `println`, `len`, `range`, etc.).
    Builtin(String),
    /// External module or `bag-std` function (`fs::read`).
    External(String),
    /// Method call on a receiver expression.
    Method {
        receiver: Box<BirExpr>,
        name: String,
    },
    /// Indirect call through a function pointer or closure value.
    Value(Box<BirExpr>),
}

/// Format segment inside [`BirExprKind::Format`] (lowered from f-strings).
#[derive(Clone, Debug, PartialEq)]
pub enum BirFormatPart {
    Literal(String),
    Expr {
        expr: BirExpr,
        spec: Option<String>,
    },
}

/// Typed expression node in BIR.
#[derive(Clone, Debug, PartialEq)]
pub struct BirExpr {
    pub kind: BirExprKind,
    pub ty: BirType,
    pub span: Span,
}

impl BirExpr {
    pub fn new(kind: BirExprKind, ty: BirType, span: Span) -> Self {
        Self { kind, ty, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BirExprKind {
    Lit(BirLit),
    /// Unannotated local reference (before ownership analysis rewrites to `Move`/`Copy`/`Borrow`).
    Local(LocalId),

    // --- Explicit ownership & smart-pointer operations ---
    Move(Box<BirExpr>),
    Copy(Box<BirExpr>),
    Borrow(Box<BirExpr>),
    MutBorrow(Box<BirExpr>),
    Clone {
        expr: Box<BirExpr>,
        /// `true` if inserted automatically by `bag-ownership` (reported by `implicit-clone`).
        implicit: bool,
    },
    WrapPtr {
        kind: SmartPtrKind,
        expr: Box<BirExpr>,
        /// `true` if inserted automatically by `bag-ownership` (reported by `implicit-pointer`).
        implicit: bool,
    },
    UnwrapPtr {
        kind: SmartPtrKind,
        expr: Box<BirExpr>,
        mutable: bool,
    },

    // --- Core operations ---
    Unary {
        op: BirUnaryOp,
        operand: Box<BirExpr>,
    },
    Binary {
        op: BirBinOp,
        lhs: Box<BirExpr>,
        rhs: Box<BirExpr>,
    },
    Cast {
        expr: Box<BirExpr>,
        target_ty: BirType,
    },
    Call {
        callee: BirCallee,
        type_args: Vec<BirType>,
        args: Vec<BirExpr>,
    },
    StructInit {
        struct_id: StructId,
        name: String,
        type_args: Vec<BirType>,
        fields: Vec<(String, BirExpr)>,
    },
    EnumInit {
        enum_id: EnumId,
        enum_name: String,
        variant: String,
        type_args: Vec<BirType>,
        fields: Vec<(Option<String>, BirExpr)>,
    },
    Field {
        base: Box<BirExpr>,
        field: String,
    },
    Index {
        base: Box<BirExpr>,
        index: Box<BirExpr>,
    },
    Tuple(Vec<BirExpr>),
    List(Vec<BirExpr>),
    Dict(Vec<(BirExpr, BirExpr)>),
    Format {
        parts: Vec<BirFormatPart>,
    },
    Some(Box<BirExpr>),
    Ok(Box<BirExpr>),
    Err(Box<BirExpr>),
    /// Fallible error propagation (`?`).
    TryPropagate(Box<BirExpr>),
    /// Asynchronous suspension point (`await expr` -> `(inner).await`).
    Await {
        inner: Box<BirExpr>,
    },
    /// Expression-form raise (`Err(expr)` early return).
    Raise(Box<BirExpr>),
    Range {
        start: Option<Box<BirExpr>>,
        end: Option<Box<BirExpr>>,
        inclusive: bool,
    },
    IfExpr {
        cond: Box<BirExpr>,
        then_expr: Box<BirExpr>,
        else_expr: Box<BirExpr>,
    },
    Block {
        stmts: Vec<BirStmt>,
        tail: Option<Box<BirExpr>>,
    },
    Spawn {
        body: Vec<BirStmt>,
        captured: Vec<LocalId>,
    },
    UnsafeBlock {
        body: Vec<BirStmt>,
        tail: Option<Box<BirExpr>>,
    },
    /// Closure / lambda expression (`|x: i32| -> i32 { ... }` or `move |...| { ... }`).
    Closure {
        params: Vec<(LocalId, String, BirType)>,
        ret_ty: BirType,
        body: Box<BirExpr>,
        is_move: bool,
    },
    /// External module constant or path reference (e.g. `std::math::PI`).
    ExternalPath(String),
    InlineRust {
        code: String,
    },
}
