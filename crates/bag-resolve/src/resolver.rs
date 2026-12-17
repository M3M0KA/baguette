//! Two-pass lexical name, scope, and item resolution implementation.

use std::collections::HashMap;

use bag_ast::{
    AstArena, Block, CompClause, ConstDecl, EnumDecl, ExceptClause, ExprId, ExprKind, FnDecl,
    FStringSegment, GenericParam, ImplDecl, ImportDecl, ImportKind, ItemId, ItemKind, MatchArm,
    Module, Param, PatternId, PatternKind, ProtocolDecl, StmtId, StmtKind, StructDecl, Symbol,
    TypeAliasDecl, TypeId, TypeKind, VariantFields, Visibility, WithItem,
};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_span::Span;
use bag_std_registry::StdRegistry;

use crate::{DefId, DefKind, ImportTarget, ResolvedModule};

/// Value + type builtins (can appear in both expression and type positions).
const DUAL_BUILTINS: &[&str] = &[
    "int", "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize", "f32", "f64",
    "float", "bool", "char", "str", "list", "dict", "Option", "Result",
];

/// Value-only builtins (functions and constructors).
const VALUE_BUILTINS: &[&str] = &[
    "print", "println", "eprint", "eprintln", "len", "range", "abs", "min", "max", "sum", "assert",
    "panic", "todo", "dbg", "Some", "None", "Ok", "Err",
];

/// Type-only builtins (standard protocols/traits and container aliases).
const TYPE_BUILTINS: &[&str] = &[
    "List",
    "Dict",
    "Vec",
    "HashMap",
    "String",
    "Box",
    "Rc",
    "Arc",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "Neg",
    "BitAnd",
    "BitOr",
    "BitXor",
    "Shl",
    "Shr",
    "Eq",
    "PartialEq",
    "Ord",
    "PartialOrd",
    "Display",
    "Debug",
    "Clone",
    "Copy",
    "Default",
    "Hash",
    "Iterator",
    "IntoIterator",
    "Send",
    "Sync",
    "From",
    "Into",
    "Index",
    "Error",
    "Fn",
    "FnMut",
    "FnOnce",
    "Future",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ScopeKind {
    Builtin,
    Module,
    TypeParams,
    FnBody,
    Block,
}

#[derive(Clone, Debug)]
struct Scope {
    kind: ScopeKind,
    values: HashMap<Symbol, DefId>,
    types: HashMap<Symbol, DefId>,
}

impl Scope {
    fn new(kind: ScopeKind) -> Self {
        Self {
            kind,
            values: HashMap::new(),
            types: HashMap::new(),
        }
    }
}

pub(crate) struct Resolver<'a> {
    arena: &'a AstArena,
    diags: &'a mut DiagnosticBag,
    out: ResolvedModule,
    scopes: Vec<Scope>,
    /// `enum_def_id -> (variant_symbol -> variant_def_id)`
    enum_variants: HashMap<DefId, HashMap<Symbol, DefId>>,
    /// `variant_symbol -> Vec<variant_def_id>` for unqualified match pattern lookup.
    variants_by_name: HashMap<Symbol, Vec<DefId>>,
    /// `type_def_id -> (method_symbol -> method_def_id)`
    type_methods: HashMap<DefId, HashMap<Symbol, DefId>>,
    /// Enclosing `fn` or `method` definition id.
    current_fn: Option<DefId>,
    /// Active `self` parameter `DefId` when inside a method with `self`.
    current_self_param: Option<DefId>,
    /// Active `Self` type `DefId` when inside a struct/enum/protocol/impl.
    current_self_type: Option<DefId>,
    /// Current loop nesting depth (reset inside functions, lambdas, and `spawn`).
    loop_depth: usize,
    /// Well-known `None` builtin `DefId`, if interned/allocated.
    none_builtin: Option<DefId>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(arena: &'a AstArena, diags: &'a mut DiagnosticBag) -> Self {
        let mut r = Self {
            arena,
            diags,
            out: ResolvedModule::default(),
            scopes: vec![Scope::new(ScopeKind::Builtin)],
            enum_variants: HashMap::new(),
            variants_by_name: HashMap::new(),
            type_methods: HashMap::new(),
            current_fn: None,
            current_self_param: None,
            current_self_type: None,
            loop_depth: 0,
            none_builtin: None,
        };
        r.register_builtins();
        r
    }

    pub(crate) fn resolve_module(mut self, module: &Module) -> ResolvedModule {
        self.push_scope(ScopeKind::Module);

        // Pass 1: register all top-level items, struct fields/methods, enum variants/methods,
        // protocol methods, and imports so forward references & mutual recursion work.
        for &item_id in &module.items {
            self.collect_item(item_id, true);
        }

        // Pass 1.5: resolve impl targets and register impl methods on their target types.
        for &item_id in &module.items {
            if let ItemKind::Impl(impl_decl) = &self.arena.item(item_id).kind {
                self.collect_impl_methods(impl_decl);
            }
        }

        // Pass 2: resolve signatures, type annotations, and bodies.
        for &item_id in &module.items {
            self.resolve_item(item_id);
        }

        self.pop_scope();
        self.out
    }

    fn register_builtins(&mut self) {
        for &name in DUAL_BUILTINS {
            let sym = self.arena.interner.get(name);
            let id = self
                .out
                .alloc_def(name, sym, DefKind::Builtin, None, true, Span::dummy());
            if let Some(s) = sym {
                self.scopes[0].values.insert(s, id);
                self.scopes[0].types.insert(s, id);
            }
        }

        for &name in VALUE_BUILTINS {
            let sym = self.arena.interner.get(name);
            let id = self
                .out
                .alloc_def(name, sym, DefKind::Builtin, None, true, Span::dummy());
            if name == "None" {
                self.none_builtin = Some(id);
            }
            if let Some(s) = sym {
                self.scopes[0].values.insert(s, id);
            }
        }

        for &name in TYPE_BUILTINS {
            let sym = self.arena.interner.get(name);
            let id = self
                .out
                .alloc_def(name, sym, DefKind::Builtin, None, true, Span::dummy());
            if let Some(s) = sym {
                self.scopes[0].types.insert(s, id);
            }
        }

        // Register all standard error types from `StdRegistry` (IoError, JsonError, ParseError, ...)
        // in both value & type namespaces so `raises E`, `except E`, and `E.new(...)` work globally.
        for err_name in StdRegistry::global().standard_error_names() {
            let sym = self.arena.interner.get(err_name);
            let id =
                self.out
                    .alloc_def(err_name, sym, DefKind::Builtin, None, true, Span::dummy());
            if let Some(s) = sym {
                self.scopes[0].values.insert(s, id);
                self.scopes[0].types.insert(s, id);
            }
        }
    }

    fn push_scope(&mut self, kind: ScopeKind) {
        self.scopes.push(Scope::new(kind));
    }

    fn pop_scope(&mut self) {
        debug_assert!(self.scopes.len() > 1, "cannot pop builtin scope");
        self.scopes.pop();
    }

    fn current_scope_mut(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("scope stack non-empty")
    }

    fn lookup_value(&self, sym: Symbol) -> Option<DefId> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.values.get(&sym) {
                return Some(id);
            }
        }
        None
    }

    fn lookup_type(&self, sym: Symbol) -> Option<DefId> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.types.get(&sym) {
                return Some(id);
            }
        }
        None
    }

    /// Searches only the local/parameter scopes belonging to the current function (stopping at
    /// `ScopeKind::FnBody` inclusive), to decide whether `x = expr` reassigns an existing local
    /// or introduces a new one.
    fn lookup_current_fn_local(&self, sym: Symbol) -> Option<DefId> {
        for scope in self.scopes.iter().rev() {
            match scope.kind {
                ScopeKind::Block => {
                    if let Some(&id) = scope.values.get(&sym) {
                        let kind = self.out.def(id).kind;
                        if matches!(kind, DefKind::Local | DefKind::Param) {
                            return Some(id);
                        }
                    }
                }
                ScopeKind::FnBody => {
                    if let Some(&id) = scope.values.get(&sym) {
                        let kind = self.out.def(id).kind;
                        if matches!(kind, DefKind::Local | DefKind::Param) {
                            return Some(id);
                        }
                    }
                    break;
                }
                ScopeKind::TypeParams | ScopeKind::Module | ScopeKind::Builtin => break,
            }
        }
        None
    }

    fn emit_duplicate(&mut self, sym: Symbol, new_span: Span, prev_id: DefId) {
        let name = self.arena.resolve(sym);
        let prev_span = self.out.def(prev_id).span;
        let mut diag = Diagnostic::error(
            codes::E0201,
            format!("duplicate definition of `{name}` in the same scope"),
        )
        .with_primary_label(new_span, format!("`{name}` redefined here"));
        if !prev_span.is_dummy() {
            diag = diag.with_secondary_label(prev_span, format!("previous definition of `{name}`"));
        }
        self.diags.emit(diag);
    }

    fn emit_unresolved(&mut self, kind_label: &str, name: &str, span: Span) {
        self.diags.emit(
            Diagnostic::error(
                codes::E0200,
                format!("cannot find {kind_label} `{name}` in this scope"),
            )
            .with_primary_label(span, format!("unresolved {kind_label} `{name}`")),
        );
    }

    fn bind_value_checked(&mut self, sym: Symbol, id: DefId, span: Span) {
        if let Some(&prev) = self.current_scope_mut().values.get(&sym) {
            self.emit_duplicate(sym, span, prev);
            return;
        }
        self.current_scope_mut().values.insert(sym, id);
    }

    fn bind_type_checked(&mut self, sym: Symbol, id: DefId, span: Span) {
        if let Some(&prev) = self.current_scope_mut().types.get(&sym) {
            self.emit_duplicate(sym, span, prev);
            return;
        }
        self.current_scope_mut().types.insert(sym, id);
    }

    fn alloc_named_def(
        &mut self,
        sym: Symbol,
        kind: DefKind,
        parent: Option<DefId>,
        vis: Visibility,
        span: Span,
    ) -> DefId {
        let name = self.arena.resolve(sym).to_owned();
        self.out
            .alloc_def(name, Some(sym), kind, parent, vis.is_pub(), span)
    }

    // =========================================================================
    // Pass 1: Item Collection
    // =========================================================================

    fn collect_item(&mut self, item_id: ItemId, is_top_level: bool) {
        let item = self.arena.item(item_id);
        let item_span = item.span;

        match &item.kind {
            ItemKind::Fn(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::Fn,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_value_checked(decl.name, id, decl.span);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
            }
            ItemKind::Struct(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::Struct,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_type_checked(decl.name, id, decl.span);
                // Structs are also callable constructors in value position.
                self.current_scope_mut().values.entry(decl.name).or_insert(id);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
                self.collect_struct_members(id, decl);
            }
            ItemKind::Enum(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::Enum,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_type_checked(decl.name, id, decl.span);
                // Enums can be referenced in value position (`MathError.DivZero`).
                self.current_scope_mut().values.entry(decl.name).or_insert(id);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
                self.collect_enum_members(id, decl);
            }
            ItemKind::Protocol(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::Protocol,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_type_checked(decl.name, id, decl.span);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
                self.collect_methods(id, &decl.methods);
            }
            ItemKind::TypeAlias(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::TypeAlias,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_type_checked(decl.name, id, decl.span);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
            }
            ItemKind::Const(decl) => {
                let id = self.alloc_named_def(
                    decl.name,
                    DefKind::Const,
                    self.current_fn,
                    decl.vis,
                    decl.span,
                );
                self.out.item_defs.insert(item_id, id);
                self.bind_value_checked(decl.name, id, decl.span);
                if is_top_level {
                    self.out.top_level_defs.entry(decl.name).or_insert(id);
                }
            }
            ItemKind::Import(decl) => {
                self.collect_import(item_id, decl, is_top_level, item_span);
            }
            ItemKind::Impl(_) | ItemKind::InlineRust { .. } | ItemKind::Error => {}
        }
    }

    fn collect_struct_members(&mut self, struct_id: DefId, decl: &StructDecl) {
        let mut seen_fields: HashMap<Symbol, DefId> = HashMap::new();
        for field in &decl.fields {
            let fid = self.alloc_named_def(
                field.name,
                DefKind::Field,
                Some(struct_id),
                field.vis,
                field.span,
            );
            self.out.decl_defs.insert(field.span, fid);
            if let Some(&prev) = seen_fields.get(&field.name) {
                self.emit_duplicate(field.name, field.span, prev);
            } else {
                seen_fields.insert(field.name, fid);
            }
        }
        self.collect_methods(struct_id, &decl.methods);
    }

    fn collect_enum_members(&mut self, enum_id: DefId, decl: &EnumDecl) {
        let mut variants: HashMap<Symbol, DefId> = HashMap::new();
        for variant in &decl.variants {
            let vid = self.alloc_named_def(
                variant.name,
                DefKind::Variant,
                Some(enum_id),
                decl.vis,
                variant.span,
            );
            self.out.decl_defs.insert(variant.span, vid);
            if let Some(&prev) = variants.get(&variant.name) {
                self.emit_duplicate(variant.name, variant.span, prev);
            } else {
                variants.insert(variant.name, vid);
                self.variants_by_name
                    .entry(variant.name)
                    .or_default()
                    .push(vid);
            }

            if let VariantFields::Struct(fields) = &variant.fields {
                let mut seen: HashMap<Symbol, DefId> = HashMap::new();
                for f in fields {
                    let fid = self.alloc_named_def(
                        f.name,
                        DefKind::Field,
                        Some(vid),
                        f.vis,
                        f.span,
                    );
                    self.out.decl_defs.insert(f.span, fid);
                    if let Some(&prev) = seen.get(&f.name) {
                        self.emit_duplicate(f.name, f.span, prev);
                    } else {
                        seen.insert(f.name, fid);
                    }
                }
            }
        }
        self.enum_variants.insert(enum_id, variants);
        self.collect_methods(enum_id, &decl.methods);
    }

    fn collect_methods(&mut self, owner_id: DefId, methods: &[FnDecl]) {
        for method in methods {
            let mid = self.alloc_named_def(
                method.name,
                DefKind::Method,
                Some(owner_id),
                method.vis,
                method.span,
            );
            self.out.decl_defs.insert(method.span, mid);
            let table = self.type_methods.entry(owner_id).or_default();
            if let Some(&prev) = table.get(&method.name) {
                self.emit_duplicate(method.name, method.span, prev);
            } else {
                table.insert(method.name, mid);
            }
        }
    }

    fn collect_import(
        &mut self,
        item_id: ItemId,
        decl: &ImportDecl,
        is_top_level: bool,
        item_span: Span,
    ) {
        let registry = StdRegistry::global();
        match &decl.kind {
            ImportKind::Module { path, alias } => {
                // `import a.b` binds `a` (so `a.b.f()` resolves); `import a.b as c` binds `c`.
                let Some(&bound_sym) = alias.as_ref().or_else(|| path.first()) else {
                    self.diags.emit(
                        Diagnostic::error(codes::E0202, "empty import path")
                            .with_primary_label(decl.span, "expected module path"),
                    );
                    return;
                };
                let segs: Vec<String> = path
                    .iter()
                    .map(|&s| self.arena.resolve(s).to_owned())
                    .collect();

                let target = if segs[0] == "std" {
                    if alias.is_some() && segs.len() >= 2 {
                        ImportTarget::StdModule {
                            module: segs[1].clone(),
                        }
                    } else {
                        ImportTarget::StdRoot
                    }
                } else if segs[0] == "rust" {
                    if alias.is_some() && segs.len() >= 2 {
                        ImportTarget::RustCrate {
                            crate_name: segs[1].clone(),
                            subpath: segs[2..].to_vec(),
                        }
                    } else {
                        ImportTarget::RustRoot
                    }
                } else if segs.len() == 1 && registry.get_module(&segs[0]).is_some() {
                    ImportTarget::StdModule {
                        module: segs[0].clone(),
                    }
                } else {
                    ImportTarget::LocalModule { path: segs }
                };

                // Allow multiple `import std.<mod>` or `import rust.<crate>` in the same scope
                // without triggering E0201 duplicate binding on the shared namespace root.
                if matches!(target, ImportTarget::StdRoot | ImportTarget::RustRoot) {
                    if let Some(&prev_id) = self.current_scope_mut().values.get(&bound_sym) {
                        if self.out.import_targets.get(&prev_id) == Some(&target) {
                            self.out.item_defs.insert(item_id, prev_id);
                            return;
                        }
                    }
                }

                let id = self.alloc_named_def(
                    bound_sym,
                    DefKind::Import,
                    self.current_fn,
                    Visibility::Private,
                    decl.span,
                );
                self.out.import_targets.insert(id, target);
                self.out.item_defs.insert(item_id, id);
                self.bind_value_checked(bound_sym, id, decl.span);
                self.current_scope_mut()
                    .types
                    .entry(bound_sym)
                    .or_insert(id);
                if is_top_level {
                    self.out.top_level_defs.entry(bound_sym).or_insert(id);
                }
            }
            ImportKind::From {
                path,
                items,
                wildcard,
            } => {
                if path.is_empty() {
                    self.diags.emit(
                        Diagnostic::error(codes::E0202, "empty `from` import path")
                            .with_primary_label(decl.span, "expected module path"),
                    );
                    return;
                }
                let segs: Vec<String> = path
                    .iter()
                    .map(|&s| self.arena.resolve(s).to_owned())
                    .collect();

                let std_mod_name: Option<String> = if segs[0] == "std" && segs.len() >= 2 {
                    Some(segs[1].clone())
                } else if segs.len() == 1 && registry.get_module(&segs[0]).is_some() {
                    Some(segs[0].clone())
                } else {
                    None
                };

                if *wildcard {
                    let mod_name = segs.join(".");
                    let id = self.out.alloc_def(
                        format!("{mod_name}.*"),
                        None,
                        DefKind::Import,
                        self.current_fn,
                        false,
                        item_span,
                    );
                    self.out.item_defs.insert(item_id, id);
                    if let Some(ref smod) = std_mod_name {
                        if let Some(spec) = registry.get_module(smod) {
                            let mut names: Vec<String> = Vec::new();
                            for f in &spec.functions {
                                names.push(f.name.clone());
                            }
                            for c in &spec.consts {
                                names.push(c.name.clone());
                            }
                            for t in &spec.types {
                                // Never let wildcard imports shadow builtin primitive/container types
                                // (e.g. `str`, `List`, `Dict`, `Option`) registered as extension specs.
                                if !DUAL_BUILTINS.contains(&t.name.as_str())
                                    && !TYPE_BUILTINS.contains(&t.name.as_str())
                                {
                                    names.push(t.name.clone());
                                }
                            }
                            for item_name in names {
                                if let Some(sym) = self.arena.interner.get(&item_name) {
                                    let wid = self.out.alloc_def(
                                        item_name.clone(),
                                        Some(sym),
                                        DefKind::Import,
                                        self.current_fn,
                                        false,
                                        item_span,
                                    );
                                    self.out.import_targets.insert(
                                        wid,
                                        ImportTarget::StdItem {
                                            module: smod.clone(),
                                            item: item_name,
                                        },
                                    );
                                    self.current_scope_mut().values.entry(sym).or_insert(wid);
                                    self.current_scope_mut().types.entry(sym).or_insert(wid);
                                    if is_top_level {
                                        self.out.top_level_defs.entry(sym).or_insert(wid);
                                    }
                                }
                            }
                        }
                    }
                }
                for (idx, imp) in items.iter().enumerate() {
                    let bound_sym = imp.alias.unwrap_or(imp.name);
                    let orig_name = self.arena.resolve(imp.name).to_owned();
                    let target = if let Some(ref smod) = std_mod_name {
                        ImportTarget::StdItem {
                            module: smod.clone(),
                            item: orig_name,
                        }
                    } else if segs[0] == "rust" && segs.len() >= 2 {
                        ImportTarget::RustItem {
                            crate_name: segs[1].clone(),
                            subpath: segs[2..].to_vec(),
                            item: orig_name,
                        }
                    } else {
                        ImportTarget::LocalItem {
                            path: segs.clone(),
                            item: orig_name,
                        }
                    };
                    let id = self.alloc_named_def(
                        bound_sym,
                        DefKind::Import,
                        self.current_fn,
                        Visibility::Private,
                        imp.span,
                    );
                    self.out.import_targets.insert(id, target);
                    self.out.decl_defs.insert(imp.span, id);
                    if idx == 0 {
                        self.out.item_defs.entry(item_id).or_insert(id);
                    }
                    self.bind_value_checked(bound_sym, id, imp.span);
                    self.current_scope_mut()
                        .types
                        .entry(bound_sym)
                        .or_insert(id);
                    if is_top_level {
                        self.out.top_level_defs.entry(bound_sym).or_insert(id);
                    }
                }
            }
        }
    }

    fn collect_impl_methods(&mut self, decl: &ImplDecl) {
        let target_def = self.peek_target_type_def(decl.target);
        for method in &decl.methods {
            let mid = self.alloc_named_def(
                method.name,
                DefKind::Method,
                target_def,
                method.vis,
                method.span,
            );
            self.out.decl_defs.insert(method.span, mid);
            if let Some(owner) = target_def {
                let table = self.type_methods.entry(owner).or_default();
                if let Some(&prev) = table.get(&method.name) {
                    // Only report duplicate if it's another inherent impl or same owner collision.
                    if decl.protocol.is_none() {
                        self.emit_duplicate(method.name, method.span, prev);
                    }
                } else {
                    table.insert(method.name, mid);
                }
            }
        }
    }

    fn peek_target_type_def(&self, ty_id: TypeId) -> Option<DefId> {
        match &self.arena.ty(ty_id).kind {
            TypeKind::Named { path, .. } if path.len() == 1 => self.lookup_type(path[0]),
            _ => None,
        }
    }

    // =========================================================================
    // Pass 2: Full Item & Body Resolution
    // =========================================================================

    fn resolve_item(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id);
        match &item.kind {
            ItemKind::Fn(decl) => {
                let fn_id = self.out.item_defs.get(&item_id).copied();
                self.resolve_fn_decl(decl, fn_id, false);
            }
            ItemKind::Struct(decl) => {
                let struct_id = self.out.item_defs.get(&item_id).copied();
                self.resolve_struct_decl(decl, struct_id);
            }
            ItemKind::Enum(decl) => {
                let enum_id = self.out.item_defs.get(&item_id).copied();
                self.resolve_enum_decl(decl, enum_id);
            }
            ItemKind::Protocol(decl) => {
                let proto_id = self.out.item_defs.get(&item_id).copied();
                self.resolve_protocol_decl(decl, proto_id);
            }
            ItemKind::Impl(decl) => {
                self.resolve_impl_decl(decl);
            }
            ItemKind::TypeAlias(decl) => {
                let alias_id = self.out.item_defs.get(&item_id).copied();
                self.resolve_type_alias(decl, alias_id);
            }
            ItemKind::Const(decl) => {
                self.resolve_const_decl(decl);
            }
            ItemKind::Import(_) | ItemKind::InlineRust { .. } | ItemKind::Error => {}
        }
    }

    fn bind_generic_params(&mut self, generics: &[GenericParam], owner: Option<DefId>) {
        let mut gp_ids = Vec::with_capacity(generics.len());
        for gp in generics {
            let gid = self.alloc_named_def(
                gp.name,
                DefKind::TypeParam,
                owner,
                Visibility::Private,
                gp.span,
            );
            self.out.decl_defs.insert(gp.span, gid);
            self.bind_type_checked(gp.name, gid, gp.span);
            gp_ids.push(gid);
        }
        // Resolve bounds after all type params are in scope (for recursive bounds like `T: Eq[U]`).
        for gp in generics {
            for &bound_ty in &gp.bounds {
                self.resolve_type(bound_ty);
            }
        }
    }

    fn resolve_struct_decl(&mut self, decl: &StructDecl, struct_id: Option<DefId>) {
        let prev_self_ty = self.current_self_type;
        self.current_self_type = struct_id;

        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, struct_id);

        for &proto_ty in &decl.protocols {
            self.resolve_type(proto_ty);
        }
        for field in &decl.fields {
            if let Some(ty_id) = field.ty {
                self.resolve_type(ty_id);
            }
            if let Some(default_expr) = field.default {
                self.resolve_expr(default_expr);
            }
        }
        for method in &decl.methods {
            let mid = self.out.decl_defs.get(&method.span).copied();
            self.resolve_fn_decl(method, mid, true);
        }

        self.pop_scope();
        self.current_self_type = prev_self_ty;
    }

    fn resolve_enum_decl(&mut self, decl: &EnumDecl, enum_id: Option<DefId>) {
        let prev_self_ty = self.current_self_type;
        self.current_self_type = enum_id;

        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, enum_id);

        for variant in &decl.variants {
            match &variant.fields {
                VariantFields::Unit => {}
                VariantFields::Tuple(fields) => {
                    for f in fields {
                        self.resolve_type(f.ty);
                    }
                }
                VariantFields::Struct(fields) => {
                    for f in fields {
                        if let Some(ty_id) = f.ty {
                            self.resolve_type(ty_id);
                        }
                        if let Some(def_expr) = f.default {
                            self.resolve_expr(def_expr);
                        }
                    }
                }
            }
        }

        for method in &decl.methods {
            let mid = self.out.decl_defs.get(&method.span).copied();
            self.resolve_fn_decl(method, mid, true);
        }

        self.pop_scope();
        self.current_self_type = prev_self_ty;
    }

    fn resolve_protocol_decl(&mut self, decl: &ProtocolDecl, proto_id: Option<DefId>) {
        let prev_self_ty = self.current_self_type;
        self.current_self_type = proto_id;

        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, proto_id);

        for &sup in &decl.super_protocols {
            self.resolve_type(sup);
        }
        for method in &decl.methods {
            let mid = self.out.decl_defs.get(&method.span).copied();
            self.resolve_fn_decl(method, mid, true);
        }

        self.pop_scope();
        self.current_self_type = prev_self_ty;
    }

    fn resolve_impl_decl(&mut self, decl: &ImplDecl) {
        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, None);

        self.resolve_type(decl.target);
        if let Some(proto_ty) = decl.protocol {
            self.resolve_type(proto_ty);
        }

        let target_def = self.out.type_resolutions.get(&decl.target).copied();
        let prev_self_ty = self.current_self_type;
        self.current_self_type = target_def;

        for method in &decl.methods {
            let mid = self.out.decl_defs.get(&method.span).copied();
            self.resolve_fn_decl(method, mid, true);
        }

        self.current_self_type = prev_self_ty;
        self.pop_scope();
    }

    fn resolve_type_alias(&mut self, decl: &TypeAliasDecl, alias_id: Option<DefId>) {
        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, alias_id);
        self.resolve_type(decl.ty);
        self.pop_scope();
    }

    fn resolve_const_decl(&mut self, decl: &ConstDecl) {
        if let Some(ty_id) = decl.ty {
            self.resolve_type(ty_id);
        }
        let saved_loop = self.loop_depth;
        self.loop_depth = 0;
        self.resolve_expr(decl.value);
        self.loop_depth = saved_loop;
    }

    fn resolve_fn_decl(&mut self, decl: &FnDecl, fn_id: Option<DefId>, allow_self: bool) {
        let saved_fn = self.current_fn;
        let saved_self = self.current_self_param;
        let saved_loop = self.loop_depth;

        self.current_fn = fn_id;
        self.current_self_param = None;
        self.loop_depth = 0;

        self.push_scope(ScopeKind::TypeParams);
        self.bind_generic_params(&decl.generics, fn_id);

        if let Some(sp) = decl.self_param {
            if !allow_self {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0204,
                        "`self` parameter is only allowed in methods",
                    )
                    .with_primary_label(sp.span, "invalid `self` parameter outside a method"),
                );
            }
            let self_sym = self.arena.interner.get("self");
            let self_id = self.out.alloc_def(
                "self",
                self_sym,
                DefKind::SelfParam,
                fn_id,
                false,
                sp.span,
            );
            self.out.decl_defs.insert(sp.span, self_id);
            self.current_self_param = Some(self_id);
        }

        // Resolve parameter types and defaults before entering body scope, then bind params.
        self.push_scope(ScopeKind::FnBody);
        for param in &decl.params {
            self.resolve_param(param, fn_id);
        }

        if let Some(ret_ty) = decl.ret_ty {
            self.resolve_type(ret_ty);
        }
        if let Some(raises_ty) = decl.raises_ty {
            self.resolve_type(raises_ty);
        }

        if let Some(body) = &decl.body {
            self.resolve_block_in_current_scope(body);
        }

        self.pop_scope(); // FnBody
        self.pop_scope(); // TypeParams

        self.current_fn = saved_fn;
        self.current_self_param = saved_self;
        self.loop_depth = saved_loop;
    }

    fn resolve_param(&mut self, param: &Param, owner: Option<DefId>) {
        if let Some(ty_id) = param.ty {
            self.resolve_type(ty_id);
        }
        if let Some(def_expr) = param.default {
            self.resolve_expr(def_expr);
        }
        let pid = self.alloc_named_def(
            param.name,
            DefKind::Param,
            owner,
            Visibility::Private,
            param.span,
        );
        self.out.decl_defs.insert(param.span, pid);
        self.bind_value_checked(param.name, pid, param.span);
    }

    // =========================================================================
    // Blocks & Statements
    // =========================================================================

    fn resolve_block(&mut self, block: &Block) {
        self.push_scope(ScopeKind::Block);
        self.resolve_block_in_current_scope(block);
        self.pop_scope();
    }

    fn resolve_block_in_current_scope(&mut self, block: &Block) {
        // First collect any nested items declared directly in this block so they can mutually
        // reference one another.
        for &stmt_id in &block.stmts {
            if let StmtKind::Item(item_id) = self.arena.stmt(stmt_id).kind {
                self.collect_item(item_id, false);
            }
        }
        for &stmt_id in &block.stmts {
            if let StmtKind::Item(item_id) = self.arena.stmt(stmt_id).kind {
                if let ItemKind::Impl(impl_decl) = &self.arena.item(item_id).kind {
                    self.collect_impl_methods(impl_decl);
                }
            }
        }

        for &stmt_id in &block.stmts {
            self.resolve_stmt(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.resolve_expr(tail);
        }
    }

    fn resolve_stmt(&mut self, stmt_id: StmtId) {
        let stmt = self.arena.stmt(stmt_id);
        let stmt_span = stmt.span;

        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                if let Some(ty_id) = *ty {
                    self.resolve_type(ty_id);
                }
                self.resolve_expr(*value);
                self.resolve_pattern(*pattern, false);
            }
            StmtKind::Assign { target, ty, value } => {
                if let Some(ty_id) = *ty {
                    self.resolve_type(ty_id);
                }
                // Resolve RHS before introducing any new LHS local (`x = x + 1`).
                self.resolve_expr(*value);

                let target_expr = self.arena.expr(*target);
                if let ExprKind::Ident(sym) = target_expr.kind {
                    if let Some(existing_id) = self.lookup_current_fn_local(sym) {
                        // Reassignment to an existing parameter or local variable.
                        self.out.expr_resolutions.insert(*target, existing_id);
                    } else {
                        // First assignment to this name in the current function -> new local!
                        let local_id = self.alloc_named_def(
                            sym,
                            DefKind::Local,
                            self.current_fn,
                            Visibility::Private,
                            target_expr.span,
                        );
                        self.current_scope_mut().values.insert(sym, local_id);
                        self.out.local_intro_stmts.insert(stmt_id, local_id);
                        self.out.expr_resolutions.insert(*target, local_id);
                    }
                } else {
                    self.resolve_expr(*target);
                }
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.resolve_expr(*target);
                self.resolve_expr(*value);
            }
            StmtKind::Expr(expr) => {
                self.resolve_expr(*expr);
            }
            StmtKind::Return(opt_expr) => {
                if let Some(e) = *opt_expr {
                    self.resolve_expr(e);
                }
            }
            StmtKind::Raise(expr) => {
                self.resolve_expr(*expr);
            }
            StmtKind::Break(opt_expr) => {
                if self.loop_depth == 0 {
                    self.diags.emit(
                        Diagnostic::error(codes::E0200, "`break` outside of a loop")
                            .with_primary_label(stmt_span, "`break` is only valid inside a loop"),
                    );
                }
                if let Some(e) = *opt_expr {
                    self.resolve_expr(e);
                }
            }
            StmtKind::Continue => {
                if self.loop_depth == 0 {
                    self.diags.emit(
                        Diagnostic::error(codes::E0200, "`continue` outside of a loop")
                            .with_primary_label(
                                stmt_span,
                                "`continue` is only valid inside a loop",
                            ),
                    );
                }
            }
            StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {}
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.resolve_expr(*cond);
                self.resolve_block(then_block);
                for (elif_cond, elif_block) in elifs {
                    self.resolve_expr(*elif_cond);
                    self.resolve_block(elif_block);
                }
                if let Some(eb) = else_block {
                    self.resolve_block(eb);
                }
            }
            StmtKind::While { cond, body } => {
                self.resolve_expr(*cond);
                self.loop_depth += 1;
                self.resolve_block(body);
                self.loop_depth -= 1;
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                self.resolve_expr(*iter);
                self.push_scope(ScopeKind::Block);
                self.resolve_pattern(*pattern, false);
                self.loop_depth += 1;
                self.resolve_block_in_current_scope(body);
                self.loop_depth -= 1;
                self.pop_scope();
            }
            StmtKind::Match { scrutinee, arms } => {
                self.resolve_expr(*scrutinee);
                for arm in arms {
                    self.resolve_match_arm(arm);
                }
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.resolve_block(body);
                for clause in excepts {
                    self.resolve_except_clause(clause);
                }
                if let Some(fb) = finally {
                    self.resolve_block(fb);
                }
            }
            StmtKind::With { items, body } => {
                self.push_scope(ScopeKind::Block);
                for witem in items {
                    self.resolve_with_item(witem);
                }
                self.resolve_block_in_current_scope(body);
                self.pop_scope();
            }
            StmtKind::Spawn { body } => {
                let saved_loop = self.loop_depth;
                self.loop_depth = 0;
                self.resolve_block(body);
                self.loop_depth = saved_loop;
            }
            StmtKind::Unsafe { body } => {
                self.resolve_block(body);
            }
            StmtKind::Item(item_id) => {
                self.resolve_item(*item_id);
            }
        }
    }

    fn resolve_match_arm(&mut self, arm: &MatchArm) {
        self.push_scope(ScopeKind::Block);
        self.resolve_pattern(arm.pattern, true);
        if let Some(guard) = arm.guard {
            self.resolve_expr(guard);
        }
        self.resolve_block_in_current_scope(&arm.body);
        self.pop_scope();
    }

    fn resolve_except_clause(&mut self, clause: &ExceptClause) {
        if let Some(ty_id) = clause.ty {
            self.resolve_type(ty_id);
        }
        self.push_scope(ScopeKind::Block);
        if let Some(sym) = clause.binding {
            let bid = self.alloc_named_def(
                sym,
                DefKind::Local,
                self.current_fn,
                Visibility::Private,
                clause.span,
            );
            self.out.decl_defs.insert(clause.span, bid);
            self.current_scope_mut().values.insert(sym, bid);
        }
        self.resolve_block_in_current_scope(&clause.body);
        self.pop_scope();
    }

    fn resolve_with_item(&mut self, item: &WithItem) {
        self.resolve_expr(item.expr);
        if let Some(sym) = item.binding {
            let bid = self.alloc_named_def(
                sym,
                DefKind::Local,
                self.current_fn,
                Visibility::Private,
                item.span,
            );
            self.out.decl_defs.insert(item.span, bid);
            self.current_scope_mut().values.insert(sym, bid);
        }
    }

    // =========================================================================
    // Expressions
    // =========================================================================

    fn resolve_expr(&mut self, expr_id: ExprId) {
        let expr = self.arena.expr(expr_id);
        let span = expr.span;

        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::InlineRust(_) | ExprKind::Error => {}
            ExprKind::Ident(sym) => {
                if let Some(def_id) = self.lookup_value(*sym) {
                    self.out.expr_resolutions.insert(expr_id, def_id);
                } else {
                    let name = self.arena.resolve(*sym).to_owned();
                    self.emit_unresolved("value", &name, span);
                }
            }
            ExprKind::SelfExpr => {
                if let Some(self_id) = self.current_self_param {
                    self.out.expr_resolutions.insert(expr_id, self_id);
                } else {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0204,
                            "cannot use `self` outside of a method with a `self` parameter",
                        )
                        .with_primary_label(span, "`self` is not in scope here"),
                    );
                }
            }
            ExprKind::Path(segments) => {
                self.resolve_expr_path(expr_id, segments, span);
            }
            ExprKind::FString(segments) => {
                for seg in segments {
                    if let FStringSegment::Expr { expr, .. } = seg {
                        self.resolve_expr(*expr);
                    }
                }
            }
            ExprKind::Unary { operand, .. } => {
                self.resolve_expr(*operand);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.resolve_expr(*lhs);
                self.resolve_expr(*rhs);
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                self.resolve_expr(*callee);
                for &ta in type_args {
                    self.resolve_type(ta);
                }
                for arg in args {
                    self.resolve_expr(arg.value);
                }
            }
            ExprKind::Field { object, field } => {
                self.resolve_expr(*object);
                // If `object` resolved to an Enum (e.g. `MathError.DivZero`) or a Struct with an
                // associated method (`Point.origin`), resolve this field expression directly.
                if let Some(&obj_def) = self.out.expr_resolutions.get(object) {
                    let obj_kind = self.out.def(obj_def).kind;
                    match obj_kind {
                        DefKind::Enum => {
                            if let Some(vid) = self
                                .enum_variants
                                .get(&obj_def)
                                .and_then(|m| m.get(field))
                                .copied()
                            {
                                self.out.expr_resolutions.insert(expr_id, vid);
                            } else if let Some(mid) = self
                                .type_methods
                                .get(&obj_def)
                                .and_then(|m| m.get(field))
                                .copied()
                            {
                                self.out.expr_resolutions.insert(expr_id, mid);
                            }
                        }
                        DefKind::Struct => {
                            if let Some(mid) = self
                                .type_methods
                                .get(&obj_def)
                                .and_then(|m| m.get(field))
                                .copied()
                            {
                                self.out.expr_resolutions.insert(expr_id, mid);
                            }
                        }
                        DefKind::Import => {
                            self.out.expr_resolutions.insert(expr_id, obj_def);
                        }
                        _ => {}
                    }
                }
            }
            ExprKind::Index { object, index } => {
                self.resolve_expr(*object);
                self.resolve_expr(*index);
            }
            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                self.resolve_expr(*object);
                if let Some(s) = *start {
                    self.resolve_expr(s);
                }
                if let Some(e) = *end {
                    self.resolve_expr(e);
                }
                if let Some(st) = *step {
                    self.resolve_expr(st);
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.resolve_expr(s);
                }
                if let Some(e) = *end {
                    self.resolve_expr(e);
                }
            }
            ExprKind::Tuple(elems) | ExprKind::List(elems) => {
                for &e in elems {
                    self.resolve_expr(e);
                }
            }
            ExprKind::Dict(entries) => {
                for &(k, v) in entries {
                    self.resolve_expr(k);
                    self.resolve_expr(v);
                }
            }
            ExprKind::ListComp { element, clauses } => {
                self.push_scope(ScopeKind::Block);
                self.resolve_comp_clauses(clauses);
                self.resolve_expr(*element);
                self.pop_scope();
            }
            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => {
                self.push_scope(ScopeKind::Block);
                self.resolve_comp_clauses(clauses);
                self.resolve_expr(*key);
                self.resolve_expr(*value);
                self.pop_scope();
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                let saved_loop = self.loop_depth;
                self.loop_depth = 0;
                self.push_scope(ScopeKind::FnBody);
                for p in params {
                    self.resolve_param(p, self.current_fn);
                }
                if let Some(rt) = *ret_ty {
                    self.resolve_type(rt);
                }
                self.resolve_expr(*body);
                self.pop_scope();
                self.loop_depth = saved_loop;
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.resolve_expr(*cond);
                self.resolve_expr(*then_expr);
                self.resolve_expr(*else_expr);
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                self.resolve_expr(*scrutinee);
                for arm in arms {
                    self.resolve_match_arm(arm);
                }
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => {
                self.resolve_block(block);
            }
            ExprKind::Spawn(block) => {
                let saved_loop = self.loop_depth;
                self.loop_depth = 0;
                self.resolve_block(block);
                self.loop_depth = saved_loop;
            }
            ExprKind::TryPropagate(inner) | ExprKind::Await { expr: inner } => {
                self.resolve_expr(*inner);
            }
            ExprKind::Cast { expr, ty } => {
                self.resolve_expr(*expr);
                self.resolve_type(*ty);
            }
        }
    }

    fn resolve_comp_clauses(&mut self, clauses: &[CompClause]) {
        for clause in clauses {
            self.resolve_expr(clause.iter);
            self.resolve_pattern(clause.pattern, false);
            if let Some(cond) = clause.cond {
                self.resolve_expr(cond);
            }
        }
    }

    fn resolve_expr_path(&mut self, expr_id: ExprId, segments: &[Symbol], span: Span) {
        if segments.is_empty() {
            return;
        }
        if segments.len() == 1 {
            let sym = segments[0];
            if let Some(id) = self.lookup_value(sym) {
                self.out.expr_resolutions.insert(expr_id, id);
            } else {
                let name = self.arena.resolve(sym).to_owned();
                self.emit_unresolved("value", &name, span);
            }
            return;
        }

        let head = segments[0];
        let head_def = self.lookup_type(head).or_else(|| self.lookup_value(head));
        if let Some(hdef) = head_def {
            let hkind = self.out.def(hdef).kind;
            match hkind {
                DefKind::Enum if segments.len() == 2 => {
                    let member = segments[1];
                    if let Some(vid) = self
                        .enum_variants
                        .get(&hdef)
                        .and_then(|m| m.get(&member))
                        .copied()
                    {
                        self.out.expr_resolutions.insert(expr_id, vid);
                        return;
                    }
                    if let Some(mid) = self
                        .type_methods
                        .get(&hdef)
                        .and_then(|m| m.get(&member))
                        .copied()
                    {
                        self.out.expr_resolutions.insert(expr_id, mid);
                        return;
                    }
                }
                DefKind::Struct if segments.len() == 2 => {
                    let member = segments[1];
                    if let Some(mid) = self
                        .type_methods
                        .get(&hdef)
                        .and_then(|m| m.get(&member))
                        .copied()
                    {
                        self.out.expr_resolutions.insert(expr_id, mid);
                        return;
                    }
                }
                DefKind::Import | DefKind::Builtin => {
                    self.out.expr_resolutions.insert(expr_id, hdef);
                    return;
                }
                _ => {}
            }
        }

        let path_str = segments
            .iter()
            .map(|&s| self.arena.resolve(s))
            .collect::<Vec<_>>()
            .join("::");
        self.emit_unresolved("path", &path_str, span);
    }

    // =========================================================================
    // Patterns
    // =========================================================================

    fn resolve_pattern(&mut self, pat_id: PatternId, is_match: bool) {
        self.resolve_pattern_inner(pat_id, is_match, None);
    }

    fn resolve_pattern_inner(
        &mut self,
        pat_id: PatternId,
        is_match: bool,
        shared_or_bindings: Option<&mut HashMap<Symbol, DefId>>,
    ) {
        let pat = self.arena.pattern(pat_id);
        let span = pat.span;

        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Error => {}
            PatternKind::Ident(sym) => {
                let name = self.arena.resolve(*sym);
                // `None` is a builtin unit variant pattern, never a local binding.
                if name == "None" {
                    if let Some(none_id) = self.none_builtin {
                        self.out.pattern_resolutions.insert(pat_id, none_id);
                        return;
                    }
                }
                // In `match`, an identifier matching an explicit variant in scope or a unique
                // PascalCase enum variant resolves to that variant rather than a catch-all local.
                if is_match {
                    if let Some(existing) = self.lookup_value(*sym) {
                        if self.out.def(existing).kind == DefKind::Variant {
                            self.out.pattern_resolutions.insert(pat_id, existing);
                            return;
                        }
                    }
                    let starts_upper = name.chars().next().is_some_and(char::is_uppercase);
                    if starts_upper {
                        if let Some(vids) = self.variants_by_name.get(sym) {
                            if vids.len() == 1 {
                                self.out.pattern_resolutions.insert(pat_id, vids[0]);
                                return;
                            }
                        }
                    }
                }

                // Reuse DefId across `Or` pattern alternatives when the same name is bound.
                if let Some(or_map) = shared_or_bindings {
                    if let Some(&existing) = or_map.get(sym) {
                        self.out.pattern_resolutions.insert(pat_id, existing);
                        self.current_scope_mut().values.insert(*sym, existing);
                        return;
                    }
                    let local_id = self.alloc_named_def(
                        *sym,
                        DefKind::Local,
                        self.current_fn,
                        Visibility::Private,
                        span,
                    );
                    or_map.insert(*sym, local_id);
                    self.current_scope_mut().values.insert(*sym, local_id);
                    self.out.pattern_resolutions.insert(pat_id, local_id);
                } else {
                    let local_id = self.alloc_named_def(
                        *sym,
                        DefKind::Local,
                        self.current_fn,
                        Visibility::Private,
                        span,
                    );
                    self.current_scope_mut().values.insert(*sym, local_id);
                    self.out.pattern_resolutions.insert(pat_id, local_id);
                }
            }
            PatternKind::Tuple(elems) => {
                let mut map_opt = shared_or_bindings;
                for &elem in elems {
                    self.resolve_pattern_inner(elem, is_match, map_opt.as_deref_mut());
                }
            }
            PatternKind::Variant { path, fields, .. } => {
                self.resolve_variant_pattern_path(pat_id, path, span);
                let mut map_opt = shared_or_bindings;
                for fp in fields {
                    self.resolve_pattern_inner(fp.pattern, is_match, map_opt.as_deref_mut());
                }
            }
            PatternKind::Or(alts) => {
                if let Some(existing_map) = shared_or_bindings {
                    for &alt in alts {
                        self.resolve_pattern_inner(alt, is_match, Some(existing_map));
                    }
                } else {
                    let mut or_map = HashMap::new();
                    for &alt in alts {
                        self.resolve_pattern_inner(alt, is_match, Some(&mut or_map));
                    }
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.resolve_expr(s);
                }
                if let Some(e) = *end {
                    self.resolve_expr(e);
                }
            }
        }
    }

    fn resolve_variant_pattern_path(&mut self, pat_id: PatternId, path: &[Symbol], span: Span) {
        if path.is_empty() {
            return;
        }
        if path.len() == 1 {
            let sym = path[0];
            // Check explicit scope first (`Some`, `Ok`, `Err`, `Point` struct, imported items).
            if let Some(id) = self.lookup_value(sym).or_else(|| self.lookup_type(sym)) {
                let kind = self.out.def(id).kind;
                if matches!(
                    kind,
                    DefKind::Struct | DefKind::Variant | DefKind::Builtin | DefKind::Import
                ) {
                    self.out.pattern_resolutions.insert(pat_id, id);
                    return;
                }
            }
            // Fall back to unqualified enum variant lookup.
            if let Some(vids) = self.variants_by_name.get(&sym) {
                if vids.len() == 1 {
                    self.out.pattern_resolutions.insert(pat_id, vids[0]);
                    return;
                }
                if vids.len() > 1 {
                    // Ambiguous unqualified variant: defer final disambiguation to `bag-types`
                    // (which knows the scrutinee's enum type) without emitting a spurious error.
                    return;
                }
            }
            let name = self.arena.resolve(sym).to_owned();
            self.emit_unresolved("variant or struct", &name, span);
            return;
        }

        if path.len() == 2 {
            let head = path[0];
            let member = path[1];
            if let Some(hdef) = self.lookup_type(head).or_else(|| self.lookup_value(head)) {
                match self.out.def(hdef).kind {
                    DefKind::Enum => {
                        if let Some(vid) = self
                            .enum_variants
                            .get(&hdef)
                            .and_then(|m| m.get(&member))
                            .copied()
                        {
                            self.out.pattern_resolutions.insert(pat_id, vid);
                            return;
                        }
                    }
                    DefKind::Import => {
                        self.out.pattern_resolutions.insert(pat_id, hdef);
                        return;
                    }
                    _ => {}
                }
            }
        }

        let path_str = path
            .iter()
            .map(|&s| self.arena.resolve(s))
            .collect::<Vec<_>>()
            .join("::");
        self.emit_unresolved("variant pattern", &path_str, span);
    }

    // =========================================================================
    // Types
    // =========================================================================

    fn resolve_type(&mut self, ty_id: TypeId) {
        let ty = self.arena.ty(ty_id);
        let span = ty.span;

        match &ty.kind {
            TypeKind::Named { path, args } => {
                if path.len() == 1 {
                    let sym = path[0];
                    if let Some(def_id) = self.lookup_type(sym) {
                        self.out.type_resolutions.insert(ty_id, def_id);
                    } else {
                        let name = self.arena.resolve(sym).to_owned();
                        self.emit_unresolved("type", &name, span);
                    }
                } else if !path.is_empty() {
                    let head = path[0];
                    if let Some(def_id) = self.lookup_type(head).or_else(|| self.lookup_value(head))
                    {
                        if matches!(self.out.def(def_id).kind, DefKind::Import | DefKind::Builtin) {
                            self.out.type_resolutions.insert(ty_id, def_id);
                        } else {
                            let path_str = path
                                .iter()
                                .map(|&s| self.arena.resolve(s))
                                .collect::<Vec<_>>()
                                .join("::");
                            self.emit_unresolved("type", &path_str, span);
                        }
                    } else {
                        let path_str = path
                            .iter()
                            .map(|&s| self.arena.resolve(s))
                            .collect::<Vec<_>>()
                            .join("::");
                        self.emit_unresolved("type", &path_str, span);
                    }
                }
                for &arg in args {
                    self.resolve_type(arg);
                }
            }
            TypeKind::Optional(inner)
            | TypeKind::List(inner)
            | TypeKind::Box(inner)
            | TypeKind::Shared(inner) => {
                self.resolve_type(*inner);
            }
            TypeKind::Dict { key, value } => {
                self.resolve_type(*key);
                self.resolve_type(*value);
            }
            TypeKind::Tuple(elems) => {
                for &e in elems {
                    self.resolve_type(e);
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                for &p in params {
                    self.resolve_type(p);
                }
                if let Some(r) = *ret {
                    self.resolve_type(r);
                }
                if let Some(err) = *raises {
                    self.resolve_type(err);
                }
            }
            TypeKind::SelfType => {
                if let Some(self_ty) = self.current_self_type {
                    self.out.type_resolutions.insert(ty_id, self_ty);
                } else {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0204,
                            "`Self` type is only valid inside a struct, enum, protocol, or impl",
                        )
                        .with_primary_label(span, "`Self` is not in scope here"),
                    );
                }
            }
            TypeKind::Unit | TypeKind::Infer | TypeKind::Error => {}
        }
    }
}
