//! Multi-file module resolution and visibility checking for Lane 7 (`modules`).
//!
//! Tracks exported items across local `.bag` modules, validates cross-module `pub` visibility
//! (`E0203`), handles shared-prefix imports (`import models.user` + `import models.post`) and
//! wildcard local imports (`from utils import *`), and provides unified import-chain resolution
//! for downstream `bag-types` and `bag-driver` passes without modifying `resolver.rs`.

use std::collections::{HashMap, HashSet};

use bag_ast::{
    AstArena, Block, CompClause, ExprId, ExprKind, FStringSegment, ImportKind, ItemId, ItemKind,
    Module, PatternId, PatternKind, StmtId, StmtKind, TypeId, TypeKind, VariantFields,
};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_span::Span;
use bag_std_registry::StdRegistry;

use crate::{DefId, DefKind, ImportTarget, ResolvedModule};

/// Exported item metadata from an external local `.bag` module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalItemInfo {
    pub name: String,
    pub kind: DefKind,
    pub is_pub: bool,
}

/// Export list for a single compiled local `.bag` module.
pub type ModuleExports = Vec<ExternalItemInfo>;

/// Map of module path (`["models", "user"]`) -> items declared in that module.
#[derive(Clone, Debug, Default)]
pub struct ExternalModuleTable {
    pub modules: HashMap<Vec<String>, Vec<ExternalItemInfo>>,
}

impl ExternalModuleTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_module(&mut self, path: Vec<String>, exports: Vec<ExternalItemInfo>) {
        self.modules.insert(path, exports);
    }

    pub fn get_module(&self, path: &[String]) -> Option<&[ExternalItemInfo]> {
        self.modules.get(path).map(Vec::as_slice)
    }

    pub fn has_module(&self, path: &[String]) -> bool {
        self.modules.contains_key(path)
    }

    pub fn find_item(&self, path: &[String], name: &str) -> Option<&ExternalItemInfo> {
        self.modules
            .get(path)?
            .iter()
            .find(|item| item.name == name)
    }

    /// Splits a canonical path like `["models", "user", "User", "new"]` into the longest
    /// matching local module prefix (`["models", "user"]`) and the remaining item/member
    /// segments (`["User", "new"]`).
    pub fn split_module_prefix<'a>(
        &self,
        full_path: &'a [String],
    ) -> Option<(&'a [String], &'a [String])> {
        for split in (1..=full_path.len()).rev() {
            let prefix = &full_path[..split];
            if self.modules.contains_key(prefix) {
                return Some((prefix, &full_path[split..]));
            }
        }
        None
    }
}

/// How a local `.bag` import `DefId` is bound in the importing module's scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalImportBinding {
    /// Unaliased `import utils` or `import models.user` — binds the first segment (`utils` / `models`).
    UnaliasedModule { root_seg: String },
    /// Aliased `import utils as u` or `import models.user as mu` — binds alias to `target_path`.
    AliasedModule { target_path: Vec<String> },
    /// Direct item import `from models.user import User [as U]` or expanded wildcard item.
    DirectItem {
        module_path: Vec<String>,
        item_name: String,
    },
}

/// Extracts all top-level items (both `pub` and private) declared in `module` so dependent
/// modules can distinguish missing items (`E0200`/`E0202`) from private items (`E0203`).
pub fn extract_module_exports(
    arena: &AstArena,
    module: &Module,
    _resolved: &ResolvedModule,
) -> ModuleExports {
    let mut exports = Vec::new();
    for &item_id in &module.items {
        let item = arena.item(item_id);
        match &item.kind {
            ItemKind::Fn(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::Fn,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::Struct(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::Struct,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::Enum(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::Enum,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::Const(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::Const,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::TypeAlias(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::TypeAlias,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::Protocol(decl) => exports.push(ExternalItemInfo {
                name: arena.resolve(decl.name).to_owned(),
                kind: DefKind::Protocol,
                is_pub: decl.vis.is_pub(),
            }),
            ItemKind::Impl(_)
            | ItemKind::Import(_)
            | ItemKind::InlineRust { .. }
            | ItemKind::Error => {}
        }
    }
    exports
}

/// Returns `true` if `segs` refers to a local `.bag` module (neither `std.*`, `rust.*`, `bag_std`,
/// nor a single-segment built-in `StdRegistry` module).
pub fn is_local_import_path(segs: &[String]) -> bool {
    if segs.is_empty() {
        return false;
    }
    let first = segs[0].as_str();
    if matches!(first, "std" | "rust" | "bag_std") {
        return false;
    }
    if segs.len() == 1 && StdRegistry::global().get_module(first).is_some() {
        return false;
    }
    true
}

/// Collects a map from `DefId` -> [`LocalImportBinding`] for every local `.bag` import binding
/// present in `resolved`.
pub fn collect_local_import_bindings(
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
) -> HashMap<DefId, LocalImportBinding> {
    let mut aliased_defs: HashSet<DefId> = HashSet::new();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            if let ImportKind::Module { alias: Some(_), .. } = &decl.kind {
                if let Some(&def_id) = resolved.item_defs.get(&item_id) {
                    aliased_defs.insert(def_id);
                }
            }
        }
    }

    let mut bindings = HashMap::new();
    for (&def_id, target) in &resolved.import_targets {
        match target {
            ImportTarget::LocalModule { path } if !path.is_empty() => {
                let def_name = &resolved.def(def_id).name;
                let is_aliased = aliased_defs.contains(&def_id) || def_name != &path[0];
                if is_aliased {
                    bindings.insert(
                        def_id,
                        LocalImportBinding::AliasedModule {
                            target_path: path.clone(),
                        },
                    );
                } else {
                    bindings.insert(
                        def_id,
                        LocalImportBinding::UnaliasedModule {
                            root_seg: path[0].clone(),
                        },
                    );
                }
            }
            ImportTarget::LocalItem { path, item } if !path.is_empty() => {
                bindings.insert(
                    def_id,
                    LocalImportBinding::DirectItem {
                        module_path: path.clone(),
                        item_name: item.clone(),
                    },
                );
            }
            _ => {}
        }
    }
    bindings
}

/// Resolves an expression (`Ident` or dotted `Field` chain) rooted at a local `.bag` import into
/// its canonical path segments (e.g. `["models", "user", "User"]` or `["utils", "add"]`).
pub fn resolve_expr_import_chain(
    arena: &AstArena,
    resolved: &ResolvedModule,
    bindings: &HashMap<DefId, LocalImportBinding>,
    expr_id: ExprId,
) -> Option<(DefId, Vec<String>)> {
    let mut trailing = Vec::new();
    let mut cur = expr_id;
    loop {
        match &arena.expr(cur).kind {
            ExprKind::Field { object, field } => {
                trailing.push(arena.resolve(*field).to_owned());
                cur = *object;
            }
            ExprKind::Ident(_) => {
                let &def_id = resolved.expr_resolutions.get(&cur)?;
                let binding = bindings.get(&def_id)?;
                trailing.reverse();
                let mut full = match binding {
                    LocalImportBinding::UnaliasedModule { root_seg } => vec![root_seg.clone()],
                    LocalImportBinding::AliasedModule { target_path } => target_path.clone(),
                    LocalImportBinding::DirectItem {
                        module_path,
                        item_name,
                    } => {
                        let mut p = module_path.clone();
                        p.push(item_name.clone());
                        p
                    }
                };
                full.extend(trailing);
                return Some((def_id, full));
            }
            _ => return None,
        }
    }
}

/// Resolves a named type path (`TypeKind::Named`) rooted at a local `.bag` import into canonical
/// path segments.
pub fn resolve_type_import_chain(
    arena: &AstArena,
    resolved: &ResolvedModule,
    bindings: &HashMap<DefId, LocalImportBinding>,
    ty_id: TypeId,
) -> Option<(DefId, Vec<String>)> {
    let TypeKind::Named { path, .. } = &arena.ty(ty_id).kind else {
        return None;
    };
    if path.is_empty() {
        return None;
    }
    let &def_id = resolved.type_resolutions.get(&ty_id)?;
    let binding = bindings.get(&def_id)?;
    let rest: Vec<String> = path[1..]
        .iter()
        .map(|&s| arena.resolve(s).to_owned())
        .collect();
    let mut full = match binding {
        LocalImportBinding::UnaliasedModule { root_seg } => vec![root_seg.clone()],
        LocalImportBinding::AliasedModule { target_path } => target_path.clone(),
        LocalImportBinding::DirectItem {
            module_path,
            item_name,
        } => {
            let mut p = module_path.clone();
            p.push(item_name.clone());
            p
        }
    };
    full.extend(rest);
    Some((def_id, full))
}

/// Resolves a module with external local-module export tables, validating cross-module visibility
/// (`E0203`), missing imported items (`E0200`/`E0202`), shared-prefix local imports, and local
/// wildcard imports.
pub fn resolve_with_external_modules(
    arena: &AstArena,
    module: &Module,
    externals: &ExternalModuleTable,
    diags: &mut DiagnosticBag,
) -> ResolvedModule {
    if externals.modules.is_empty() {
        return crate::resolve(arena, module, diags);
    }

    let mut inner_diags = DiagnosticBag::with_strict(diags.is_strict());
    let mut resolved = crate::resolve(arena, module, &mut inner_diags);

    // 1. Detect shared-prefix unaliased local module imports (e.g. `import models.user` +
    //    `import models.post`) so we suppress the spurious duplicate-root `E0201` from `resolver.rs`.
    let mut shared_root_spans: HashSet<Span> = HashSet::new();
    let mut first_unaliased_root: HashMap<String, DefId> = HashMap::new();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            if let ImportKind::Module { path, alias: None } = &decl.kind {
                let segs: Vec<String> = path.iter().map(|&s| arena.resolve(s).to_owned()).collect();
                if segs.len() >= 2 && is_local_import_path(&segs) && externals.has_module(&segs) {
                    let root = segs[0].clone();
                    if let Some(&first_def) = first_unaliased_root.get(&root) {
                        shared_root_spans.insert(decl.span);
                        resolved.item_defs.insert(item_id, first_def);
                    } else if let Some(&def_id) = resolved.item_defs.get(&item_id) {
                        first_unaliased_root.insert(root, def_id);
                    }
                }
            }
        }
    }

    // 2. Support `from <local_mod> import *` by expanding public items from `externals` and
    //    rebinding unresolved references that match them.
    let mut wildcard_defs: HashMap<String, DefId> = HashMap::new();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            if let ImportKind::From {
                path,
                wildcard: true,
                ..
            } = &decl.kind
            {
                let segs: Vec<String> = path.iter().map(|&s| arena.resolve(s).to_owned()).collect();
                if let Some(exports) = externals.get_module(&segs) {
                    for info in exports {
                        if !info.is_pub {
                            continue;
                        }
                        if wildcard_defs.contains_key(&info.name) {
                            continue;
                        }
                        let sym = arena.interner.get(&info.name);
                        let wid = resolved.alloc_def(
                            info.name.clone(),
                            sym,
                            DefKind::Import,
                            None,
                            false,
                            decl.span,
                        );
                        resolved.import_targets.insert(
                            wid,
                            ImportTarget::LocalItem {
                                path: segs.clone(),
                                item: info.name.clone(),
                            },
                        );
                        if let Some(s) = sym {
                            resolved.top_level_defs.entry(s).or_insert(wid);
                        }
                        wildcard_defs.insert(info.name.clone(), wid);
                    }
                }
            }
        }
    }

    let mut suppressed_wildcard_spans: HashSet<Span> = HashSet::new();
    if !wildcard_defs.is_empty() {
        let mut binder = WildcardBinder {
            arena,
            resolved: &mut resolved,
            wildcard_defs: &wildcard_defs,
            bound_spans: &mut suppressed_wildcard_spans,
        };
        binder.bind_module(module);
    }

    // Forward all non-suppressed diagnostics from the base resolver.
    for diag in inner_diags.into_diagnostics() {
        let primary_span = diag.labels.first().map(|l| l.span);
        if diag.code == Some(codes::E0201)
            && primary_span.is_some_and(|s| shared_root_spans.contains(&s))
        {
            continue;
        }
        if diag.code == Some(codes::E0200)
            && primary_span.is_some_and(|s| suppressed_wildcard_spans.contains(&s))
        {
            continue;
        }
        diags.emit(diag);
    }

    // 3. Validate `from <local_mod> import <items>` declarations against `externals`.
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            if let ImportKind::From { path, items, .. } = &decl.kind {
                let segs: Vec<String> = path.iter().map(|&s| arena.resolve(s).to_owned()).collect();
                if !is_local_import_path(&segs) || !externals.has_module(&segs) {
                    continue;
                }
                let mod_display = segs.join(".");
                for imp in items {
                    let orig_name = arena.resolve(imp.name);
                    match externals.find_item(&segs, orig_name) {
                        None => {
                            diags.emit(
                                Diagnostic::error(
                                    codes::E0202,
                                    format!(
                                        "cannot find item `{orig_name}` in module `{mod_display}`"
                                    ),
                                )
                                .with_primary_label(
                                    imp.span,
                                    format!("`{orig_name}` does not exist in `{mod_display}`"),
                                ),
                            );
                        }
                        Some(info) if !info.is_pub => {
                            diags.emit(
                                Diagnostic::error(
                                    codes::E0203,
                                    format!(
                                        "item `{orig_name}` in module `{mod_display}` is private"
                                    ),
                                )
                                .with_primary_label(
                                    imp.span,
                                    format!("private item `{orig_name}` cannot be imported"),
                                )
                                .with_help(format!(
                                    "mark `{orig_name}` as `pub` in module `{mod_display}` to export it"
                                )),
                            );
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }

    // 4. Walk all expressions, type annotations, and patterns to validate visibility & existence
    //    of qualified local module accesses (`utils.secret()`, `u.secret`, `models.user.Priv`).
    let bindings = collect_local_import_bindings(arena, module, &resolved);
    if !bindings.is_empty() {
        let mut checker = VisibilityChecker {
            arena,
            resolved: &resolved,
            externals,
            bindings: &bindings,
            diags,
        };
        checker.check_module(module);
    }

    resolved
}

struct WildcardBinder<'a> {
    arena: &'a AstArena,
    resolved: &'a mut ResolvedModule,
    wildcard_defs: &'a HashMap<String, DefId>,
    bound_spans: &'a mut HashSet<Span>,
}

impl WildcardBinder<'_> {
    fn bind_module(&mut self, module: &Module) {
        for &item_id in &module.items {
            self.bind_item(item_id);
        }
    }

    fn bind_item(&mut self, item_id: ItemId) {
        match &self.arena.item(item_id).kind {
            ItemKind::Fn(f) => {
                for p in &f.params {
                    if let Some(t) = p.ty {
                        self.bind_type(t);
                    }
                    if let Some(d) = p.default {
                        self.bind_expr(d);
                    }
                }
                if let Some(r) = f.ret_ty {
                    self.bind_type(r);
                }
                if let Some(e) = f.raises_ty {
                    self.bind_type(e);
                }
                if let Some(body) = &f.body {
                    self.bind_block(body);
                }
            }
            ItemKind::Struct(s) => {
                for f in &s.fields {
                    if let Some(t) = f.ty {
                        self.bind_type(t);
                    }
                    if let Some(d) = f.default {
                        self.bind_expr(d);
                    }
                }
                for m in &s.methods {
                    if let Some(body) = &m.body {
                        self.bind_block(body);
                    }
                }
            }
            ItemKind::Enum(e) => {
                for m in &e.methods {
                    if let Some(body) = &m.body {
                        self.bind_block(body);
                    }
                }
            }
            ItemKind::Impl(im) => {
                self.bind_type(im.target);
                if let Some(p) = im.protocol {
                    self.bind_type(p);
                }
                for m in &im.methods {
                    if let Some(body) = &m.body {
                        self.bind_block(body);
                    }
                }
            }
            ItemKind::Const(c) => {
                if let Some(t) = c.ty {
                    self.bind_type(t);
                }
                self.bind_expr(c.value);
            }
            ItemKind::TypeAlias(ta) => self.bind_type(ta.ty),
            _ => {}
        }
    }

    fn bind_block(&mut self, block: &Block) {
        for &stmt_id in &block.stmts {
            self.bind_stmt(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.bind_expr(tail);
        }
    }

    fn bind_stmt(&mut self, stmt_id: StmtId) {
        match &self.arena.stmt(stmt_id).kind {
            StmtKind::Let { ty, value, .. } => {
                if let Some(t) = *ty {
                    self.bind_type(t);
                }
                self.bind_expr(*value);
            }
            StmtKind::Assign { target, value, ty } => {
                if let Some(t) = *ty {
                    self.bind_type(t);
                }
                self.bind_expr(*target);
                self.bind_expr(*value);
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.bind_expr(*target);
                self.bind_expr(*value);
            }
            StmtKind::Expr(e) | StmtKind::Raise(e) => self.bind_expr(*e),
            StmtKind::Return(opt) | StmtKind::Break(opt) => {
                if let Some(e) = *opt {
                    self.bind_expr(e);
                }
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.bind_expr(*cond);
                self.bind_block(then_block);
                for (c, b) in elifs {
                    self.bind_expr(*c);
                    self.bind_block(b);
                }
                if let Some(eb) = else_block {
                    self.bind_block(eb);
                }
            }
            StmtKind::While { cond, body } => {
                self.bind_expr(*cond);
                self.bind_block(body);
            }
            StmtKind::For { iter, body, .. } => {
                self.bind_expr(*iter);
                self.bind_block(body);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.bind_expr(*scrutinee);
                for arm in arms {
                    self.bind_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.bind_expr(g);
                    }
                    self.bind_block(&arm.body);
                }
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.bind_block(body);
                for ex in excepts {
                    if let Some(t) = ex.ty {
                        self.bind_type(t);
                    }
                    self.bind_block(&ex.body);
                }
                if let Some(fb) = finally {
                    self.bind_block(fb);
                }
            }
            StmtKind::With { items, body } => {
                for it in items {
                    self.bind_expr(it.expr);
                }
                self.bind_block(body);
            }
            StmtKind::Spawn { body } | StmtKind::Unsafe { body } => self.bind_block(body),
            StmtKind::Item(id) => self.bind_item(*id),
            StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {
            }
        }
    }

    fn bind_expr(&mut self, expr_id: ExprId) {
        let expr = self.arena.expr(expr_id);
        match &expr.kind {
            ExprKind::Ident(sym) => {
                if !self.resolved.expr_resolutions.contains_key(&expr_id) {
                    let name = self.arena.resolve(*sym);
                    if let Some(&wid) = self.wildcard_defs.get(name) {
                        self.resolved.expr_resolutions.insert(expr_id, wid);
                        self.bound_spans.insert(expr.span);
                    }
                }
            }
            ExprKind::Field { object, .. } => {
                self.bind_expr(*object);
                if let Some(&odef) = self.resolved.expr_resolutions.get(object) {
                    if self.resolved.def(odef).kind == DefKind::Import {
                        self.resolved
                            .expr_resolutions
                            .entry(expr_id)
                            .or_insert(odef);
                    }
                }
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                self.bind_expr(*callee);
                for &ta in type_args {
                    self.bind_type(ta);
                }
                for a in args {
                    self.bind_expr(a.value);
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.bind_expr(*lhs);
                self.bind_expr(*rhs);
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::TryPropagate(operand)
            | ExprKind::Await { expr: operand } => {
                self.bind_expr(*operand);
            }
            ExprKind::Cast { expr, ty } => {
                self.bind_expr(*expr);
                self.bind_type(*ty);
            }
            ExprKind::Index { object, index } => {
                self.bind_expr(*object);
                self.bind_expr(*index);
            }
            ExprKind::Tuple(es) | ExprKind::List(es) => {
                for &e in es {
                    self.bind_expr(e);
                }
            }
            ExprKind::Dict(entries) => {
                for &(k, v) in entries {
                    self.bind_expr(k);
                    self.bind_expr(v);
                }
            }
            ExprKind::FString(segs) => {
                for s in segs {
                    if let FStringSegment::Expr { expr, .. } = s {
                        self.bind_expr(*expr);
                    }
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.bind_expr(*cond);
                self.bind_expr(*then_expr);
                self.bind_expr(*else_expr);
            }
            ExprKind::Lambda { body, .. } => self.bind_expr(*body),
            ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => self.bind_block(b),
            ExprKind::MatchExpr { scrutinee, arms } => {
                self.bind_expr(*scrutinee);
                for arm in arms {
                    self.bind_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.bind_expr(g);
                    }
                    self.bind_block(&arm.body);
                }
            }
            _ => {}
        }
    }

    fn bind_pattern(&mut self, pat_id: PatternId) {
        let pat = self.arena.pattern(pat_id);
        match &pat.kind {
            PatternKind::Variant { path, fields, .. } => {
                if !path.is_empty() && !self.resolved.pattern_resolutions.contains_key(&pat_id) {
                    let head = self.arena.resolve(path[0]);
                    if let Some(&wid) = self.wildcard_defs.get(head) {
                        self.resolved.pattern_resolutions.insert(pat_id, wid);
                        self.bound_spans.insert(pat.span);
                    }
                }
                for f in fields {
                    self.bind_pattern(f.pattern);
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Or(ps) => {
                for &p in ps {
                    self.bind_pattern(p);
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.bind_expr(s);
                }
                if let Some(e) = *end {
                    self.bind_expr(e);
                }
            }
            PatternKind::Wildcard
            | PatternKind::Ident(_)
            | PatternKind::Literal(_)
            | PatternKind::Error => {}
        }
    }

    fn bind_type(&mut self, ty_id: TypeId) {
        let ty = self.arena.ty(ty_id);
        match &ty.kind {
            TypeKind::Named { path, args } => {
                if path.len() == 1 && !self.resolved.type_resolutions.contains_key(&ty_id) {
                    let name = self.arena.resolve(path[0]);
                    if let Some(&wid) = self.wildcard_defs.get(name) {
                        self.resolved.type_resolutions.insert(ty_id, wid);
                        self.bound_spans.insert(ty.span);
                    }
                }
                for &a in args {
                    self.bind_type(a);
                }
            }
            TypeKind::Optional(t) | TypeKind::List(t) | TypeKind::Box(t) | TypeKind::Shared(t) => {
                self.bind_type(*t);
            }
            TypeKind::Dict { key, value } => {
                self.bind_type(*key);
                self.bind_type(*value);
            }
            TypeKind::Tuple(ts) => {
                for &t in ts {
                    self.bind_type(t);
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                for &p in params {
                    self.bind_type(p);
                }
                if let Some(r) = *ret {
                    self.bind_type(r);
                }
                if let Some(e) = *raises {
                    self.bind_type(e);
                }
            }
            _ => {}
        }
    }
}

struct VisibilityChecker<'a> {
    arena: &'a AstArena,
    resolved: &'a ResolvedModule,
    externals: &'a ExternalModuleTable,
    bindings: &'a HashMap<DefId, LocalImportBinding>,
    diags: &'a mut DiagnosticBag,
}

impl VisibilityChecker<'_> {
    fn check_module(&mut self, module: &Module) {
        for &item_id in &module.items {
            self.check_item(item_id);
        }
    }

    fn check_item(&mut self, item_id: ItemId) {
        match &self.arena.item(item_id).kind {
            ItemKind::Fn(decl) => self.check_fn(decl),
            ItemKind::Struct(decl) => {
                for gp in &decl.generics {
                    for &b in &gp.bounds {
                        self.check_type(b);
                    }
                }
                for &p in &decl.protocols {
                    self.check_type(p);
                }
                for f in &decl.fields {
                    if let Some(t) = f.ty {
                        self.check_type(t);
                    }
                    if let Some(d) = f.default {
                        self.check_expr(d);
                    }
                }
                for m in &decl.methods {
                    self.check_fn(m);
                }
            }
            ItemKind::Enum(decl) => {
                for gp in &decl.generics {
                    for &b in &gp.bounds {
                        self.check_type(b);
                    }
                }
                for v in &decl.variants {
                    match &v.fields {
                        VariantFields::Unit => {}
                        VariantFields::Tuple(fs) => {
                            for f in fs {
                                self.check_type(f.ty);
                            }
                        }
                        VariantFields::Struct(fs) => {
                            for f in fs {
                                if let Some(t) = f.ty {
                                    self.check_type(t);
                                }
                                if let Some(d) = f.default {
                                    self.check_expr(d);
                                }
                            }
                        }
                    }
                }
                for m in &decl.methods {
                    self.check_fn(m);
                }
            }
            ItemKind::Protocol(decl) => {
                for &sup in &decl.super_protocols {
                    self.check_type(sup);
                }
                for m in &decl.methods {
                    self.check_fn(m);
                }
            }
            ItemKind::Impl(decl) => {
                if let Some(p) = decl.protocol {
                    self.check_type(p);
                }
                self.check_type(decl.target);
                for m in &decl.methods {
                    self.check_fn(m);
                }
            }
            ItemKind::TypeAlias(decl) => self.check_type(decl.ty),
            ItemKind::Const(decl) => {
                if let Some(t) = decl.ty {
                    self.check_type(t);
                }
                self.check_expr(decl.value);
            }
            ItemKind::Import(_) | ItemKind::InlineRust { .. } | ItemKind::Error => {}
        }
    }

    fn check_fn(&mut self, decl: &bag_ast::FnDecl) {
        for gp in &decl.generics {
            for &b in &gp.bounds {
                self.check_type(b);
            }
        }
        for p in &decl.params {
            if let Some(t) = p.ty {
                self.check_type(t);
            }
            if let Some(d) = p.default {
                self.check_expr(d);
            }
        }
        if let Some(r) = decl.ret_ty {
            self.check_type(r);
        }
        if let Some(e) = decl.raises_ty {
            self.check_type(e);
        }
        if let Some(body) = &decl.body {
            self.check_block(body);
        }
    }

    fn check_block(&mut self, block: &Block) {
        for &stmt_id in &block.stmts {
            self.check_stmt(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.check_expr(tail);
        }
    }

    fn check_stmt(&mut self, stmt_id: StmtId) {
        match &self.arena.stmt(stmt_id).kind {
            StmtKind::Let { pattern, ty, value } => {
                self.check_pattern(*pattern);
                if let Some(t) = *ty {
                    self.check_type(t);
                }
                self.check_expr(*value);
            }
            StmtKind::Assign { target, ty, value } => {
                if let Some(t) = *ty {
                    self.check_type(t);
                }
                self.check_expr(*target);
                self.check_expr(*value);
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.check_expr(*target);
                self.check_expr(*value);
            }
            StmtKind::Expr(e) | StmtKind::Raise(e) => self.check_expr(*e),
            StmtKind::Return(opt) | StmtKind::Break(opt) => {
                if let Some(e) = *opt {
                    self.check_expr(e);
                }
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.check_expr(*cond);
                self.check_block(then_block);
                for (c, b) in elifs {
                    self.check_expr(*c);
                    self.check_block(b);
                }
                if let Some(eb) = else_block {
                    self.check_block(eb);
                }
            }
            StmtKind::While { cond, body } => {
                self.check_expr(*cond);
                self.check_block(body);
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                self.check_pattern(*pattern);
                self.check_expr(*iter);
                self.check_block(body);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.check_expr(*scrutinee);
                for arm in arms {
                    self.check_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.check_expr(g);
                    }
                    self.check_block(&arm.body);
                }
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.check_block(body);
                for ex in excepts {
                    if let Some(t) = ex.ty {
                        self.check_type(t);
                    }
                    self.check_block(&ex.body);
                }
                if let Some(fb) = finally {
                    self.check_block(fb);
                }
            }
            StmtKind::With { items, body } => {
                for it in items {
                    self.check_expr(it.expr);
                }
                self.check_block(body);
            }
            StmtKind::Spawn { body } | StmtKind::Unsafe { body } => self.check_block(body),
            StmtKind::Item(id) => self.check_item(*id),
            StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {
            }
        }
    }

    fn validate_qualified_access(&mut self, full_path: &[String], span: Span, kind_label: &str) {
        if let Some((mod_path, rest)) = self.externals.split_module_prefix(full_path) {
            if let Some(item_name) = rest.first() {
                let mod_display = mod_path.join(".");
                match self.externals.find_item(mod_path, item_name) {
                    None => {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0200,
                                format!(
                                    "cannot find {kind_label} `{item_name}` in module `{mod_display}`"
                                ),
                            )
                            .with_primary_label(
                                span,
                                format!("`{item_name}` not found in `{mod_display}`"),
                            ),
                        );
                    }
                    Some(info) if !info.is_pub => {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0203,
                                format!(
                                    "{kind_label} `{item_name}` in module `{mod_display}` is private"
                                ),
                            )
                            .with_primary_label(
                                span,
                                format!("private {kind_label} `{item_name}` is not accessible here"),
                            )
                            .with_help(format!(
                                "mark `{item_name}` as `pub` in module `{mod_display}` to export it"
                            )),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
    }

    fn check_expr(&mut self, expr_id: ExprId) {
        let expr = self.arena.expr(expr_id);
        let span = expr.span;
        match &expr.kind {
            ExprKind::Field { object, .. } => {
                if let Some((root_def, full)) =
                    resolve_expr_import_chain(self.arena, self.resolved, self.bindings, expr_id)
                {
                    if !matches!(
                        self.bindings.get(&root_def),
                        Some(LocalImportBinding::DirectItem { .. })
                    ) {
                        self.validate_qualified_access(&full, span, "item");
                    }
                    return;
                }
                self.check_expr(*object);
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                self.check_expr(*callee);
                for &ta in type_args {
                    self.check_type(ta);
                }
                for a in args {
                    self.check_expr(a.value);
                }
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::TryPropagate(operand)
            | ExprKind::Await { expr: operand } => {
                self.check_expr(*operand);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.check_expr(*lhs);
                self.check_expr(*rhs);
            }
            ExprKind::Cast { expr, ty } => {
                self.check_expr(*expr);
                self.check_type(*ty);
            }
            ExprKind::Index { object, index } => {
                self.check_expr(*object);
                self.check_expr(*index);
            }
            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                self.check_expr(*object);
                if let Some(s) = *start {
                    self.check_expr(s);
                }
                if let Some(e) = *end {
                    self.check_expr(e);
                }
                if let Some(st) = *step {
                    self.check_expr(st);
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.check_expr(s);
                }
                if let Some(e) = *end {
                    self.check_expr(e);
                }
            }
            ExprKind::Tuple(es) | ExprKind::List(es) => {
                for &e in es {
                    self.check_expr(e);
                }
            }
            ExprKind::Dict(entries) => {
                for &(k, v) in entries {
                    self.check_expr(k);
                    self.check_expr(v);
                }
            }
            ExprKind::ListComp { element, clauses } => {
                self.check_comp_clauses(clauses);
                self.check_expr(*element);
            }
            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => {
                self.check_comp_clauses(clauses);
                self.check_expr(*key);
                self.check_expr(*value);
            }
            ExprKind::FString(segs) => {
                for seg in segs {
                    if let FStringSegment::Expr { expr, .. } = seg {
                        self.check_expr(*expr);
                    }
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_expr(*cond);
                self.check_expr(*then_expr);
                self.check_expr(*else_expr);
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                self.check_expr(*scrutinee);
                for arm in arms {
                    self.check_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.check_expr(g);
                    }
                    self.check_block(&arm.body);
                }
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                for p in params {
                    if let Some(t) = p.ty {
                        self.check_type(t);
                    }
                    if let Some(d) = p.default {
                        self.check_expr(d);
                    }
                }
                if let Some(r) = *ret_ty {
                    self.check_type(r);
                }
                self.check_expr(*body);
            }
            ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => self.check_block(b),
            ExprKind::Literal(_)
            | ExprKind::Ident(_)
            | ExprKind::SelfExpr
            | ExprKind::Path(_)
            | ExprKind::InlineRust(_)
            | ExprKind::Error => {}
        }
    }

    fn check_comp_clauses(&mut self, clauses: &[CompClause]) {
        for c in clauses {
            self.check_pattern(c.pattern);
            self.check_expr(c.iter);
            if let Some(cond) = c.cond {
                self.check_expr(cond);
            }
        }
    }

    fn check_pattern(&mut self, pat_id: PatternId) {
        let pat = self.arena.pattern(pat_id);
        let span = pat.span;
        match &pat.kind {
            PatternKind::Variant { path, fields, .. } => {
                if let Some(&def_id) = self.resolved.pattern_resolutions.get(&pat_id) {
                    if let Some(binding) = self.bindings.get(&def_id) {
                        if !matches!(binding, LocalImportBinding::DirectItem { .. })
                            && !path.is_empty()
                        {
                            let rest: Vec<String> = path[1..]
                                .iter()
                                .map(|&s| self.arena.resolve(s).to_owned())
                                .collect();
                            let mut full = match binding {
                                LocalImportBinding::UnaliasedModule { root_seg } => {
                                    vec![root_seg.clone()]
                                }
                                LocalImportBinding::AliasedModule { target_path } => {
                                    target_path.clone()
                                }
                                LocalImportBinding::DirectItem { .. } => Vec::new(),
                            };
                            full.extend(rest);
                            self.validate_qualified_access(&full, span, "item");
                        }
                    }
                }
                for f in fields {
                    self.check_pattern(f.pattern);
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Or(ps) => {
                for &p in ps {
                    self.check_pattern(p);
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.check_expr(s);
                }
                if let Some(e) = *end {
                    self.check_expr(e);
                }
            }
            PatternKind::Wildcard
            | PatternKind::Ident(_)
            | PatternKind::Literal(_)
            | PatternKind::Error => {}
        }
    }

    fn check_type(&mut self, ty_id: TypeId) {
        let ty = self.arena.ty(ty_id);
        let span = ty.span;
        match &ty.kind {
            TypeKind::Named { args, .. } => {
                if let Some((root_def, full)) =
                    resolve_type_import_chain(self.arena, self.resolved, self.bindings, ty_id)
                {
                    if !matches!(
                        self.bindings.get(&root_def),
                        Some(LocalImportBinding::DirectItem { .. })
                    ) {
                        self.validate_qualified_access(&full, span, "type");
                    }
                }
                for &a in args {
                    self.check_type(a);
                }
            }
            TypeKind::Optional(t) | TypeKind::List(t) | TypeKind::Box(t) | TypeKind::Shared(t) => {
                self.check_type(*t);
            }
            TypeKind::Dict { key, value } => {
                self.check_type(*key);
                self.check_type(*value);
            }
            TypeKind::Tuple(ts) => {
                for &t in ts {
                    self.check_type(t);
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                for &p in params {
                    self.check_type(p);
                }
                if let Some(r) = *ret {
                    self.check_type(r);
                }
                if let Some(e) = *raises {
                    self.check_type(e);
                }
            }
            TypeKind::Unit | TypeKind::SelfType | TypeKind::Infer | TypeKind::Error => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_ast::{
        AstArena, Block, CallArg, Expr, ExprKind, FnDecl, ImportDecl, ImportItem, ImportKind, Item,
        ItemKind, Literal, Module, Stmt, StmtKind, Visibility,
    };
    use bag_span::{FileId, Span};

    fn sp(start: u32, end: u32) -> Span {
        Span::new(FileId(0), start, end)
    }

    #[test]
    fn rejects_private_item_via_from_import_and_qualified_access() {
        let mut table = ExternalModuleTable::new();
        table.insert_module(
            vec!["utils".to_owned()],
            vec![
                ExternalItemInfo {
                    name: "public_fn".to_owned(),
                    kind: DefKind::Fn,
                    is_pub: true,
                },
                ExternalItemInfo {
                    name: "secret_fn".to_owned(),
                    kind: DefKind::Fn,
                    is_pub: false,
                },
            ],
        );

        let mut arena = AstArena::new();
        let utils_sym = arena.intern("utils");
        let secret_sym = arena.intern("secret_fn");
        let main_sym = arena.intern("main");

        let from_imp = arena.alloc_item(Item {
            kind: ItemKind::Import(ImportDecl {
                kind: ImportKind::From {
                    path: vec![utils_sym],
                    items: vec![ImportItem {
                        name: secret_sym,
                        alias: None,
                        span: sp(10, 19),
                    }],
                    wildcard: false,
                },
                span: sp(0, 20),
            }),
            span: sp(0, 20),
        });
        let mod_imp = arena.alloc_item(Item {
            kind: ItemKind::Import(ImportDecl {
                kind: ImportKind::Module {
                    path: vec![utils_sym],
                    alias: None,
                },
                span: sp(21, 33),
            }),
            span: sp(21, 33),
        });
        let u_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Ident(utils_sym),
            span: sp(50, 55),
        });
        let field_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Field {
                object: u_expr,
                field: secret_sym,
            },
            span: sp(50, 65),
        });
        let one_sym = arena.intern("1");
        let arg_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Int(one_sym)),
            span: sp(66, 67),
        });
        let call_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Call {
                callee: field_expr,
                type_args: vec![],
                args: vec![CallArg {
                    name: None,
                    value: arg_expr,
                    span: sp(66, 67),
                }],
            },
            span: sp(50, 68),
        });
        let stmt = arena.alloc_stmt(Stmt {
            kind: StmtKind::Expr(call_expr),
            span: sp(50, 68),
        });
        let main_fn = arena.alloc_item(Item {
            kind: ItemKind::Fn(FnDecl {
                vis: Visibility::Private,
                is_async: false,
                name: main_sym,
                generics: vec![],
                self_param: None,
                params: vec![],
                ret_ty: None,
                raises_ty: None,
                body: Some(Block {
                    stmts: vec![stmt],
                    tail: None,
                    span: sp(45, 70),
                }),
                span: sp(35, 70),
            }),
            span: sp(35, 70),
        });

        let module = Module {
            file: FileId(0),
            items: vec![from_imp, mod_imp, main_fn],
            span: sp(0, 70),
        };

        let mut diags = DiagnosticBag::new();
        let _resolved = resolve_with_external_modules(&arena, &module, &table, &mut diags);
        let e0203_count = diags
            .diagnostics()
            .iter()
            .filter(|d| d.code == Some(codes::E0203))
            .count();
        assert_eq!(
            e0203_count, 2,
            "expected E0203 for both from-import and qualified access"
        );
    }

    #[test]
    fn allows_shared_prefix_local_module_imports() {
        let mut table = ExternalModuleTable::new();
        table.insert_module(
            vec!["models".to_owned(), "user".to_owned()],
            vec![ExternalItemInfo {
                name: "User".to_owned(),
                kind: DefKind::Struct,
                is_pub: true,
            }],
        );
        table.insert_module(
            vec!["models".to_owned(), "post".to_owned()],
            vec![ExternalItemInfo {
                name: "Post".to_owned(),
                kind: DefKind::Struct,
                is_pub: true,
            }],
        );

        let mut arena = AstArena::new();
        let models_sym = arena.intern("models");
        let user_sym = arena.intern("user");
        let post_sym = arena.intern("post");

        let imp1 = arena.alloc_item(Item {
            kind: ItemKind::Import(ImportDecl {
                kind: ImportKind::Module {
                    path: vec![models_sym, user_sym],
                    alias: None,
                },
                span: sp(0, 18),
            }),
            span: sp(0, 18),
        });
        let imp2 = arena.alloc_item(Item {
            kind: ItemKind::Import(ImportDecl {
                kind: ImportKind::Module {
                    path: vec![models_sym, post_sym],
                    alias: None,
                },
                span: sp(19, 37),
            }),
            span: sp(19, 37),
        });
        let module = Module {
            file: FileId(0),
            items: vec![imp1, imp2],
            span: sp(0, 37),
        };

        let mut diags = DiagnosticBag::new();
        let _resolved = resolve_with_external_modules(&arena, &module, &table, &mut diags);
        assert!(
            !diags.has_errors(),
            "shared prefix imports should not trigger E0201: {:?}",
            diags.diagnostics()
        );
    }
}
