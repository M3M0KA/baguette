//! Declarative standard-library registry contract crate for Baguette (Phase M6-0).
//!
//! All compiler passes (`bag-resolve`, `bag-types`, `bag-lower`, `bag-ownership`,
//! `bag-codegen-rust`) consult [`StdRegistry::global()`] so library domains can add modules,
//! types, methods, functions, and constants in isolated domain files without editing the compiler.

pub mod async_rt;
pub mod collections;
pub mod core;
pub mod data;
pub mod dataframe;
pub mod http;
pub mod ndarray;
pub mod os_fs;
pub mod parallel;
pub mod sync_net;
pub mod text_util;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use bag_bir::{BirType, BorrowMode};

/// Specification of a single parameter in a stdlib function or method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdParamSpec {
    pub name: String,
    pub ty: BirType,
    pub mode: BorrowMode,
    /// When `true` on a closure parameter (e.g. `http.Server` route handlers requiring `'static`),
    /// `bag-lower` emits a `move` closure and `bag-ownership` auto-clones any captured outer
    /// locals that remain live after the call.
    pub is_static_closure: bool,
}

impl StdParamSpec {
    pub fn owned(name: impl Into<String>, ty: BirType) -> Self {
        Self {
            name: name.into(),
            ty,
            mode: BorrowMode::Owned,
            is_static_closure: false,
        }
    }

    pub fn shared(name: impl Into<String>, ty: BirType) -> Self {
        Self {
            name: name.into(),
            ty,
            mode: BorrowMode::SharedRef,
            is_static_closure: false,
        }
    }

    pub fn mutable(name: impl Into<String>, ty: BirType) -> Self {
        Self {
            name: name.into(),
            ty,
            mode: BorrowMode::MutRef,
            is_static_closure: false,
        }
    }

    /// Declares an owned `'static` closure parameter (sets `is_static_closure = true`).
    pub fn static_fn(name: impl Into<String>, ty: BirType) -> Self {
        Self {
            name: name.into(),
            ty,
            mode: BorrowMode::Owned,
            is_static_closure: true,
        }
    }
}

/// Specification of a field exposed on a stdlib type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdFieldSpec {
    pub name: String,
    pub ty: BirType,
}

impl StdFieldSpec {
    pub fn new(name: impl Into<String>, ty: BirType) -> Self {
        Self {
            name: name.into(),
            ty,
        }
    }
}

/// Specification of an instance method or static constructor/method on a stdlib type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdMethodSpec {
    /// Method name written in Baguette source (`to_lower`, `new`, `join`, etc.).
    pub name: String,
    /// Rust method name (e.g. `"to_lowercase"`) or full helper function path containing `"::"`
    /// (e.g. `"bag_std::collections::str_lines"`), which codegen dispatches in UFCS/helper form.
    pub rust_name: String,
    /// Borrow mode of `self` (ignored for static methods).
    pub receiver_mode: BorrowMode,
    pub type_params: Vec<String>,
    pub params: Vec<StdParamSpec>,
    pub ret_ty: BirType,
    pub err_ty: Option<BirType>,
}

/// Specification of a free function in a `std.<module>` namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdFnSpec {
    pub name: String,
    /// Rust path relative to `bag_std` or absolute (e.g. `"bag_std::fs::read"`).
    pub rust_path: String,
    pub type_params: Vec<String>,
    pub params: Vec<StdParamSpec>,
    pub ret_ty: BirType,
    pub err_ty: Option<BirType>,
}

/// Specification of a constant in a `std.<module>` namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdConstSpec {
    pub name: String,
    /// Rust path to the constant (e.g. `"bag_std::prelude::math::PI"`).
    pub rust_path: String,
    pub ty: BirType,
}

/// Operator kinds supported for declarative stdlib operator overloading (M7-0).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StdOpKind {
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Index,
}

/// Declarative specification of a binary, unary, or index operator on a stdlib type.
///
/// Argument passing convention (always in source-expression order):
/// - Binary forward (`reverse == false`): `Self op rhs_ty` invokes `rust_fn(lhs: Self, rhs: rhs_ty)`
///   with borrow modes `(lhs_mode, rhs_mode)`.
/// - Binary reverse (`reverse == true`): `rhs_ty op Self` invokes `rust_fn(lhs: rhs_ty, rhs: Self)`
///   with borrow modes `(lhs_mode, rhs_mode)` (so `2.0 - arr` passes `(2.0, &arr)` cleanly!).
/// - Unary (`StdOpKind::Neg`, `rhs_ty == None`): `-Self` invokes `rust_fn(operand: Self)` with
///   borrow mode `lhs_mode`.
/// - Index (`StdOpKind::Index`): `Self[rhs_ty]` invokes `rust_fn(base: Self, index: rhs_ty)` with
///   borrow modes `(lhs_mode, rhs_mode)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdOpSpec {
    pub op: StdOpKind,
    pub rhs_ty: Option<BirType>,
    pub ret_ty: BirType,
    /// Rust function path relative to `bag_std::` (e.g. `"ndarray::add"`) or fully qualified
    /// (e.g. `"bag_std::ndarray::add"`). Normalized via [`canonical_op_rust_path`].
    pub rust_fn: &'static str,
    pub lhs_mode: BorrowMode,
    pub rhs_mode: BorrowMode,
    /// When `true`, matches `rhs_ty op Self` (e.g. `2.0 * arr` in addition to `arr * 2.0`).
    pub reverse: bool,
}

/// Normalizes a [`StdOpSpec::rust_fn`] path into a canonical `bag_std::...` Rust path.
pub fn canonical_op_rust_path(rust_fn: &str) -> String {
    if rust_fn.starts_with("bag_std::")
        || rust_fn.starts_with("::")
        || rust_fn.starts_with("std::")
    {
        rust_fn.to_owned()
    } else {
        format!("bag_std::{rust_fn}")
    }
}

/// Specification of a type exported by a `std.<module>` namespace (or builtin extension methods).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdTypeSpec {
    pub name: String,
    /// Rust path to the type (e.g. `"bag_std::errors::IoError"`, `"bag_std::collections::BagSet"`).
    pub rust_path: String,
    pub type_params: Vec<String>,
    pub is_copy: bool,
    pub is_clone: bool,
    pub is_debug: bool,
    pub is_send: bool,
    /// Element type yielded when iterating with `for x in value:` (may reference `type_params`).
    pub iter_elem: Option<BirType>,
    /// Element type accepted by `x in value` / `x not in value` (defaults to `iter_elem` if `None`).
    pub contains_elem: Option<BirType>,
    /// Output type when this type is awaited via `await value` (e.g. `Task[T]` -> `Some(T)`).
    pub future_output: Option<BirType>,
    /// Declarative operator overloads (`+`, `-`, `*`, `/`, unary `-`, `a[i]`).
    pub ops: Vec<StdOpSpec>,
    pub methods: Vec<StdMethodSpec>,
    pub static_methods: Vec<StdMethodSpec>,
    pub fields: Vec<StdFieldSpec>,
}

impl StdTypeSpec {
    /// Creates a `StdTypeSpec` with standard defaults (`is_copy: false`, `is_clone: true`,
    /// `is_debug: true`, `is_send: true`, non-iterable, non-awaitable, no operator overloads).
    pub fn new(name: impl Into<String>, rust_path: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            rust_path: rust_path.into(),
            type_params: Vec::new(),
            is_copy: false,
            is_clone: true,
            is_debug: true,
            is_send: true,
            iter_elem: None,
            contains_elem: None,
            future_output: None,
            ops: Vec::new(),
            methods: Vec::new(),
            static_methods: Vec::new(),
            fields: Vec::new(),
        }
    }
}

/// Specification of a standard-library module (`std.<name>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdModuleSpec {
    /// Module name without the `std.` prefix (e.g. `"math"`, `"fs"`, `"path"`, `"json"`).
    pub name: String,
    /// Rust module path in `bag_std` (e.g. `"bag_std::prelude::math"`, `"bag_std::fs"`).
    pub rust_module: String,
    pub types: Vec<StdTypeSpec>,
    pub functions: Vec<StdFnSpec>,
    pub consts: Vec<StdConstSpec>,
}

/// Helper to construct a generic type parameter (`T`, `U`, ...).
pub fn ty_param(id: u32, name: impl Into<String>) -> BirType {
    BirType::type_param(id, name)
}

/// Helper to construct a named stdlib type (`Path`, `Set[T]`, `IoError`, ...).
pub fn ty_named(name: impl Into<String>, type_args: Vec<BirType>) -> BirType {
    BirType::named(name, type_args)
}

/// Helper to construct a function / closure parameter type (`(A, B) -> R`).
pub fn ty_fn(params: Vec<BirType>, ret: BirType) -> BirType {
    BirType::fn_ptr(params, ret)
}

/// Helper to construct a standard error [`StdTypeSpec`] with `message: str`, `new(message: str)`,
/// and `to_string(self) -> str`.
pub fn error_type_spec(name: &str) -> StdTypeSpec {
    let self_ty = ty_named(name, vec![]);
    StdTypeSpec {
        name: name.to_owned(),
        rust_path: format!("bag_std::errors::{name}"),
        type_params: Vec::new(),
        is_copy: false,
        is_clone: true,
        is_debug: true,
        is_send: true,
        iter_elem: None,
        contains_elem: None,
        future_output: None,
        ops: Vec::new(),
        fields: vec![StdFieldSpec::new("message", BirType::Str)],
        static_methods: vec![StdMethodSpec {
            name: "new".to_owned(),
            rust_name: "new".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("message", BirType::Str)],
            ret_ty: self_ty,
            err_ty: None,
        }],
        methods: vec![StdMethodSpec {
            name: "to_string".to_owned(),
            rust_name: "to_string".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: None,
        }],
    }
}

/// Merged, immutable registry of all Baguette standard library modules and types.
#[derive(Clone, Debug, Default)]
pub struct StdRegistry {
    modules: BTreeMap<String, StdModuleSpec>,
    types: BTreeMap<String, StdTypeSpec>,
    /// Index of `type_name -> module_name` for global type lookup.
    type_modules: BTreeMap<String, String>,
    /// Index of canonical `rust_path -> (module_name, fn_name)` for ownership/codegen lookup.
    fn_by_rust_path: BTreeMap<String, (String, String)>,
    /// Index of canonical `Type::method` or `rust_path::method` -> `(type_name, static_method_name)`.
    static_by_rust_path: BTreeMap<String, (String, String)>,
    /// Index of canonical operator `rust_fn` -> `(type_name, op_index)` for ownership/codegen lookup.
    op_by_rust_path: BTreeMap<String, (String, usize)>,
}

impl StdRegistry {
    /// Returns the process-wide initialized [`StdRegistry`].
    pub fn global() -> &'static StdRegistry {
        static REGISTRY: OnceLock<StdRegistry> = OnceLock::new();
        REGISTRY.get_or_init(Self::build_default)
    }

    /// Constructs the default registry by collecting and merging all domain modules.
    pub fn build_default() -> Self {
        let mut all_specs = Vec::new();
        all_specs.extend(core::register());
        all_specs.extend(os_fs::register());
        all_specs.extend(collections::register());
        all_specs.extend(sync_net::register());
        all_specs.extend(data::register());
        all_specs.extend(text_util::register());
        all_specs.extend(http::register());
        all_specs.extend(async_rt::register());
        all_specs.extend(ndarray::register());
        all_specs.extend(dataframe::register());
        all_specs.extend(parallel::register());
        Self::from_modules(all_specs)
    }

    /// Builds a [`StdRegistry`] from an arbitrary list of [`StdModuleSpec`]s, merging modules and
    /// types that share the same name.
    pub fn from_modules(specs: Vec<StdModuleSpec>) -> Self {
        let mut reg = Self::default();
        for spec in specs {
            reg.register_module(spec);
        }
        reg.rebuild_indexes();
        reg
    }

    fn register_module(&mut self, incoming: StdModuleSpec) {
        if let Some(existing) = self.modules.get_mut(&incoming.name) {
            if existing.rust_module.is_empty() && !incoming.rust_module.is_empty() {
                existing.rust_module = incoming.rust_module;
            }
            for incoming_ty in incoming.types {
                if let Some(et) = existing.types.iter_mut().find(|t| t.name == incoming_ty.name) {
                    merge_type_spec(et, incoming_ty);
                } else {
                    existing.types.push(incoming_ty);
                }
            }
            for incoming_fn in incoming.functions {
                if let Some(ef) = existing
                    .functions
                    .iter_mut()
                    .find(|f| f.name == incoming_fn.name)
                {
                    *ef = incoming_fn;
                } else {
                    existing.functions.push(incoming_fn);
                }
            }
            for incoming_const in incoming.consts {
                if let Some(ec) = existing
                    .consts
                    .iter_mut()
                    .find(|c| c.name == incoming_const.name)
                {
                    *ec = incoming_const;
                } else {
                    existing.consts.push(incoming_const);
                }
            }
        } else {
            self.modules.insert(incoming.name.clone(), incoming);
        }
    }

    fn rebuild_indexes(&mut self) {
        self.types.clear();
        self.type_modules.clear();
        self.fn_by_rust_path.clear();
        self.static_by_rust_path.clear();
        self.op_by_rust_path.clear();

        for (mod_name, module) in &self.modules {
            for f in &module.functions {
                self.fn_by_rust_path
                    .insert(f.rust_path.clone(), (mod_name.clone(), f.name.clone()));
                self.fn_by_rust_path.insert(
                    format!("std::{}::{}", mod_name, f.name),
                    (mod_name.clone(), f.name.clone()),
                );
                self.fn_by_rust_path.insert(
                    format!("{}::{}", mod_name, f.name),
                    (mod_name.clone(), f.name.clone()),
                );
            }
            for t in &module.types {
                self.type_modules
                    .entry(t.name.clone())
                    .or_insert_with(|| mod_name.clone());
                if let Some(existing) = self.types.get_mut(&t.name) {
                    merge_type_spec(existing, t.clone());
                } else {
                    self.types.insert(t.name.clone(), t.clone());
                }
            }
        }

        for (ty_name, ty) in &self.types {
            for sm in &ty.static_methods {
                let full_rust = if sm.rust_name.contains("::") {
                    sm.rust_name.clone()
                } else {
                    format!("{}::{}", ty.rust_path, sm.rust_name)
                };
                self.static_by_rust_path
                    .insert(full_rust, (ty_name.clone(), sm.name.clone()));
                self.static_by_rust_path.insert(
                    format!("{ty_name}::{}", sm.name),
                    (ty_name.clone(), sm.name.clone()),
                );
            }
            for (idx, op) in ty.ops.iter().enumerate() {
                self.op_by_rust_path
                    .insert(op.rust_fn.to_owned(), (ty_name.clone(), idx));
                self.op_by_rust_path
                    .insert(canonical_op_rust_path(op.rust_fn), (ty_name.clone(), idx));
            }
        }
    }

    /// Looks up a standard library module by name (without `"std."` prefix, e.g. `"math"`, `"fs"`).
    pub fn get_module(&self, module: &str) -> Option<&StdModuleSpec> {
        let key = module.strip_prefix("std.").unwrap_or(module);
        self.modules.get(key)
    }

    /// Returns all registered modules in deterministic sorted order.
    pub fn all_modules(&self) -> Vec<&StdModuleSpec> {
        self.modules.values().collect()
    }

    /// Looks up a free function in `std.<module>`.
    pub fn find_fn(&self, module: &str, name: &str) -> Option<&StdFnSpec> {
        self.get_module(module)?
            .functions
            .iter()
            .find(|f| f.name == name)
    }

    /// Looks up a constant in `std.<module>`.
    pub fn find_const(&self, module: &str, name: &str) -> Option<&StdConstSpec> {
        self.get_module(module)?
            .consts
            .iter()
            .find(|c| c.name == name)
    }

    /// Looks up a stdlib type globally by Baguette type name (e.g. `"Path"`, `"Set"`, `"IoError"`, `"str"`).
    pub fn find_type(&self, name: &str) -> Option<&StdTypeSpec> {
        self.types.get(name)
    }

    /// Looks up a stdlib type scoped to a specific module.
    pub fn find_type_in_module(&self, module: &str, name: &str) -> Option<&StdTypeSpec> {
        self.get_module(module)?
            .types
            .iter()
            .find(|t| t.name == name)
    }

    /// Looks up an instance method on a stdlib (or extended builtin) type.
    pub fn find_method(&self, type_name: &str, method_name: &str) -> Option<&StdMethodSpec> {
        self.types
            .get(type_name)?
            .methods
            .iter()
            .find(|m| m.name == method_name)
    }

    /// Looks up a static method / constructor on a stdlib type (e.g. `Path.new`, `Set.new`).
    pub fn find_static_method(&self, type_name: &str, method_name: &str) -> Option<&StdMethodSpec> {
        self.types
            .get(type_name)?
            .static_methods
            .iter()
            .find(|m| m.name == method_name)
    }

    /// Looks up a public field on a stdlib type (e.g. `IoError.message`).
    pub fn find_field(&self, type_name: &str, field_name: &str) -> Option<&StdFieldSpec> {
        self.types
            .get(type_name)?
            .fields
            .iter()
            .find(|f| f.name == field_name)
    }

    /// Looks up a function spec by its emitted Rust path or `std::<mod>::<fn>` / `<mod>::<fn>` path.
    pub fn find_fn_by_rust_path(&self, path: &str) -> Option<&StdFnSpec> {
        let (mod_name, fn_name) = self.fn_by_rust_path.get(path)?;
        self.find_fn(mod_name, fn_name)
    }

    /// Looks up a static method spec by its emitted Rust path or `<Type>::<method>`.
    pub fn find_static_method_by_rust_path(&self, path: &str) -> Option<&StdMethodSpec> {
        let (ty_name, method_name) = self.static_by_rust_path.get(path)?;
        self.find_static_method(ty_name, method_name)
    }

    /// Looks up both the owning [`StdTypeSpec`] and [`StdMethodSpec`] for a static method path
    /// (used by codegen to place type-level turbofish `Type::<T>::method()` cleanly).
    pub fn find_static_method_owner_by_rust_path(
        &self,
        path: &str,
    ) -> Option<(&StdTypeSpec, &StdMethodSpec)> {
        let (ty_name, method_name) = self.static_by_rust_path.get(path)?;
        let ty = self.find_type(ty_name)?;
        let method = self.find_static_method(ty_name, method_name)?;
        Some((ty, method))
    }

    /// Looks up a binary operator (`Add`, `Sub`, `Mul`, `Div`) matching `lhs_ty op rhs_ty`.
    ///
    /// Checks forward (`reverse: false`) specs on `lhs_ty` first, then reverse (`reverse: true`)
    /// specs on `rhs_ty`.
    pub fn find_binary_op(
        &self,
        op: StdOpKind,
        lhs_ty: &BirType,
        rhs_ty: &BirType,
    ) -> Option<&StdOpSpec> {
        let lhs = peel_bir_type(lhs_ty);
        let rhs = peel_bir_type(rhs_ty);
        if let BirType::Named { name, .. } = lhs {
            if let Some(spec) = self.types.get(name) {
                if let Some(found) = spec.ops.iter().find(|o| {
                    o.op == op
                        && !o.reverse
                        && o.rhs_ty
                            .as_ref()
                            .is_some_and(|pat| bir_type_matches_pattern(pat, rhs))
                }) {
                    return Some(found);
                }
            }
        }
        if let BirType::Named { name, .. } = rhs {
            if let Some(spec) = self.types.get(name) {
                if let Some(found) = spec.ops.iter().find(|o| {
                    o.op == op
                        && o.reverse
                        && o.rhs_ty
                            .as_ref()
                            .is_some_and(|pat| bir_type_matches_pattern(pat, lhs))
                }) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Looks up a unary operator (`Neg`) registered on `operand_ty`.
    pub fn find_unary_op(&self, op: StdOpKind, operand_ty: &BirType) -> Option<&StdOpSpec> {
        let BirType::Named { name, .. } = peel_bir_type(operand_ty) else {
            return None;
        };
        self.types
            .get(name)?
            .ops
            .iter()
            .find(|o| o.op == op && o.rhs_ty.is_none())
    }

    /// Looks up an index operator (`base_ty[index_ty]`) registered on `base_ty`.
    pub fn find_index_op(&self, base_ty: &BirType, index_ty: &BirType) -> Option<&StdOpSpec> {
        let BirType::Named { name, .. } = peel_bir_type(base_ty) else {
            return None;
        };
        let idx = peel_bir_type(index_ty);
        self.types.get(name)?.ops.iter().find(|o| {
            o.op == StdOpKind::Index
                && !o.reverse
                && o.rhs_ty
                    .as_ref()
                    .is_some_and(|pat| bir_type_matches_pattern(pat, idx))
        })
    }

    /// Looks up a [`StdOpSpec`] by its short or canonical Rust function path.
    pub fn find_op_by_rust_path(&self, path: &str) -> Option<&StdOpSpec> {
        let (ty_name, idx) = self.op_by_rust_path.get(path)?;
        self.types.get(ty_name)?.ops.get(*idx)
    }

    /// Returns the list of all standard error type names registered in `std.errors`.
    pub fn standard_error_names(&self) -> Vec<&str> {
        self.get_module("errors")
            .map(|m| m.types.iter().map(|t| t.name.as_str()).collect())
            .unwrap_or_default()
    }
}

fn peel_bir_type(mut ty: &BirType) -> &BirType {
    loop {
        match ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

fn bir_type_matches_pattern(pattern: &BirType, actual: &BirType) -> bool {
    match (pattern, actual) {
        (BirType::TypeParam { .. }, _) => true,
        (
            BirType::Named {
                name: pn,
                type_args: pa,
            },
            BirType::Named {
                name: an,
                type_args: aa,
            },
        ) => {
            pn == an
                && pa.len() == aa.len()
                && pa
                    .iter()
                    .zip(aa.iter())
                    .all(|(p, a)| bir_type_matches_pattern(p, a))
        }
        (BirType::Option(p), BirType::Option(a)) | (BirType::List(p), BirType::List(a)) => {
            bir_type_matches_pattern(p, a)
        }
        (BirType::Future(p), BirType::Future(a)) => bir_type_matches_pattern(p, a),
        (
            BirType::Dict {
                key: pk,
                value: pv,
            },
            BirType::Dict {
                key: ak,
                value: av,
            },
        ) => bir_type_matches_pattern(pk, ak) && bir_type_matches_pattern(pv, av),
        (BirType::Tuple(ps), BirType::Tuple(as_)) => {
            ps.len() == as_.len()
                && ps
                    .iter()
                    .zip(as_.iter())
                    .all(|(p, a)| bir_type_matches_pattern(p, a))
        }
        _ => pattern == actual,
    }
}

fn merge_type_spec(existing: &mut StdTypeSpec, incoming: StdTypeSpec) {
    if existing.rust_path.is_empty() && !incoming.rust_path.is_empty() {
        existing.rust_path = incoming.rust_path;
    }
    if existing.type_params.is_empty() && !incoming.type_params.is_empty() {
        existing.type_params = incoming.type_params;
    }
    if existing.iter_elem.is_none() && incoming.iter_elem.is_some() {
        existing.iter_elem = incoming.iter_elem;
    }
    if existing.contains_elem.is_none() && incoming.contains_elem.is_some() {
        existing.contains_elem = incoming.contains_elem;
    }
    if existing.future_output.is_none() && incoming.future_output.is_some() {
        existing.future_output = incoming.future_output;
    }
    for op in incoming.ops {
        if let Some(eo) = existing
            .ops
            .iter_mut()
            .find(|x| x.op == op.op && x.rhs_ty == op.rhs_ty && x.reverse == op.reverse)
        {
            *eo = op;
        } else {
            existing.ops.push(op);
        }
    }
    for m in incoming.methods {
        if let Some(em) = existing.methods.iter_mut().find(|x| x.name == m.name) {
            *em = m;
        } else {
            existing.methods.push(m);
        }
    }
    for sm in incoming.static_methods {
        if let Some(em) = existing.static_methods.iter_mut().find(|x| x.name == sm.name) {
            *em = sm;
        } else {
            existing.static_methods.push(sm);
        }
    }
    for f in incoming.fields {
        if let Some(ef) = existing.fields.iter_mut().find(|x| x.name == f.name) {
            *ef = f;
        } else {
            existing.fields.push(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_registry_exposes_core_math_fs_and_errors() {
        let reg = StdRegistry::global();

        let math = reg.get_module("math").expect("std.math registered");
        assert!(math.functions.iter().any(|f| f.name == "min"));
        assert!(math.functions.iter().any(|f| f.name == "max"));
        assert!(math.functions.iter().any(|f| f.name == "abs"));
        assert!(math.functions.iter().any(|f| f.name == "sqrt"));
        assert_eq!(reg.find_const("math", "PI").unwrap().ty, BirType::F64);
        assert_eq!(reg.find_const("math", "E").unwrap().ty, BirType::F64);

        let read_fn = reg.find_fn("fs", "read").expect("fs.read registered");
        assert_eq!(read_fn.ret_ty, BirType::Str);
        assert_eq!(read_fn.err_ty, Some(ty_named("IoError", vec![])));
        assert_eq!(read_fn.params[0].mode, BorrowMode::SharedRef);

        assert!(reg.find_fn("fs", "write").is_some());
        assert!(reg.find_fn("fs", "exists").is_some());

        for err_name in [
            "IoError",
            "ParseError",
            "JsonError",
            "NetError",
            "RegexError",
            "HttpError",
            "ProcessError",
            "CsvError",
            "TomlError",
        ] {
            let spec = reg.find_type(err_name).expect(err_name);
            assert!(spec.is_send);
            assert!(reg.find_field(err_name, "message").is_some());
            assert!(reg.find_static_method(err_name, "new").is_some());
        }
    }

    #[test]
    fn merges_multiple_registrations_for_same_module_and_type() {
        let m1 = StdModuleSpec {
            name: "fs".into(),
            rust_module: "bag_std::fs".into(),
            types: vec![StdTypeSpec {
                name: "Path".into(),
                rust_path: "bag_std::os_fs::BagPath".into(),
                type_params: vec![],
                is_copy: false,
                is_clone: true,
                is_debug: true,
                is_send: true,
                iter_elem: None,
                contains_elem: None,
                future_output: None,
                ops: vec![],
                methods: vec![StdMethodSpec {
                    name: "as_str".into(),
                    rust_name: "as_str".into(),
                    receiver_mode: BorrowMode::SharedRef,
                    type_params: vec![],
                    params: vec![],
                    ret_ty: BirType::Str,
                    err_ty: None,
                }],
                static_methods: vec![],
                fields: vec![],
            }],
            functions: vec![StdFnSpec {
                name: "read".into(),
                rust_path: "bag_std::fs::read".into(),
                type_params: vec![],
                params: vec![StdParamSpec::shared("path", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: Some(ty_named("IoError", vec![])),
            }],
            consts: vec![],
        };
        let m2 = StdModuleSpec {
            name: "fs".into(),
            rust_module: "bag_std::os_fs".into(),
            types: vec![StdTypeSpec {
                name: "Path".into(),
                rust_path: "bag_std::os_fs::BagPath".into(),
                type_params: vec![],
                is_copy: false,
                is_clone: true,
                is_debug: true,
                is_send: true,
                iter_elem: None,
                contains_elem: None,
                future_output: None,
                ops: vec![],
                methods: vec![StdMethodSpec {
                    name: "exists".into(),
                    rust_name: "exists".into(),
                    receiver_mode: BorrowMode::SharedRef,
                    type_params: vec![],
                    params: vec![],
                    ret_ty: BirType::Bool,
                    err_ty: None,
                }],
                static_methods: vec![],
                fields: vec![],
            }],
            functions: vec![StdFnSpec {
                name: "mkdir".into(),
                rust_path: "bag_std::os_fs::mkdir".into(),
                type_params: vec![],
                params: vec![StdParamSpec::shared("path", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: Some(ty_named("IoError", vec![])),
            }],
            consts: vec![],
        };

        let reg = StdRegistry::from_modules(vec![m1, m2]);
        assert!(reg.find_fn("fs", "read").is_some());
        assert!(reg.find_fn("fs", "mkdir").is_some());
        assert!(reg.find_method("Path", "as_str").is_some());
        assert!(reg.find_method("Path", "exists").is_some());
    }

    #[test]
    fn supports_iterable_non_clone_and_static_closure_metadata() {
        let t = ty_param(0, "T");
        let mut set_spec = StdTypeSpec::new("Set", "bag_std::collections::BagSet");
        set_spec.type_params = vec!["T".into()];
        set_spec.iter_elem = Some(t.clone());
        set_spec.static_methods.push(StdMethodSpec {
            name: "new".into(),
            rust_name: "new".into(),
            receiver_mode: BorrowMode::Owned,
            type_params: vec![],
            params: vec![],
            ret_ty: ty_named("Set", vec![t]),
            err_ty: None,
        });

        let mut rx_spec = StdTypeSpec::new("Receiver", "bag_std::sync_net::BagReceiver");
        rx_spec.is_clone = false;
        rx_spec.is_debug = false;

        let p = StdParamSpec::static_fn("handler", ty_fn(vec![BirType::Str], BirType::Str));
        assert!(p.is_static_closure);

        let reg = StdRegistry::from_modules(vec![StdModuleSpec {
            name: "collections".into(),
            rust_module: "bag_std::collections".into(),
            types: vec![set_spec, rx_spec],
            functions: vec![],
            consts: vec![],
        }]);
        let (owner, sm) = reg
            .find_static_method_owner_by_rust_path("bag_std::collections::BagSet::new")
            .expect("static method owner");
        assert_eq!(owner.type_params, vec!["T"]);
        assert_eq!(sm.name, "new");
        assert!(owner.iter_elem.is_some());
        assert!(!reg.find_type("Receiver").unwrap().is_clone);
        assert!(!reg.find_type("Receiver").unwrap().is_debug);
    }

    #[test]
    fn supports_declarative_ops_forward_reverse_unary_index_and_future_output() {
        let arr_ty = ty_named("VecLike", vec![]);
        let mut arr = StdTypeSpec::new("VecLike", "bag_std::test::VecLike");
        arr.ops = vec![
            StdOpSpec {
                op: StdOpKind::Add,
                rhs_ty: Some(arr_ty.clone()),
                ret_ty: arr_ty.clone(),
                rust_fn: "test::vec_add",
                lhs_mode: BorrowMode::SharedRef,
                rhs_mode: BorrowMode::SharedRef,
                reverse: false,
            },
            StdOpSpec {
                op: StdOpKind::Mul,
                rhs_ty: Some(BirType::F64),
                ret_ty: arr_ty.clone(),
                rust_fn: "test::vec_mul_scalar",
                lhs_mode: BorrowMode::SharedRef,
                rhs_mode: BorrowMode::Owned,
                reverse: false,
            },
            StdOpSpec {
                op: StdOpKind::Mul,
                rhs_ty: Some(BirType::F64),
                ret_ty: arr_ty.clone(),
                rust_fn: "test::scalar_mul_vec",
                lhs_mode: BorrowMode::Owned,
                rhs_mode: BorrowMode::SharedRef,
                reverse: true,
            },
            StdOpSpec {
                op: StdOpKind::Neg,
                rhs_ty: None,
                ret_ty: arr_ty.clone(),
                rust_fn: "test::vec_neg",
                lhs_mode: BorrowMode::SharedRef,
                rhs_mode: BorrowMode::Owned,
                reverse: false,
            },
            StdOpSpec {
                op: StdOpKind::Index,
                rhs_ty: Some(BirType::I32),
                ret_ty: BirType::F64,
                rust_fn: "test::vec_get",
                lhs_mode: BorrowMode::SharedRef,
                rhs_mode: BorrowMode::Owned,
                reverse: false,
            },
        ];

        let t = ty_param(0, "T");
        let mut task = StdTypeSpec::new("TaskLike", "bag_std::async_rt::TaskLike");
        task.type_params = vec!["T".into()];
        task.future_output = Some(t.clone());

        let reg = StdRegistry::from_modules(vec![StdModuleSpec {
            name: "testmod".into(),
            rust_module: "bag_std::test".into(),
            types: vec![arr, task],
            functions: vec![],
            consts: vec![],
        }]);

        let add = reg
            .find_binary_op(StdOpKind::Add, &arr_ty, &arr_ty)
            .expect("forward Add");
        assert_eq!(add.rust_fn, "test::vec_add");
        assert_eq!(add.lhs_mode, BorrowMode::SharedRef);
        assert_eq!(add.rhs_mode, BorrowMode::SharedRef);

        let fwd_mul = reg
            .find_binary_op(StdOpKind::Mul, &arr_ty, &BirType::F64)
            .expect("forward Mul");
        assert_eq!(fwd_mul.rust_fn, "test::vec_mul_scalar");

        let rev_mul = reg
            .find_binary_op(StdOpKind::Mul, &BirType::F64, &arr_ty)
            .expect("reverse Mul");
        assert_eq!(rev_mul.rust_fn, "test::scalar_mul_vec");
        assert!(rev_mul.reverse);
        assert_eq!(rev_mul.lhs_mode, BorrowMode::Owned);
        assert_eq!(rev_mul.rhs_mode, BorrowMode::SharedRef);

        let neg = reg
            .find_unary_op(StdOpKind::Neg, &arr_ty)
            .expect("unary Neg");
        assert_eq!(neg.rust_fn, "test::vec_neg");

        let idx = reg
            .find_index_op(&arr_ty, &BirType::I32)
            .expect("Index op");
        assert_eq!(idx.rust_fn, "test::vec_get");
        assert_eq!(idx.ret_ty, BirType::F64);

        let by_path = reg
            .find_op_by_rust_path("bag_std::test::scalar_mul_vec")
            .expect("canonical path lookup");
        assert_eq!(by_path.rust_fn, "test::scalar_mul_vec");

        assert_eq!(
            reg.find_type("TaskLike").unwrap().future_output,
            Some(t)
        );
    }
}
