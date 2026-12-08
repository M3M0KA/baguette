//! Internal Hindley-Milner type representation, union-find unifier, literal range checking,
//! and trait-bound constraint tracking for `bag-types`.

use std::collections::{BTreeSet, HashMap};

use bag_ast::{ExprId, Symbol};
use bag_bir::{format_type, BirType, EnumId, SmartPtrKind, StructId, TraitBound, TypeParamId};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_resolve::DefId;
use bag_span::Span;

/// Identifier for an inference type variable managed by [`Unifier`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct TyVarId(pub u32);

/// Kind of an unbound inference variable.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum VarKind {
    /// Completely unconstrained type variable.
    General,
    /// Unsuffixed integer literal variable; unifies with any integer primitive and defaults to
    /// `i32` (`BirType::int()`).
    IntLit,
    /// Unsuffixed float literal variable; unifies with `f32`/`f64` and defaults to `f64`.
    FloatLit,
}

/// Trait/protocol constraint inferred from operations performed on a type variable.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Constraint {
    Trait(String),
}

impl Constraint {
    pub(crate) fn trait_name(&self) -> &str {
        match self {
            Constraint::Trait(s) => s,
        }
    }

    pub(crate) fn to_bir_bound(&self) -> TraitBound {
        match self {
            Constraint::Trait(name) => TraitBound::simple(name.clone()),
        }
    }
}

/// Deferred structural constraint recorded when a field access or method call is encountered on
/// an as-yet-unresolved type variable.
#[derive(Clone, Debug)]
pub(crate) enum DeferredConstraint {
    FieldAccess {
        base: Ty,
        field: Symbol,
        field_name: String,
        result: Ty,
        span: Span,
    },
    MethodCall {
        receiver: Ty,
        method: Symbol,
        method_name: String,
        args: Vec<(Option<Symbol>, Ty, Span)>,
        result: Ty,
        call_expr: ExprId,
        span: Span,
    },
}

/// Recorded unsuffixed integer literal awaiting final range validation once its type is resolved.
#[derive(Clone, Debug)]
pub(crate) struct PendingIntLit {
    pub var: TyVarId,
    pub raw: String,
    pub magnitude: u128,
    pub negated: bool,
    pub span: Span,
}

/// Internal inference type used during unification before lowering to [`BirType`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ty {
    Var(TyVarId),
    Unit,
    Never,
    Bool,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    Char,
    Str,
    Option(Box<Ty>),
    Result {
        ok: Box<Ty>,
        err: Box<Ty>,
    },
    Tuple(Vec<Ty>),
    List(Box<Ty>),
    Dict {
        key: Box<Ty>,
        value: Box<Ty>,
    },
    Range(Box<Ty>),
    Struct {
        def_id: DefId,
        id: StructId,
        name: String,
        args: Vec<Ty>,
    },
    Enum {
        def_id: DefId,
        id: EnumId,
        name: String,
        args: Vec<Ty>,
    },
    TypeParam {
        id: TypeParamId,
        name: String,
    },
    FnPtr {
        params: Vec<Ty>,
        ret: Box<Ty>,
        err: Option<Box<Ty>>,
    },
    SmartPtr {
        kind: SmartPtrKind,
        inner: Box<Ty>,
    },
    Future(Box<Ty>),
    Named {
        name: String,
        args: Vec<Ty>,
    },
    Opaque(String),
    Error,
}

impl Ty {
    pub(crate) fn is_integer(&self) -> bool {
        matches!(
            self,
            Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I64
                | Ty::Isize
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::Usize
        )
    }

    pub(crate) fn is_float(&self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }

    pub(crate) fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub(crate) fn is_signed_int(&self) -> bool {
        matches!(self, Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::Isize)
    }

    pub(crate) fn option(inner: Ty) -> Self {
        Ty::Option(Box::new(inner))
    }

    pub(crate) fn result(ok: Ty, err: Ty) -> Self {
        Ty::Result {
            ok: Box::new(ok),
            err: Box::new(err),
        }
    }

    pub(crate) fn list(elem: Ty) -> Self {
        Ty::List(Box::new(elem))
    }

    pub(crate) fn dict(key: Ty, value: Ty) -> Self {
        Ty::Dict {
            key: Box::new(key),
            value: Box::new(value),
        }
    }

    pub(crate) fn range(elem: Ty) -> Self {
        Ty::Range(Box::new(elem))
    }

    pub(crate) fn smart_ptr(kind: SmartPtrKind, inner: Ty) -> Self {
        Ty::SmartPtr {
            kind,
            inner: Box::new(inner),
        }
    }

    pub(crate) fn future(output: Ty) -> Self {
        Ty::Future(Box::new(output))
    }

    /// Human-readable display name for diagnostics.
    pub(crate) fn display_name(&self) -> String {
        match self {
            Ty::Var(v) => format!("?T{}", v.0),
            Ty::Unit => "()".to_owned(),
            Ty::Never => "!".to_owned(),
            Ty::Bool => "bool".to_owned(),
            Ty::I8 => "i8".to_owned(),
            Ty::I16 => "i16".to_owned(),
            Ty::I32 => "i32".to_owned(),
            Ty::I64 => "i64".to_owned(),
            Ty::Isize => "isize".to_owned(),
            Ty::U8 => "u8".to_owned(),
            Ty::U16 => "u16".to_owned(),
            Ty::U32 => "u32".to_owned(),
            Ty::U64 => "u64".to_owned(),
            Ty::Usize => "usize".to_owned(),
            Ty::F32 => "f32".to_owned(),
            Ty::F64 => "f64".to_owned(),
            Ty::Char => "char".to_owned(),
            Ty::Str => "str".to_owned(),
            Ty::Option(inner) => format!("{}?", inner.display_name()),
            Ty::Result { ok, err } => {
                format!("Result<{}, {}>", ok.display_name(), err.display_name())
            }
            Ty::Tuple(elems) => {
                let s: Vec<_> = elems.iter().map(Ty::display_name).collect();
                format!("({})", s.join(", "))
            }
            Ty::List(elem) => format!("List<{}>", elem.display_name()),
            Ty::Dict { key, value } => {
                format!("Dict<{}, {}>", key.display_name(), value.display_name())
            }
            Ty::Range(elem) => format!("Range<{}>", elem.display_name()),
            Ty::Struct { name, args, .. } | Ty::Enum { name, args, .. } => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let s: Vec<_> = args.iter().map(Ty::display_name).collect();
                    format!("{name}[{}]", s.join(", "))
                }
            }
            Ty::TypeParam { name, .. } => name.clone(),
            Ty::FnPtr { params, ret, err } => {
                let ps: Vec<_> = params.iter().map(Ty::display_name).collect();
                match err {
                    Some(e) => format!(
                        "fn({}) -> {} raises {}",
                        ps.join(", "),
                        ret.display_name(),
                        e.display_name()
                    ),
                    None => format!("fn({}) -> {}", ps.join(", "), ret.display_name()),
                }
            }
            Ty::SmartPtr { kind, inner } => format!("{}<{}>", kind.as_str(), inner.display_name()),
            Ty::Future(inner) => format!("Future[{}]", inner.display_name()),
            Ty::Named { name, args } => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let s: Vec<_> = args.iter().map(Ty::display_name).collect();
                    format!("{name}[{}]", s.join(", "))
                }
            }
            Ty::Opaque(name) => name.clone(),
            Ty::Error => "<error>".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
struct VarEntry {
    kind: VarKind,
    bound: Option<Ty>,
    constraints: BTreeSet<Constraint>,
}

/// Union-find Hindley-Milner unifier with literal-kind tracking and inferred trait bounds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Unifier {
    vars: Vec<VarEntry>,
    pub(crate) pending_int_lits: Vec<PendingIntLit>,
}

impl Unifier {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn fresh_var(&mut self, kind: VarKind) -> TyVarId {
        let id = TyVarId(self.vars.len() as u32);
        self.vars.push(VarEntry {
            kind,
            bound: None,
            constraints: BTreeSet::new(),
        });
        id
    }

    pub(crate) fn fresh(&mut self) -> Ty {
        Ty::Var(self.fresh_var(VarKind::General))
    }

    pub(crate) fn fresh_int_lit(&mut self) -> TyVarId {
        self.fresh_var(VarKind::IntLit)
    }

    pub(crate) fn fresh_float_lit(&mut self) -> TyVarId {
        self.fresh_var(VarKind::FloatLit)
    }

    pub(crate) fn var_kind(&self, id: TyVarId) -> VarKind {
        let root = self.find_root(id);
        self.vars[root.0 as usize].kind
    }

    pub(crate) fn var_constraints(&self, id: TyVarId) -> BTreeSet<Constraint> {
        let root = self.find_root(id);
        self.vars[root.0 as usize].constraints.clone()
    }

    pub(crate) fn add_constraint(&mut self, ty: &Ty, constraint: Constraint) {
        let resolved = self.resolve_shallow(ty);
        if let Ty::Var(v) = resolved {
            let root = self.find_root(v);
            self.vars[root.0 as usize].constraints.insert(constraint);
        }
    }

    pub(crate) fn find_root(&self, mut id: TyVarId) -> TyVarId {
        while let Some(Ty::Var(next)) = self.vars[id.0 as usize].bound {
            if next == id {
                break;
            }
            id = next;
        }
        id
    }

    /// Follows bound variable links at the top level only.
    pub(crate) fn resolve_shallow(&self, ty: &Ty) -> Ty {
        let mut cur = ty.clone();
        while let Ty::Var(v) = cur {
            let root = self.find_root(v);
            match &self.vars[root.0 as usize].bound {
                Some(next) => cur = next.clone(),
                None => return Ty::Var(root),
            }
        }
        cur
    }

    /// Recursively resolves all bound variables inside `ty`.
    pub(crate) fn resolve_deep(&self, ty: &Ty) -> Ty {
        match self.resolve_shallow(ty) {
            Ty::Option(inner) => Ty::option(self.resolve_deep(&inner)),
            Ty::Result { ok, err } => Ty::result(self.resolve_deep(&ok), self.resolve_deep(&err)),
            Ty::Tuple(elems) => Ty::Tuple(elems.iter().map(|e| self.resolve_deep(e)).collect()),
            Ty::List(elem) => Ty::list(self.resolve_deep(&elem)),
            Ty::Dict { key, value } => {
                Ty::dict(self.resolve_deep(&key), self.resolve_deep(&value))
            }
            Ty::Range(elem) => Ty::range(self.resolve_deep(&elem)),
            Ty::Struct {
                def_id,
                id,
                name,
                args,
            } => Ty::Struct {
                def_id,
                id,
                name,
                args: args.iter().map(|a| self.resolve_deep(a)).collect(),
            },
            Ty::Enum {
                def_id,
                id,
                name,
                args,
            } => Ty::Enum {
                def_id,
                id,
                name,
                args: args.iter().map(|a| self.resolve_deep(a)).collect(),
            },
            Ty::FnPtr { params, ret, err } => Ty::FnPtr {
                params: params.iter().map(|p| self.resolve_deep(p)).collect(),
                ret: Box::new(self.resolve_deep(&ret)),
                err: err.map(|e| Box::new(self.resolve_deep(&e))),
            },
            Ty::SmartPtr { kind, inner } => Ty::smart_ptr(kind, self.resolve_deep(&inner)),
            Ty::Future(inner) => Ty::future(self.resolve_deep(&inner)),
            Ty::Named { name, args } => Ty::Named {
                name,
                args: args.iter().map(|a| self.resolve_deep(a)).collect(),
            },
            other => other,
        }
    }

    /// Collects all unbound root type variables reachable from `ty` in deterministic traversal order.
    pub(crate) fn collect_free_vars(&self, ty: &Ty, out: &mut Vec<TyVarId>) {
        match self.resolve_shallow(ty) {
            Ty::Var(v) => {
                let root = self.find_root(v);
                if !out.contains(&root) {
                    out.push(root);
                }
            }
            Ty::Option(inner)
            | Ty::List(inner)
            | Ty::Range(inner)
            | Ty::Future(inner)
            | Ty::SmartPtr { inner, .. } => self.collect_free_vars(&inner, out),
            Ty::Result { ok, err } => {
                self.collect_free_vars(&ok, out);
                self.collect_free_vars(&err, out);
            }
            Ty::Dict { key, value } => {
                self.collect_free_vars(&key, out);
                self.collect_free_vars(&value, out);
            }
            Ty::Tuple(elems)
            | Ty::Struct { args: elems, .. }
            | Ty::Enum { args: elems, .. }
            | Ty::Named { args: elems, .. } => {
                for e in &elems {
                    self.collect_free_vars(e, out);
                }
            }
            Ty::FnPtr { params, ret, err } => {
                for p in &params {
                    self.collect_free_vars(p, out);
                }
                self.collect_free_vars(&ret, out);
                if let Some(e) = &err {
                    self.collect_free_vars(e, out);
                }
            }
            _ => {}
        }
    }

    /// Substitutes a map of `TyVarId -> Ty` (resolving through current bindings first).
    pub(crate) fn substitute_vars(&self, ty: &Ty, subst: &HashMap<TyVarId, Ty>) -> Ty {
        match self.resolve_shallow(ty) {
            Ty::Var(v) => {
                let root = self.find_root(v);
                subst.get(&root).cloned().unwrap_or(Ty::Var(root))
            }
            Ty::Option(inner) => Ty::option(self.substitute_vars(&inner, subst)),
            Ty::Result { ok, err } => Ty::result(
                self.substitute_vars(&ok, subst),
                self.substitute_vars(&err, subst),
            ),
            Ty::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.substitute_vars(e, subst))
                    .collect(),
            ),
            Ty::List(elem) => Ty::list(self.substitute_vars(&elem, subst)),
            Ty::Dict { key, value } => Ty::dict(
                self.substitute_vars(&key, subst),
                self.substitute_vars(&value, subst),
            ),
            Ty::Range(elem) => Ty::range(self.substitute_vars(&elem, subst)),
            Ty::Struct {
                def_id,
                id,
                name,
                args,
            } => Ty::Struct {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_vars(a, subst))
                    .collect(),
            },
            Ty::Enum {
                def_id,
                id,
                name,
                args,
            } => Ty::Enum {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_vars(a, subst))
                    .collect(),
            },
            Ty::FnPtr { params, ret, err } => Ty::FnPtr {
                params: params
                    .iter()
                    .map(|p| self.substitute_vars(p, subst))
                    .collect(),
                ret: Box::new(self.substitute_vars(&ret, subst)),
                err: err.map(|e| Box::new(self.substitute_vars(&e, subst))),
            },
            Ty::SmartPtr { kind, inner } => {
                Ty::smart_ptr(kind, self.substitute_vars(&inner, subst))
            }
            Ty::Future(inner) => Ty::future(self.substitute_vars(&inner, subst)),
            Ty::Named { name, args } => Ty::Named {
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_vars(a, subst))
                    .collect(),
            },
            other => other,
        }
    }

    /// Substitutes `TypeParamId -> Ty` inside `ty`.
    pub(crate) fn substitute_type_params(&self, ty: &Ty, subst: &HashMap<TypeParamId, Ty>) -> Ty {
        match self.resolve_shallow(ty) {
            Ty::TypeParam { id, name } => {
                subst.get(&id).cloned().unwrap_or(Ty::TypeParam { id, name })
            }
            Ty::Option(inner) => Ty::option(self.substitute_type_params(&inner, subst)),
            Ty::Result { ok, err } => Ty::result(
                self.substitute_type_params(&ok, subst),
                self.substitute_type_params(&err, subst),
            ),
            Ty::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.substitute_type_params(e, subst))
                    .collect(),
            ),
            Ty::List(elem) => Ty::list(self.substitute_type_params(&elem, subst)),
            Ty::Dict { key, value } => Ty::dict(
                self.substitute_type_params(&key, subst),
                self.substitute_type_params(&value, subst),
            ),
            Ty::Range(elem) => Ty::range(self.substitute_type_params(&elem, subst)),
            Ty::Struct {
                def_id,
                id,
                name,
                args,
            } => Ty::Struct {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_type_params(a, subst))
                    .collect(),
            },
            Ty::Enum {
                def_id,
                id,
                name,
                args,
            } => Ty::Enum {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_type_params(a, subst))
                    .collect(),
            },
            Ty::FnPtr { params, ret, err } => Ty::FnPtr {
                params: params
                    .iter()
                    .map(|p| self.substitute_type_params(p, subst))
                    .collect(),
                ret: Box::new(self.substitute_type_params(&ret, subst)),
                err: err.map(|e| Box::new(self.substitute_type_params(&e, subst))),
            },
            Ty::SmartPtr { kind, inner } => {
                Ty::smart_ptr(kind, self.substitute_type_params(&inner, subst))
            }
            Ty::Future(inner) => Ty::future(self.substitute_type_params(&inner, subst)),
            Ty::Named { name, args } => Ty::Named {
                name,
                args: args
                    .iter()
                    .map(|a| self.substitute_type_params(a, subst))
                    .collect(),
            },
            other => other,
        }
    }

    fn occurs_in(&self, needle: TyVarId, haystack: &Ty) -> bool {
        match self.resolve_shallow(haystack) {
            Ty::Var(v) => self.find_root(v) == needle,
            Ty::Option(inner)
            | Ty::List(inner)
            | Ty::Range(inner)
            | Ty::Future(inner)
            | Ty::SmartPtr { inner, .. } => self.occurs_in(needle, &inner),
            Ty::Result { ok, err } => self.occurs_in(needle, &ok) || self.occurs_in(needle, &err),
            Ty::Dict { key, value } => {
                self.occurs_in(needle, &key) || self.occurs_in(needle, &value)
            }
            Ty::Tuple(elems)
            | Ty::Struct { args: elems, .. }
            | Ty::Enum { args: elems, .. }
            | Ty::Named { args: elems, .. } => elems.iter().any(|e| self.occurs_in(needle, e)),
            Ty::FnPtr { params, ret, err } => {
                params.iter().any(|p| self.occurs_in(needle, p))
                    || self.occurs_in(needle, &ret)
                    || err.as_ref().is_some_and(|e| self.occurs_in(needle, e))
            }
            _ => false,
        }
    }

    /// Attempts to unify `a` and `b`. Returns `Ok(())` on success, or `Err(Box<(lhs, rhs)>)` with
    /// the mismatching resolved types.
    pub(crate) fn unify(&mut self, a: &Ty, b: &Ty) -> Result<(), Box<(Ty, Ty)>> {
        let a = self.resolve_shallow(a);
        let b = self.resolve_shallow(b);

        if a == b {
            return Ok(());
        }
        // `Error` poisons silently to avoid cascading diagnostics. `Never` unifies with any type.
        if matches!(a, Ty::Error | Ty::Never) || matches!(b, Ty::Error | Ty::Never) {
            return Ok(());
        }

        match (a, b) {
            (Ty::Var(va), Ty::Var(vb)) => self.unify_vars(va, vb),
            (Ty::Var(v), other) | (other, Ty::Var(v)) => self.bind_var(v, other),
            (Ty::Option(a), Ty::Option(b)) => self.unify(&a, &b),
            (Ty::Future(a), Ty::Future(b)) => self.unify(&a, &b),
            (Ty::List(a), Ty::List(b)) => self.unify(&a, &b),
            (Ty::Range(a), Ty::Range(b)) => self.unify(&a, &b),
            (Ty::Dict { key: k1, value: v1 }, Ty::Dict { key: k2, value: v2 }) => {
                self.unify(&k1, &k2)?;
                self.unify(&v1, &v2)
            }
            (Ty::Result { ok: o1, err: e1 }, Ty::Result { ok: o2, err: e2 }) => {
                self.unify(&o1, &o2)?;
                self.unify(&e1, &e2)
            }
            (Ty::Tuple(es1), Ty::Tuple(es2)) if es1.len() == es2.len() => {
                for (x, y) in es1.iter().zip(es2.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            (
                Ty::Struct {
                    def_id: d1,
                    args: a1,
                    ..
                },
                Ty::Struct {
                    def_id: d2,
                    args: a2,
                    ..
                },
            ) if d1 == d2 && a1.len() == a2.len() => {
                for (x, y) in a1.iter().zip(a2.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            (
                Ty::Enum {
                    def_id: d1,
                    args: a1,
                    ..
                },
                Ty::Enum {
                    def_id: d2,
                    args: a2,
                    ..
                },
            ) if d1 == d2 && a1.len() == a2.len() => {
                for (x, y) in a1.iter().zip(a2.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            (
                Ty::SmartPtr {
                    kind: k1,
                    inner: i1,
                },
                Ty::SmartPtr {
                    kind: k2,
                    inner: i2,
                },
            ) if k1 == k2 => self.unify(&i1, &i2),
            (
                Ty::FnPtr {
                    params: p1,
                    ret: r1,
                    err: e1,
                },
                Ty::FnPtr {
                    params: p2,
                    ret: r2,
                    err: e2,
                },
            ) if p1.len() == p2.len() => {
                for (x, y) in p1.iter().zip(p2.iter()) {
                    self.unify(x, y)?;
                }
                self.unify(&r1, &r2)?;
                match (e1, e2) {
                    (Some(x), Some(y)) => self.unify(&x, &y),
                    (None, None) => Ok(()),
                    (x, y) => Err(Box::new((
                        x.map(|t| *t).unwrap_or(Ty::Unit),
                        y.map(|t| *t).unwrap_or(Ty::Unit),
                    ))),
                }
            }
            (
                Ty::Named {
                    name: n1,
                    args: a1,
                },
                Ty::Named {
                    name: n2,
                    args: a2,
                },
            ) if n1 == n2 && a1.len() == a2.len() => {
                for (x, y) in a1.iter().zip(a2.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            (lhs, rhs) => Err(Box::new((lhs, rhs))),
        }
    }

    fn unify_vars(&mut self, va: TyVarId, vb: TyVarId) -> Result<(), Box<(Ty, Ty)>> {
        let ra = self.find_root(va);
        let rb = self.find_root(vb);
        if ra == rb {
            return Ok(());
        }
        let ka = self.vars[ra.0 as usize].kind;
        let kb = self.vars[rb.0 as usize].kind;

        let merged_kind = match (ka, kb) {
            (VarKind::IntLit, VarKind::FloatLit) | (VarKind::FloatLit, VarKind::IntLit) => {
                return Err(Box::new((Ty::I32, Ty::F64)));
            }
            (VarKind::IntLit, _) | (_, VarKind::IntLit) => VarKind::IntLit,
            (VarKind::FloatLit, _) | (_, VarKind::FloatLit) => VarKind::FloatLit,
            (VarKind::General, VarKind::General) => VarKind::General,
        };

        let merged_constraints: BTreeSet<Constraint> = self.vars[ra.0 as usize]
            .constraints
            .union(&self.vars[rb.0 as usize].constraints)
            .cloned()
            .collect();

        // Point `rb` -> `ra` so earlier-allocated variables stay root.
        self.vars[ra.0 as usize].kind = merged_kind;
        self.vars[ra.0 as usize].constraints = merged_constraints;
        self.vars[rb.0 as usize].bound = Some(Ty::Var(ra));
        Ok(())
    }

    fn bind_var(&mut self, v: TyVarId, target: Ty) -> Result<(), Box<(Ty, Ty)>> {
        let root = self.find_root(v);
        if self.occurs_in(root, &target) {
            return Err(Box::new((Ty::Var(root), target)));
        }
        let kind = self.vars[root.0 as usize].kind;
        match kind {
            VarKind::IntLit => {
                if !target.is_integer() && !matches!(target, Ty::TypeParam { .. }) {
                    return Err(Box::new((Ty::I32, target)));
                }
            }
            VarKind::FloatLit => {
                if !target.is_float() && !matches!(target, Ty::TypeParam { .. }) {
                    return Err(Box::new((Ty::F64, target)));
                }
            }
            VarKind::General => {}
        }
        self.vars[root.0 as usize].bound = Some(target);
        Ok(())
    }

    /// Assigns a concrete/generalized type to `root` without kind checks (used during final
    /// defaulting and generalization).
    pub(crate) fn force_bind(&mut self, v: TyVarId, target: Ty) {
        let root = self.find_root(v);
        self.vars[root.0 as usize].bound = Some(target);
    }

    /// Defaults all remaining unbound `IntLit` vars to `I32` and `FloatLit` vars to `F64`.
    pub(crate) fn default_literal_vars(&mut self) {
        for idx in 0..self.vars.len() {
            if self.vars[idx].bound.is_none() {
                match self.vars[idx].kind {
                    VarKind::IntLit => self.vars[idx].bound = Some(Ty::I32),
                    VarKind::FloatLit => self.vars[idx].bound = Some(Ty::F64),
                    VarKind::General => {}
                }
            }
        }
    }

    /// Lowers a resolved [`Ty`] to [`BirType`], defaulting unresolved literal vars to `i32`/`f64`.
    pub(crate) fn lower_to_bir(&self, ty: &Ty) -> BirType {
        match self.resolve_shallow(ty) {
            Ty::Var(v) => match self.var_kind(v) {
                VarKind::IntLit => BirType::int(),
                VarKind::FloatLit => BirType::F64,
                VarKind::General => BirType::Unit,
            },
            Ty::Unit | Ty::Error => BirType::Unit,
            Ty::Never => BirType::Never,
            Ty::Bool => BirType::Bool,
            Ty::I8 => BirType::I8,
            Ty::I16 => BirType::I16,
            Ty::I32 => BirType::I32,
            Ty::I64 => BirType::I64,
            Ty::Isize => BirType::Isize,
            Ty::U8 => BirType::U8,
            Ty::U16 => BirType::U16,
            Ty::U32 => BirType::U32,
            Ty::U64 => BirType::U64,
            Ty::Usize => BirType::Usize,
            Ty::F32 => BirType::F32,
            Ty::F64 => BirType::F64,
            Ty::Char => BirType::Char,
            Ty::Str => BirType::Str,
            Ty::Option(inner) => BirType::option(self.lower_to_bir(&inner)),
            Ty::Result { ok, err } => {
                BirType::result(self.lower_to_bir(&ok), self.lower_to_bir(&err))
            }
            Ty::Tuple(elems) => BirType::Tuple(elems.iter().map(|e| self.lower_to_bir(e)).collect()),
            Ty::List(elem) => BirType::list(self.lower_to_bir(&elem)),
            Ty::Dict { key, value } => {
                BirType::dict(self.lower_to_bir(&key), self.lower_to_bir(&value))
            }
            Ty::Range(elem) => {
                let inner = self.lower_to_bir(&elem);
                BirType::Opaque(format!("Range<{}>", format_type(&inner)))
            }
            Ty::Struct { id, name, args, .. } => BirType::Struct {
                id,
                name,
                type_args: args.iter().map(|a| self.lower_to_bir(a)).collect(),
            },
            Ty::Enum { id, name, args, .. } => BirType::Enum {
                id,
                name,
                type_args: args.iter().map(|a| self.lower_to_bir(a)).collect(),
            },
            Ty::TypeParam { id, name } => BirType::TypeParam { id, name },
            Ty::FnPtr { params, ret, err } => {
                let ret_bir = self.lower_to_bir(&ret);
                let eff_ret = match err {
                    Some(e) => BirType::result(ret_bir, self.lower_to_bir(&e)),
                    None => ret_bir,
                };
                BirType::FnPtr {
                    params: params.iter().map(|p| self.lower_to_bir(p)).collect(),
                    ret: Box::new(eff_ret),
                }
            }
            Ty::SmartPtr { kind, inner } => BirType::smart_ptr(kind, self.lower_to_bir(&inner)),
            Ty::Future(inner) => BirType::future(self.lower_to_bir(&inner)),
            Ty::Named { name, args } => BirType::Named {
                name,
                type_args: args.iter().map(|a| self.lower_to_bir(a)).collect(),
            },
            Ty::Opaque(name) => BirType::Opaque(name),
        }
    }

    /// Validates all recorded unsuffixed integer literals against their final resolved integer
    /// types, emitting `E0004` on overflow.
    pub(crate) fn validate_int_literals(&self, diags: &mut DiagnosticBag) {
        for lit in &self.pending_int_lits {
            let resolved = self.resolve_shallow(&Ty::Var(lit.var));
            let target = match resolved {
                Ty::Var(v) if self.var_kind(v) == VarKind::IntLit => Ty::I32,
                other => other,
            };
            if target.is_integer() && !int_fits_type(lit.magnitude, lit.negated, &target) {
                let display_lit = if lit.negated {
                    format!("-{}", lit.raw)
                } else {
                    lit.raw.clone()
                };
                diags.emit(
                    Diagnostic::error(
                        codes::E0004,
                        format!(
                            "integer literal `{display_lit}` overflows type `{}`",
                            target.display_name()
                        ),
                    )
                    .with_primary_label(
                        lit.span,
                        format!("value out of range for `{}`", target.display_name()),
                    ),
                );
            }
        }
    }
}

/// Parses a Baguette integer literal (with optional radix prefix, `_` separators, and optional
/// type suffix like `i64`/`u8`).
pub(crate) fn parse_int_literal(raw: &str) -> Result<(u128, Option<Ty>), String> {
    const SUFFIXES: &[(&str, Ty)] = &[
        ("isize", Ty::Isize),
        ("usize", Ty::Usize),
        ("i16", Ty::I16),
        ("i32", Ty::I32),
        ("i64", Ty::I64),
        ("u16", Ty::U16),
        ("u32", Ty::U32),
        ("u64", Ty::U64),
        ("i8", Ty::I8),
        ("u8", Ty::U8),
    ];

    let mut body = raw;
    let mut suffix_ty = None;
    for (suf, ty) in SUFFIXES {
        if let Some(stripped) = raw.strip_suffix(suf) {
            // Avoid stripping suffix inside hex digits (`0x1i8` isn't valid hex, `0xf` doesn't match).
            if !stripped.is_empty() {
                body = stripped;
                suffix_ty = Some(ty.clone());
                break;
            }
        }
    }

    let cleaned: String = body.chars().filter(|&c| c != '_').collect();
    let (radix, digits) = if let Some(d) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        (16, d)
    } else if let Some(d) = cleaned
        .strip_prefix("0b")
        .or_else(|| cleaned.strip_prefix("0B"))
    {
        (2, d)
    } else if let Some(d) = cleaned
        .strip_prefix("0o")
        .or_else(|| cleaned.strip_prefix("0O"))
    {
        (8, d)
    } else {
        (10, cleaned.as_str())
    };

    let mag = u128::from_str_radix(digits, radix)
        .map_err(|_| format!("invalid integer literal `{raw}`"))?;
    Ok((mag, suffix_ty))
}

/// Parses a float literal suffix (`f32` or `f64`), if any.
pub(crate) fn parse_float_suffix(raw: &str) -> Option<Ty> {
    if raw.ends_with("f32") {
        Some(Ty::F32)
    } else if raw.ends_with("f64") {
        Some(Ty::F64)
    } else {
        None
    }
}

/// Returns `true` if `(+/-) magnitude` fits inside the concrete integer type `ty`.
pub(crate) fn int_fits_type(magnitude: u128, negated: bool, ty: &Ty) -> bool {
    if negated {
        match ty {
            Ty::I8 => magnitude <= (i8::MIN as i128).unsigned_abs(),
            Ty::I16 => magnitude <= (i16::MIN as i128).unsigned_abs(),
            Ty::I32 => magnitude <= (i32::MIN as i128).unsigned_abs(),
            Ty::I64 => magnitude <= (i64::MIN as i128).unsigned_abs(),
            Ty::Isize => magnitude <= (isize::MIN as i128).unsigned_abs(),
            // Unsigned types cannot hold negative values (except -0).
            Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::Usize => magnitude == 0,
            _ => true,
        }
    } else {
        match ty {
            Ty::I8 => magnitude <= i8::MAX as u128,
            Ty::I16 => magnitude <= i16::MAX as u128,
            Ty::I32 => magnitude <= i32::MAX as u128,
            Ty::I64 => magnitude <= i64::MAX as u128,
            Ty::Isize => magnitude <= isize::MAX as u128,
            Ty::U8 => magnitude <= u8::MAX as u128,
            Ty::U16 => magnitude <= u16::MAX as u128,
            Ty::U32 => magnitude <= u32::MAX as u128,
            Ty::U64 => magnitude <= u64::MAX as u128,
            Ty::Usize => magnitude <= usize::MAX as u128,
            _ => true,
        }
    }
}

/// Checks whether a concrete [`Ty`] satisfies an inferred built-in trait bound.
pub(crate) fn concrete_satisfies_trait(
    ty: &Ty,
    trait_name: &str,
    struct_protocols: &HashMap<DefId, Vec<String>>,
) -> bool {
    match ty {
        Ty::Error | Ty::Never | Ty::TypeParam { .. } | Ty::Var(_) => true,
        Ty::Struct { def_id, .. } | Ty::Enum { def_id, .. } => {
            if matches!(
                trait_name,
                "Debug" | "Clone" | "PartialEq" | "Eq" | "PartialOrd" | "Ord" | "Hash"
            ) {
                return true;
            }
            struct_protocols
                .get(def_id)
                .is_some_and(|ps| ps.iter().any(|p| p == trait_name))
        }
        _ => match trait_name {
            "Add" => ty.is_numeric() || matches!(ty, Ty::Str),
            "Sub" | "Mul" | "Div" | "Rem" => ty.is_numeric(),
            "Neg" => ty.is_signed_int() || ty.is_float(),
            "BitAnd" | "BitOr" | "BitXor" | "Shl" | "Shr" => {
                ty.is_integer() || matches!(ty, Ty::Bool)
            }
            "PartialEq" => true,
            "Eq" => !ty.is_float(),
            "PartialOrd" => {
                ty.is_numeric() || matches!(ty, Ty::Bool | Ty::Char | Ty::Str | Ty::Unit)
            }
            "Ord" => ty.is_integer() || matches!(ty, Ty::Bool | Ty::Char | Ty::Str | Ty::Unit),
            "Display" => {
                ty.is_numeric() || matches!(ty, Ty::Bool | Ty::Char | Ty::Str)
            }
            "Debug" | "Clone" => true,
            "Copy" => ty.is_numeric() || matches!(ty, Ty::Bool | Ty::Char | Ty::Unit),
            "Hash" => {
                ty.is_integer() || matches!(ty, Ty::Bool | Ty::Char | Ty::Str | Ty::Unit)
            }
            "Index" => matches!(ty, Ty::List(_) | Ty::Dict { .. } | Ty::Str),
            "IntoIterator" | "Iterator" => {
                matches!(ty, Ty::List(_) | Ty::Dict { .. } | Ty::Range(_) | Ty::Str)
            }
            _ => true,
        },
    }
}
