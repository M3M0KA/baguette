//! Backward liveness analysis, last-use move vs auto-clone (`L0001`), simultaneous conflicting
//! borrow resolution, `for`-loop borrow/move selection, and call-site ownership rewriting.

use std::collections::{HashMap, HashSet};

use bag_bir::{
    BirBinOp, BirCallee, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLocal, BirModule,
    BirPattern, BirPlace, BirStmt, BirStmtKind, BirType, BorrowMode, DeriveKind, EnumId, FnId,
    GenericParam, LocalId, SmartPtrKind, StructId,
};
use bag_diag::{Diagnostic, LintKind};
use bag_span::Span;

use crate::{
    builtin_arg_mode, emit_lint, is_shared_handle_ptr, peel_type, root_expr_local,
    root_place_local, stdlib_external_arg_modes, stdlib_method_arg_modes, strip_ownership_wrappers,
    OwnershipConfig,
};

/// Read-only snapshot of module-level function/method borrow modes and Copy-ness, allowing us to
/// mutate each `BirFn` in place without borrow conflicts.
struct ModuleSigTable {
    fn_modes: HashMap<FnId, Vec<BorrowMode>>,
    struct_methods: HashMap<StructId, HashMap<String, FnId>>,
    struct_methods_by_name: HashMap<String, HashMap<String, FnId>>,
    enum_methods: HashMap<EnumId, HashMap<String, FnId>>,
    enum_methods_by_name: HashMap<String, HashMap<String, FnId>>,
    copy_structs: HashSet<StructId>,
    copy_enums: HashSet<EnumId>,
}

impl ModuleSigTable {
    fn build(module: &BirModule) -> Self {
        let fn_modes: HashMap<FnId, Vec<BorrowMode>> = module
            .functions
            .iter()
            .map(|f| (f.id, f.params.iter().map(|p| p.borrow).collect()))
            .collect();

        let mut struct_methods: HashMap<StructId, HashMap<String, FnId>> = HashMap::new();
        let mut struct_methods_by_name: HashMap<String, HashMap<String, FnId>> = HashMap::new();
        let mut copy_structs = HashSet::new();
        for s in &module.structs {
            if s.derives.contains(&DeriveKind::Copy) {
                copy_structs.insert(s.id);
            }
            let mut m = HashMap::new();
            for &fid in &s.methods {
                if let Some(f) = module.function(fid) {
                    m.insert(f.name.clone(), fid);
                }
            }
            struct_methods_by_name.insert(s.name.clone(), m.clone());
            struct_methods.insert(s.id, m);
        }

        let mut enum_methods: HashMap<EnumId, HashMap<String, FnId>> = HashMap::new();
        let mut enum_methods_by_name: HashMap<String, HashMap<String, FnId>> = HashMap::new();
        let mut copy_enums = HashSet::new();
        for e in &module.enums {
            if e.derives.contains(&DeriveKind::Copy) {
                copy_enums.insert(e.id);
            }
            let mut m = HashMap::new();
            for &fid in &e.methods {
                if let Some(f) = module.function(fid) {
                    m.insert(f.name.clone(), fid);
                }
            }
            enum_methods_by_name.insert(e.name.clone(), m.clone());
            enum_methods.insert(e.id, m);
        }

        for imp in &module.impls {
            match peel_type(&imp.target_ty) {
                BirType::Struct { id, name, .. } => {
                    for &fid in &imp.methods {
                        if let Some(f) = module.function(fid) {
                            struct_methods
                                .entry(*id)
                                .or_default()
                                .insert(f.name.clone(), fid);
                            struct_methods_by_name
                                .entry(name.clone())
                                .or_default()
                                .insert(f.name.clone(), fid);
                        }
                    }
                }
                BirType::Enum { id, name, .. } => {
                    for &fid in &imp.methods {
                        if let Some(f) = module.function(fid) {
                            enum_methods
                                .entry(*id)
                                .or_default()
                                .insert(f.name.clone(), fid);
                            enum_methods_by_name
                                .entry(name.clone())
                                .or_default()
                                .insert(f.name.clone(), fid);
                        }
                    }
                }
                _ => {}
            }
        }

        Self {
            fn_modes,
            struct_methods,
            struct_methods_by_name,
            enum_methods,
            enum_methods_by_name,
            copy_structs,
            copy_enums,
        }
    }

    fn resolve_method(&self, receiver_ty: &BirType, name: &str) -> Option<FnId> {
        match peel_type(receiver_ty) {
            BirType::Struct {
                id, name: sname, ..
            } => self
                .struct_methods
                .get(id)
                .and_then(|m| m.get(name).copied())
                .or_else(|| {
                    self.struct_methods_by_name
                        .get(sname)
                        .and_then(|m| m.get(name).copied())
                }),
            BirType::Enum {
                id, name: ename, ..
            } => self
                .enum_methods
                .get(id)
                .and_then(|m| m.get(name).copied())
                .or_else(|| {
                    self.enum_methods_by_name
                        .get(ename)
                        .and_then(|m| m.get(name).copied())
                }),
            _ => None,
        }
    }

    fn is_copy(&self, ty: &BirType, generics: &[GenericParam]) -> bool {
        match ty {
            t if t.is_copy_primitive() => true,
            BirType::FnPtr { .. } => true,
            BirType::Ref {
                mode: BorrowMode::SharedRef,
                ..
            } => true,
            BirType::Ref { .. } => false,
            BirType::Tuple(elems) => elems.iter().all(|e| self.is_copy(e, generics)),
            BirType::Option(inner) => self.is_copy(inner, generics),
            BirType::Result { ok, err } => {
                self.is_copy(ok, generics) && self.is_copy(err, generics)
            }
            BirType::TypeParam { id, name } => generics
                .iter()
                .find(|g| g.id == *id || g.name == *name)
                .is_some_and(|g| g.bounds.iter().any(|b| b.trait_name == "Copy")),
            BirType::Struct { id, .. } => self.copy_structs.contains(id),
            BirType::Enum { id, .. } => self.copy_enums.contains(id),
            BirType::Named { name, .. } => bag_std_registry::StdRegistry::global()
                .find_type(name)
                .is_some_and(|t| t.is_copy),
            _ => false,
        }
    }
}

/// Phase 5: Runs backward liveness and rewrites every function in `module` with explicit
/// `Copy`/`Move`/`Borrow`/`MutBorrow`/`Clone` annotations and `L0001` diagnostics.
pub(crate) fn rewrite_ownership(
    module: &mut BirModule,
    config: &OwnershipConfig,
    diags: &mut bag_diag::DiagnosticBag,
) {
    let sigs = ModuleSigTable::build(module);
    for func in &mut module.functions {
        let mut rewriter = FnRewriter::new(func, &sigs, config, diags);
        let mut body = std::mem::take(&mut func.body);
        let empty_live = HashSet::new();
        rewriter.rewrite_block_backward(&mut body, &empty_live);
        func.body = body;
        let new_locals = std::mem::take(&mut rewriter.extra_locals);
        func.locals.extend(new_locals);
    }
}

struct FnRewriter<'a> {
    sigs: &'a ModuleSigTable,
    config: &'a OwnershipConfig,
    diags: &'a mut bag_diag::DiagnosticBag,

    generics: Vec<GenericParam>,
    local_info: HashMap<LocalId, (String, BirType, SmartPtrKind)>,
    param_modes: HashMap<LocalId, BorrowMode>,
    /// Bindings introduced by `for` loops over borrowed collections or borrowed `match` arms
    /// whose element type is non-Copy (behaving like `SharedRef` references).
    borrowed_bindings: HashSet<LocalId>,
    /// Locals declared outside an enclosing `While`/`For` loop (NEVER a last use inside the loop!).
    loop_outer_locals: HashSet<LocalId>,
    /// Active loop exit/continue liveness targets.
    loop_break_live: Option<HashSet<LocalId>>,
    loop_continue_live: Option<HashSet<LocalId>>,
    /// Newly allocated temporary locals (e.g. hoisted clones for simultaneous borrow conflicts).
    extra_locals: Vec<BirLocal>,
    next_local_id: u32,
    clone_tmp_counter: u32,
}

impl<'a> FnRewriter<'a> {
    fn new(
        func: &BirFn,
        sigs: &'a ModuleSigTable,
        config: &'a OwnershipConfig,
        diags: &'a mut bag_diag::DiagnosticBag,
    ) -> Self {
        let local_info = func
            .locals
            .iter()
            .map(|l| (l.id, (l.name.clone(), l.ty.clone(), l.ptr)))
            .collect();
        let param_modes = func.params.iter().map(|p| (p.local, p.borrow)).collect();
        let next_local_id = func.locals.iter().map(|l| l.id.0 + 1).max().unwrap_or(0);

        Self {
            sigs,
            config,
            diags,
            generics: func.generics.clone(),
            local_info,
            param_modes,
            borrowed_bindings: HashSet::new(),
            loop_outer_locals: HashSet::new(),
            loop_break_live: None,
            loop_continue_live: None,
            extra_locals: Vec::new(),
            next_local_id,
            clone_tmp_counter: 0,
        }
    }

    fn alloc_clone_temp(&mut self, ty: BirType, is_mut: bool, span: Span) -> LocalId {
        let id = LocalId(self.next_local_id);
        self.next_local_id += 1;
        let idx = self.clone_tmp_counter;
        self.clone_tmp_counter += 1;
        let name = format!("__clone_{idx}");
        let ptr = match &ty {
            BirType::SmartPtr { kind, .. } => *kind,
            _ => SmartPtrKind::None,
        };
        self.local_info.insert(id, (name.clone(), ty.clone(), ptr));
        self.extra_locals.push(BirLocal {
            id,
            name,
            ty,
            is_mut,
            ptr,
            span,
        });
        id
    }

    fn is_copy(&self, ty: &BirType) -> bool {
        self.sigs.is_copy(ty, &self.generics)
    }

    fn local_name(&self, id: LocalId) -> &str {
        self.local_info
            .get(&id)
            .map(|(n, _, _)| n.as_str())
            .unwrap_or("_")
    }

    fn local_ptr(&self, id: LocalId) -> SmartPtrKind {
        self.local_info
            .get(&id)
            .map(|(_, _, p)| *p)
            .unwrap_or(SmartPtrKind::None)
    }

    fn local_borrow_mode(&self, id: LocalId) -> BorrowMode {
        if let Some(&m) = self.param_modes.get(&id) {
            return m;
        }
        if self.borrowed_bindings.contains(&id) {
            return BorrowMode::SharedRef;
        }
        BorrowMode::Owned
    }

    fn emit_implicit_clone_lint(&mut self, name: &str, span: Span, reason: &str) {
        emit_lint(
            Diagnostic::lint(
                LintKind::ImplicitClone,
                format!("implicit `.clone()` inserted on `{name}` ({reason})"),
            )
            .with_primary_label(span, format!("`{name}` cloned automatically here"))
            .with_help("restructure ownership or call `.clone()` explicitly to silence this lint"),
            self.config,
            self.diags,
        );
    }

    /// Rewrites `stmts` in reverse order given `live_after` and returns the set of locals live
    /// at the entry of `stmts`.
    fn rewrite_block_backward(
        &mut self,
        stmts: &mut Vec<BirStmt>,
        live_after: &HashSet<LocalId>,
    ) -> HashSet<LocalId> {
        let mut live = live_after.clone();
        let mut result_rev: Vec<BirStmt> = Vec::with_capacity(stmts.len());

        for mut stmt in std::mem::take(stmts).into_iter().rev() {
            let mut hoisted_before: Vec<BirStmt> = Vec::new();
            live = self.rewrite_stmt_backward(&mut stmt, &live, &mut hoisted_before);
            result_rev.push(stmt);
            // Push hoisted statements in reverse so after final `.reverse()` they appear right
            // BEFORE `stmt` in their original order!
            for h in hoisted_before.into_iter().rev() {
                result_rev.push(h);
            }
        }

        result_rev.reverse();
        *stmts = result_rev;
        live
    }

    fn rewrite_stmt_backward(
        &mut self,
        stmt: &mut BirStmt,
        live_after: &HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) -> HashSet<LocalId> {
        let mut live = live_after.clone();

        match &mut stmt.kind {
            BirStmtKind::Let { local, value } => {
                // `local` is freshly defined here, so it is not live before this statement.
                live.remove(local);
                self.rewrite_expr(value, BorrowMode::Owned, &mut live, hoisted);
                live
            }

            BirStmtKind::Assign { target, value } => {
                // Full local reassignment `x = expr` kills `x` before evaluating `expr`!
                // Partial assignment (`x.f = expr`, `x[i] = expr`, `*x = expr`) keeps `x` live.
                match target {
                    BirPlace::Local(lid) => {
                        live.remove(lid);
                    }
                    _ => {
                        let root = root_place_local(target);
                        live.insert(root);
                    }
                }
                self.rewrite_place_indices(target, &mut live, hoisted);
                self.rewrite_expr(value, BorrowMode::Owned, &mut live, hoisted);
                live
            }

            BirStmtKind::AugAssign { target, value, .. } => {
                let root = root_place_local(target);
                live.insert(root);
                self.rewrite_place_indices(target, &mut live, hoisted);
                self.rewrite_expr(value, BorrowMode::SharedRef, &mut live, hoisted);
                live
            }

            BirStmtKind::Expr(expr) => {
                // Only bare local expression statements read without moving; calls and other
                // rvalue expression statements evaluate normally and discard their result.
                let mode = if matches!(strip_ownership_wrappers(expr).kind, BirExprKind::Local(_)) {
                    BorrowMode::SharedRef
                } else {
                    BorrowMode::Owned
                };
                self.rewrite_expr(expr, mode, &mut live, hoisted);
                live
            }

            BirStmtKind::Return(opt_expr) => {
                // Returning terminates the function immediately — nothing after this point (not
                // even an enclosing loop iteration!) can execute.
                let mut ret_live = HashSet::new();
                if let Some(expr) = opt_expr {
                    let saved_outer = std::mem::take(&mut self.loop_outer_locals);
                    self.rewrite_expr(expr, BorrowMode::Owned, &mut ret_live, hoisted);
                    self.loop_outer_locals = saved_outer;
                }
                ret_live
            }

            BirStmtKind::Raise(expr) => {
                let mut raise_live = HashSet::new();
                let saved_outer = std::mem::take(&mut self.loop_outer_locals);
                self.rewrite_expr(expr, BorrowMode::Owned, &mut raise_live, hoisted);
                self.loop_outer_locals = saved_outer;
                raise_live
            }

            BirStmtKind::Break => self
                .loop_break_live
                .clone()
                .unwrap_or_else(|| live_after.clone()),

            BirStmtKind::Continue => self
                .loop_continue_live
                .clone()
                .unwrap_or_else(|| live_after.clone()),

            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                // Both branches inherit the SAME `live_after` (mutually exclusive paths!), so a
                // last-use move in `then` AND a last-use move in `else` both emit ZERO clones!
                let live_then = self.rewrite_block_backward(then_body, live_after);
                let live_else = self.rewrite_block_backward(else_body, live_after);
                let mut merged = live_then;
                merged.extend(live_else);
                self.rewrite_expr(cond, BorrowMode::SharedRef, &mut merged, hoisted);
                merged
            }

            BirStmtKind::While { cond, body } => {
                let declared_inside = collect_declared_locals(body);
                let mut body_reads = HashSet::new();
                collect_expr_reads(cond, &mut body_reads);
                collect_stmts_reads(body, &mut body_reads);
                for d in &declared_inside {
                    body_reads.remove(d);
                }

                // Everything live after the loop OR read anywhere in the loop condition/body is
                // live at loop back-edge.
                let mut loop_head_live = live_after.clone();
                loop_head_live.extend(&body_reads);

                // Every local not declared inside this loop is a loop-outer local (NEVER a last
                // use inside the loop!).
                let saved_outer = self.loop_outer_locals.clone();
                let saved_break = self.loop_break_live.replace(live_after.clone());
                let saved_cont = self.loop_continue_live.replace(loop_head_live.clone());

                for &lid in self.local_info.keys() {
                    if !declared_inside.contains(&lid) {
                        self.loop_outer_locals.insert(lid);
                    }
                }

                let live_before_body = self.rewrite_block_backward(body, &loop_head_live);

                self.loop_outer_locals = saved_outer;
                self.loop_break_live = saved_break;
                self.loop_continue_live = saved_cont;

                let mut live_before_loop = live_after.clone();
                live_before_loop.extend(live_before_body);
                self.rewrite_expr(cond, BorrowMode::SharedRef, &mut live_before_loop, hoisted);
                live_before_loop
            }

            BirStmtKind::For {
                binding,
                iter,
                by_ref,
                body,
            } => {
                // Decide borrow vs move on `iter`:
                // Per Lane E (`bag-codegen-rust`) alignment (#29), `BirStmtKind::For` emits
                // `&`/`&mut` directly from `by_ref`, so we MUST NOT also wrap `iter` in
                // `BirExprKind::Borrow` when `by_ref == BorrowMode::SharedRef`!
                // - Owned non-Copy local live after loop or loop-outer -> `by_ref = SharedRef`,
                //   `iter` kept as bare `Local(lid)` (codegen emits `for x in &xs`).
                // - Already-borrowed `SharedRef` param -> `by_ref = Owned` (avoid `&&xs`),
                //   `iter` as `Copy(Local(lid))`, while `binding` is still treated as borrowed.
                // - Owned non-Copy local NOT live after loop -> `by_ref = Owned`, `iter = Move(Local(lid))`.
                let iter_inner = strip_ownership_wrappers(iter);
                let iter_is_range = matches!(&iter_inner.kind, BirExprKind::Range { .. })
                    || matches!(
                        &iter_inner.kind,
                        BirExprKind::Call {
                            callee: BirCallee::Builtin(n),
                            ..
                        } if n == "range"
                    );

                let mut already_ref_iter = false;
                let mut borrow_iter_local: Option<LocalId> = None;
                let iter_mode = if iter_is_range {
                    BorrowMode::Owned
                } else if let BirExprKind::Local(lid) = iter_inner.kind {
                    let is_copy_iter = self.is_copy(&iter_inner.ty);
                    let already_ref = self.local_borrow_mode(lid) != BorrowMode::Owned;
                    let live_or_outer =
                        live_after.contains(&lid) || self.loop_outer_locals.contains(&lid);
                    if !is_copy_iter && already_ref {
                        already_ref_iter = true;
                        BorrowMode::Owned
                    } else if !is_copy_iter && live_or_outer {
                        borrow_iter_local = Some(lid);
                        BorrowMode::SharedRef
                    } else {
                        BorrowMode::Owned
                    }
                } else {
                    BorrowMode::Owned
                };
                *by_ref = iter_mode;

                // If iterating by `&` (either via `by_ref` or an already-borrowed param) over
                // non-Copy elements, `binding` is a borrowed reference inside `body`.
                let binding_is_borrowed_non_copy = (iter_mode == BorrowMode::SharedRef
                    || already_ref_iter)
                    && self
                        .local_info
                        .get(binding)
                        .is_some_and(|(_, ty, _)| !self.is_copy(ty));
                if binding_is_borrowed_non_copy {
                    self.borrowed_bindings.insert(*binding);
                }

                let mut declared_inside = collect_declared_locals(body);
                declared_inside.insert(*binding);
                let mut body_reads = HashSet::new();
                collect_stmts_reads(body, &mut body_reads);
                for d in &declared_inside {
                    body_reads.remove(d);
                }

                let mut loop_head_live = live_after.clone();
                loop_head_live.extend(&body_reads);

                let saved_outer = self.loop_outer_locals.clone();
                let saved_break = self.loop_break_live.replace(live_after.clone());
                let saved_cont = self.loop_continue_live.replace(loop_head_live.clone());

                for &lid in self.local_info.keys() {
                    if !declared_inside.contains(&lid) {
                        self.loop_outer_locals.insert(lid);
                    }
                }

                let mut live_before_body = self.rewrite_block_backward(body, &loop_head_live);
                live_before_body.remove(binding);

                self.loop_outer_locals = saved_outer;
                self.loop_break_live = saved_break;
                self.loop_continue_live = saved_cont;

                if binding_is_borrowed_non_copy {
                    self.borrowed_bindings.remove(binding);
                }

                let mut live_before_loop = live_after.clone();
                live_before_loop.extend(live_before_body);
                if let Some(lid) = borrow_iter_local {
                    // Keep `iter` unwrapped (`Local(lid)`) since `by_ref = SharedRef` already
                    // instructs codegen to emit `&iter`!
                    *iter = BirExpr::new(BirExprKind::Local(lid), iter_inner.ty.clone(), iter.span);
                    live_before_loop.insert(lid);
                } else if already_ref_iter {
                    self.rewrite_expr(iter, BorrowMode::SharedRef, &mut live_before_loop, hoisted);
                } else {
                    self.rewrite_expr(iter, BorrowMode::Owned, &mut live_before_loop, hoisted);
                }
                live_before_loop
            }

            BirStmtKind::Match { scrutinee, arms } => {
                // Determine if scrutinee must be borrowed (live after match, loop-outer, or
                // already a borrowed reference) vs moved on last use.
                let scrut_inner = strip_ownership_wrappers(scrutinee);
                let borrow_scrut = if let BirExprKind::Local(lid) = scrut_inner.kind {
                    !self.is_copy(&scrut_inner.ty)
                        && (live_after.contains(&lid)
                            || self.loop_outer_locals.contains(&lid)
                            || self.local_borrow_mode(lid) != BorrowMode::Owned)
                } else {
                    false
                };

                let mut merged = HashSet::new();
                for arm in arms.iter_mut() {
                    let mut arm_binds = Vec::new();
                    collect_pattern_binds_mut(&mut arm.pattern, borrow_scrut, &mut arm_binds);

                    let mut borrowed_arm_binds = Vec::new();
                    if borrow_scrut {
                        for &b in &arm_binds {
                            if self
                                .local_info
                                .get(&b)
                                .is_some_and(|(_, ty, _)| !self.is_copy(ty))
                            {
                                self.borrowed_bindings.insert(b);
                                borrowed_arm_binds.push(b);
                            }
                        }
                    }

                    let mut arm_live = self.rewrite_block_backward(&mut arm.body, live_after);
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite_expr(guard, BorrowMode::SharedRef, &mut arm_live, hoisted);
                    }
                    for b in &arm_binds {
                        arm_live.remove(b);
                    }
                    for b in borrowed_arm_binds {
                        self.borrowed_bindings.remove(&b);
                    }
                    merged.extend(arm_live);
                }

                let scrut_mode = if borrow_scrut {
                    BorrowMode::SharedRef
                } else {
                    BorrowMode::Owned
                };
                self.rewrite_expr(scrutinee, scrut_mode, &mut merged, hoisted);
                merged
            }

            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                let mut live_before = self.rewrite_block_backward(body, live_after);
                if let Some(b) = binding {
                    live_before.remove(b);
                }
                self.rewrite_expr(resource, BorrowMode::Owned, &mut live_before, hoisted);
                live_before
            }

            BirStmtKind::Spawn { body, captured } => {
                let mut live_before = self.rewrite_block_backward(body, &HashSet::new());
                live_before.extend(live_after.iter().copied());
                for &c in captured.iter() {
                    live_before.insert(c);
                }
                live_before
            }

            BirStmtKind::UnsafeBlock { body } => self.rewrite_block_backward(body, live_after),

            BirStmtKind::InlineRust { .. } => live,
        }
    }

    fn rewrite_place_indices(
        &mut self,
        place: &mut BirPlace,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        match place {
            BirPlace::Local(_) => {}
            BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
                self.rewrite_place_indices(base, live, hoisted);
            }
            BirPlace::Index { base, index } => {
                self.rewrite_expr(index, BorrowMode::Owned, live, hoisted);
                self.rewrite_place_indices(base, live, hoisted);
            }
        }
    }

    /// Rewrites `expr` in place to satisfy `expected` (`Owned`, `SharedRef`, `MutRef`) given the
    /// current backward `live` set (updating `live` with all locals used by `expr`).
    fn rewrite_expr(
        &mut self,
        expr: &mut BirExpr,
        expected: BorrowMode,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        let span = expr.span;

        // Avoid double-wrapping already-explicit `Clone`, `WrapPtr`, `UnwrapPtr`, `Copy`, `Move`,
        // `Borrow`, `MutBorrow` while still rewriting their inner expressions cleanly.
        match &mut expr.kind {
            BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {
                if expected == BorrowMode::MutRef
                    || (expected == BorrowMode::SharedRef && !self.is_copy(&expr.ty))
                {
                    self.wrap_rvalue_if_borrowed(expr, expected);
                }
            }
            BirExprKind::Closure {
                params,
                body,
                is_move,
                ..
            } => {
                // Keep outer captured locals live inside the closure body so closures remain `Fn`
                // (never moving an outer non-Copy local on a single invocation).
                let param_ids: HashSet<LocalId> = params.iter().map(|(id, _, _)| *id).collect();
                let mut captured = HashSet::new();
                collect_expr_reads(body, &mut captured);
                captured.retain(|id| !param_ids.contains(id));

                // For `move` closures (returned closures or `'static` stdlib callbacks), hoist
                // `let __cap_k = implicit_clone(x);` for any non-Copy captured local that is still
                // live after this closure, then remap the capture inside `body` to `__cap_k`.
                let mut cap_remap: HashMap<LocalId, LocalId> = HashMap::new();
                if *is_move {
                    let mut sorted_caps: Vec<LocalId> = captured.iter().copied().collect();
                    sorted_caps.sort();
                    for cap_id in sorted_caps {
                        if !live.contains(&cap_id) {
                            continue;
                        }
                        let Some((_, cap_ty, _)) = self.local_info.get(&cap_id).cloned() else {
                            continue;
                        };
                        if self.is_copy(&cap_ty) {
                            continue;
                        }
                        let clone_lid = self.alloc_clone_temp(cap_ty.clone(), false, span);
                        let clone_expr = BirExpr::new(
                            BirExprKind::Clone {
                                expr: Box::new(BirExpr::new(
                                    BirExprKind::Local(cap_id),
                                    cap_ty.clone(),
                                    span,
                                )),
                                implicit: true,
                            },
                            cap_ty,
                            span,
                        );
                        hoisted.push(BirStmt::new(
                            BirStmtKind::Let {
                                local: clone_lid,
                                value: clone_expr,
                            },
                            span,
                        ));
                        cap_remap.insert(cap_id, clone_lid);
                    }
                    if !cap_remap.is_empty() {
                        remap_expr_locals(body, &cap_remap);
                    }
                }

                let mut body_live = live.clone();
                for &cid in &captured {
                    body_live.insert(*cap_remap.get(&cid).unwrap_or(&cid));
                }
                let mut body_hoisted = Vec::new();
                self.rewrite_expr(body, BorrowMode::Owned, &mut body_live, &mut body_hoisted);
                if !body_hoisted.is_empty() {
                    let bty = body.ty.clone();
                    let bspan = body.span;
                    let old_body = std::mem::replace(
                        body.as_mut(),
                        BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), bty.clone(), bspan),
                    );
                    **body = BirExpr::new(
                        BirExprKind::Block {
                            stmts: body_hoisted,
                            tail: Some(Box::new(old_body)),
                        },
                        bty,
                        bspan,
                    );
                }
                live.extend(captured);
                if expected == BorrowMode::MutRef
                    || (expected == BorrowMode::SharedRef && !self.is_copy(&expr.ty))
                {
                    self.wrap_rvalue_if_borrowed(expr, expected);
                }
            }

            BirExprKind::Local(lid) => {
                let lid = *lid;
                let expr_ty = expr.ty.clone();
                let is_copy = self.is_copy(&expr_ty);
                let ptr_kind = self.local_ptr(lid);
                let lmode = self.local_borrow_mode(lid);

                let replacement = match expected {
                    BorrowMode::SharedRef => match lmode {
                        BorrowMode::SharedRef => {
                            // Already `&T`! Copy the reference handle without double-borrowing.
                            BirExpr::new(
                                BirExprKind::Copy(Box::new(BirExpr::new(
                                    BirExprKind::Local(lid),
                                    expr_ty.clone(),
                                    span,
                                ))),
                                expr_ty,
                                span,
                            )
                        }
                        BorrowMode::MutRef => {
                            // Reborrow `&mut T` as `&T` directly (`x`, NOT `&x` which is `&&mut T`!).
                            BirExpr::new(BirExprKind::Local(lid), expr_ty, span)
                        }
                        BorrowMode::Owned => {
                            if is_copy {
                                BirExpr::new(
                                    BirExprKind::Copy(Box::new(BirExpr::new(
                                        BirExprKind::Local(lid),
                                        expr_ty.clone(),
                                        span,
                                    ))),
                                    expr_ty,
                                    span,
                                )
                            } else {
                                BirExpr::new(
                                    BirExprKind::Borrow(Box::new(BirExpr::new(
                                        BirExprKind::Local(lid),
                                        expr_ty.clone(),
                                        span,
                                    ))),
                                    BirType::borrowed(BorrowMode::SharedRef, expr_ty),
                                    span,
                                )
                            }
                        }
                    },

                    BorrowMode::MutRef => match lmode {
                        BorrowMode::MutRef => {
                            // Already `&mut T`: Rust implicitly reborrows `x` (NOT `&mut x`!).
                            BirExpr::new(BirExprKind::Local(lid), expr_ty, span)
                        }
                        BorrowMode::Owned | BorrowMode::SharedRef => BirExpr::new(
                            BirExprKind::MutBorrow(Box::new(BirExpr::new(
                                BirExprKind::Local(lid),
                                expr_ty.clone(),
                                span,
                            ))),
                            BirType::borrowed(BorrowMode::MutRef, expr_ty),
                            span,
                        ),
                    },

                    BorrowMode::Owned => {
                        if is_copy {
                            BirExpr::new(
                                BirExprKind::Copy(Box::new(BirExpr::new(
                                    BirExprKind::Local(lid),
                                    expr_ty.clone(),
                                    span,
                                ))),
                                expr_ty,
                                span,
                            )
                        } else if lmode != BorrowMode::Owned {
                            // Moving out of a borrowed binding (e.g. borrowed `for` item or
                            // borrowed `match` binding) requires cloning!
                            let name = self.local_name(lid).to_owned();
                            self.emit_implicit_clone_lint(&name, span, "value is borrowed");
                            BirExpr::new(
                                BirExprKind::Clone {
                                    expr: Box::new(BirExpr::new(
                                        BirExprKind::Local(lid),
                                        expr_ty.clone(),
                                        span,
                                    )),
                                    implicit: true,
                                },
                                expr_ty,
                                span,
                            )
                        } else {
                            let is_live_after = live.contains(&lid);
                            let is_loop_outer = self.loop_outer_locals.contains(&lid);
                            if !is_live_after && !is_loop_outer {
                                // Last use! Zero-cost move!
                                BirExpr::new(
                                    BirExprKind::Move(Box::new(BirExpr::new(
                                        BirExprKind::Local(lid),
                                        expr_ty.clone(),
                                        span,
                                    ))),
                                    expr_ty,
                                    span,
                                )
                            } else if is_shared_handle_ptr(ptr_kind) {
                                // Cheap `Rc::clone` / `Arc::clone` ref-count bump (NOT `L0001`).
                                BirExpr::new(
                                    BirExprKind::Clone {
                                        expr: Box::new(BirExpr::new(
                                            BirExprKind::Local(lid),
                                            expr_ty.clone(),
                                            span,
                                        )),
                                        implicit: false,
                                    },
                                    expr_ty,
                                    span,
                                )
                            } else {
                                let name = self.local_name(lid).to_owned();
                                let reason = if is_loop_outer {
                                    "loop-outer value consumed inside loop"
                                } else {
                                    "value used again after move"
                                };
                                self.emit_implicit_clone_lint(&name, span, reason);
                                BirExpr::new(
                                    BirExprKind::Clone {
                                        expr: Box::new(BirExpr::new(
                                            BirExprKind::Local(lid),
                                            expr_ty.clone(),
                                            span,
                                        )),
                                        implicit: true,
                                    },
                                    expr_ty,
                                    span,
                                )
                            }
                        }
                    }
                };

                *expr = replacement;
                live.insert(lid);
            }

            // Pre-existing ownership wrappers from hand-built fixtures: strip and re-process so
            // ownership analysis stays idempotent without double-wrapping.
            BirExprKind::Copy(inner) | BirExprKind::Move(inner) => {
                let mut unwrapped = std::mem::replace(
                    inner.as_mut(),
                    BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                );
                self.rewrite_expr(&mut unwrapped, expected, live, hoisted);
                *expr = unwrapped;
            }
            BirExprKind::Borrow(inner) => {
                let mut unwrapped = std::mem::replace(
                    inner.as_mut(),
                    BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                );
                self.rewrite_expr(&mut unwrapped, BorrowMode::SharedRef, live, hoisted);
                *expr = unwrapped;
            }
            BirExprKind::MutBorrow(inner) => {
                let mut unwrapped = std::mem::replace(
                    inner.as_mut(),
                    BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                );
                self.rewrite_expr(&mut unwrapped, BorrowMode::MutRef, live, hoisted);
                *expr = unwrapped;
            }

            BirExprKind::Clone { expr: inner, .. } => {
                // Cloning only reads `inner`; mark inner's root local live without moving it.
                self.mark_expr_subreads(inner, live, hoisted);
                if expected == BorrowMode::SharedRef && !self.is_copy(&expr.ty) {
                    let cloned = std::mem::replace(
                        expr,
                        BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                    );
                    let ty = BirType::borrowed(BorrowMode::SharedRef, cloned.ty.clone());
                    *expr = BirExpr::new(BirExprKind::Borrow(Box::new(cloned)), ty, span);
                }
            }

            BirExprKind::WrapPtr { expr: inner, .. } => {
                self.rewrite_expr(inner, BorrowMode::Owned, live, hoisted);
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::UnwrapPtr {
                expr: inner,
                mutable,
                ..
            } => {
                // Unwrapping a smart pointer borrows the smart-pointer handle; do NOT move/clone
                // the smart pointer local itself!
                if let BirExprKind::Local(lid) = inner.kind {
                    live.insert(lid);
                } else {
                    let m = if *mutable {
                        BorrowMode::MutRef
                    } else {
                        BorrowMode::SharedRef
                    };
                    self.rewrite_expr(inner, m, live, hoisted);
                }
            }

            BirExprKind::Unary { op: _, operand } => {
                let op_mode = if matches!(operand.ty, BirType::TypeParam { .. }) {
                    BorrowMode::Owned
                } else {
                    BorrowMode::SharedRef
                };
                self.rewrite_expr(operand, op_mode, live, hoisted);
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Binary { op, lhs, rhs } => {
                let is_cmp = matches!(
                    op,
                    BirBinOp::Eq
                        | BirBinOp::Ne
                        | BirBinOp::Lt
                        | BirBinOp::Le
                        | BirBinOp::Gt
                        | BirBinOp::Ge
                        | BirBinOp::And
                        | BirBinOp::Or
                );
                if is_cmp {
                    // Comparison operators in Rust implicitly borrow both sides (`PartialEq::eq(&a, &b)`).
                    // Rewrite Copy locals to `Copy(...)`, keep non-Copy locals as read-only places
                    // so `a == "foo"` never turns into `&a == "foo"` (`&String == &str`).
                    self.rewrite_cmp_operand(rhs, live, hoisted);
                    self.rewrite_cmp_operand(lhs, live, hoisted);
                } else {
                    let rhs_mode =
                        if self.is_copy(&rhs.ty) || matches!(rhs.ty, BirType::TypeParam { .. }) {
                            BorrowMode::Owned
                        } else {
                            BorrowMode::SharedRef
                        };
                    let lhs_mode =
                        if self.is_copy(&lhs.ty) || matches!(lhs.ty, BirType::TypeParam { .. }) {
                            BorrowMode::Owned
                        } else {
                            BorrowMode::SharedRef
                        };
                    // Right-to-left evaluation order!
                    self.rewrite_expr(rhs, rhs_mode, live, hoisted);
                    self.rewrite_expr(lhs, lhs_mode, live, hoisted);
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Cast { expr: inner, .. } => {
                self.rewrite_expr(inner, BorrowMode::Owned, live, hoisted);
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Call { .. } => {
                self.rewrite_call_expr(expr, expected, live, hoisted);
            }

            BirExprKind::StructInit { fields, .. } => {
                for (_, fval) in fields.iter_mut().rev() {
                    self.rewrite_expr(fval, BorrowMode::Owned, live, hoisted);
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::EnumInit { fields, .. } => {
                for (_, fval) in fields.iter_mut().rev() {
                    self.rewrite_expr(fval, BorrowMode::Owned, live, hoisted);
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Field { base, .. } => {
                let field_ty = expr.ty.clone();
                let field_copy = self.is_copy(&field_ty);
                let base_root = root_expr_local(base);
                // Snapshot whether `base_root` is live AFTER this expression BEFORE recording this
                // field read into `live`, so last-use field moves don't falsely see `base` as live.
                let base_live_after = base_root.is_some_and(|lid| live.contains(&lid));
                let base_behind_shared_ptr = matches!(
                    base.kind,
                    BirExprKind::UnwrapPtr {
                        kind: SmartPtrKind::Rc | SmartPtrKind::Arc,
                        ..
                    }
                );

                // Keep `base` as a place (do not wrap `base` in `Move(Local(p))` inside `p.x`).
                self.mark_place_expr_reads(base, live, hoisted);

                match expected {
                    BorrowMode::Owned if field_copy => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(BirExprKind::Copy(Box::new(inner)), field_ty, span);
                    }
                    BorrowMode::Owned => {
                        // Moving a non-Copy field out of a struct:
                        // If base is borrowed, behind `Rc`/`Arc`, live after, or loop-outer -> implicit clone!
                        let must_clone = base_behind_shared_ptr
                            || base_root.is_some_and(|lid| {
                                self.local_borrow_mode(lid) != BorrowMode::Owned
                                    || base_live_after
                                    || self.loop_outer_locals.contains(&lid)
                            });
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        if must_clone {
                            let name = base_root
                                .map(|id| self.local_name(id).to_owned())
                                .unwrap_or_else(|| "field".to_owned());
                            self.emit_implicit_clone_lint(
                                &name,
                                span,
                                "moving non-Copy field while owner is still live or borrowed",
                            );
                            *expr = BirExpr::new(
                                BirExprKind::Clone {
                                    expr: Box::new(inner),
                                    implicit: true,
                                },
                                field_ty,
                                span,
                            );
                        } else {
                            *expr =
                                BirExpr::new(BirExprKind::Move(Box::new(inner)), field_ty, span);
                        }
                    }
                    BorrowMode::SharedRef if !field_copy => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(
                            BirExprKind::Borrow(Box::new(inner)),
                            BirType::borrowed(BorrowMode::SharedRef, field_ty),
                            span,
                        );
                    }
                    BorrowMode::MutRef => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(
                            BirExprKind::MutBorrow(Box::new(inner)),
                            BirType::borrowed(BorrowMode::MutRef, field_ty),
                            span,
                        );
                    }
                    BorrowMode::SharedRef => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(BirExprKind::Copy(Box::new(inner)), field_ty, span);
                    }
                }
                if let Some(lid) = base_root {
                    live.insert(lid);
                }
            }

            BirExprKind::Index { base, index } => {
                let elem_ty = expr.ty.clone();
                let elem_copy = self.is_copy(&elem_ty);
                let base_root = root_expr_local(base);

                self.rewrite_expr(index, BorrowMode::Owned, live, hoisted);
                self.mark_place_expr_reads(base, live, hoisted);

                match expected {
                    BorrowMode::Owned if elem_copy => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(BirExprKind::Copy(Box::new(inner)), elem_ty, span);
                    }
                    BorrowMode::Owned => {
                        // Rust forbids moving out of an indexed slice/Vec (`E0507`), so cloning
                        // a non-Copy indexed element is always required!
                        let name = base_root
                            .map(|id| format!("{}[..]", self.local_name(id)))
                            .unwrap_or_else(|| "index".to_owned());
                        self.emit_implicit_clone_lint(
                            &name,
                            span,
                            "cannot move non-Copy element out of indexed collection",
                        );
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(
                            BirExprKind::Clone {
                                expr: Box::new(inner),
                                implicit: true,
                            },
                            elem_ty,
                            span,
                        );
                    }
                    BorrowMode::SharedRef if !elem_copy => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(
                            BirExprKind::Borrow(Box::new(inner)),
                            BirType::borrowed(BorrowMode::SharedRef, elem_ty),
                            span,
                        );
                    }
                    BorrowMode::MutRef => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(
                            BirExprKind::MutBorrow(Box::new(inner)),
                            BirType::borrowed(BorrowMode::MutRef, elem_ty),
                            span,
                        );
                    }
                    BorrowMode::SharedRef => {
                        let inner = std::mem::replace(
                            expr,
                            BirExpr::new(
                                BirExprKind::Lit(bag_bir::BirLit::Unit),
                                BirType::Unit,
                                span,
                            ),
                        );
                        *expr = BirExpr::new(BirExprKind::Copy(Box::new(inner)), elem_ty, span);
                    }
                }
                if let Some(lid) = base_root {
                    live.insert(lid);
                }
            }

            BirExprKind::Tuple(elems) | BirExprKind::List(elems) => {
                for e in elems.iter_mut().rev() {
                    self.rewrite_expr(e, BorrowMode::Owned, live, hoisted);
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Dict(entries) => {
                for (k, v) in entries.iter_mut().rev() {
                    self.rewrite_expr(v, BorrowMode::Owned, live, hoisted);
                    self.rewrite_expr(k, BorrowMode::Owned, live, hoisted);
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Format { parts } => {
                for p in parts.iter_mut().rev() {
                    if let BirFormatPart::Expr { expr: e, .. } = p {
                        let e_mode = if self.is_copy(&e.ty) {
                            BorrowMode::Owned
                        } else {
                            BorrowMode::SharedRef
                        };
                        self.rewrite_expr(e, e_mode, live, hoisted);
                    }
                }
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Some(inner)
            | BirExprKind::Ok(inner)
            | BirExprKind::Err(inner)
            | BirExprKind::Raise(inner) => {
                self.rewrite_expr(inner, BorrowMode::Owned, live, hoisted);
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::TryPropagate(inner) | BirExprKind::Await { inner } => {
                self.rewrite_expr(inner, BorrowMode::Owned, live, hoisted);
                self.wrap_rvalue_if_borrowed(expr, expected);
            }

            BirExprKind::Range { start, end, .. } => {
                if let Some(e) = end {
                    self.rewrite_expr(e, BorrowMode::Owned, live, hoisted);
                }
                if let Some(s) = start {
                    self.rewrite_expr(s, BorrowMode::Owned, live, hoisted);
                }
            }

            BirExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                let mut then_live = live.clone();
                let mut else_live = live.clone();
                self.rewrite_expr(then_expr, expected, &mut then_live, hoisted);
                self.rewrite_expr(else_expr, expected, &mut else_live, hoisted);
                *live = then_live;
                live.extend(else_live);
                self.rewrite_expr(cond, BorrowMode::SharedRef, live, hoisted);
            }

            BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
                if let Some(t) = tail {
                    self.rewrite_expr(t, expected, live, hoisted);
                }
                *live = self.rewrite_block_backward(stmts, live);
            }

            BirExprKind::Spawn { body, captured } => {
                let _ = self.rewrite_block_backward(body, &HashSet::new());
                for &c in captured.iter() {
                    live.insert(c);
                }
            }
        }
    }

    fn rewrite_call_expr(
        &mut self,
        expr: &mut BirExpr,
        expected: BorrowMode,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        let BirExprKind::Call { callee, args, .. } = &mut expr.kind else {
            return;
        };

        // Determine expected `BorrowMode` for receiver (if Method) and each argument.
        let (recv_mode, arg_modes): (Option<BorrowMode>, Vec<BorrowMode>) = match callee {
            BirCallee::Fn(fid, _) => {
                let ms = self.sigs.fn_modes.get(fid);
                let ams = args
                    .iter()
                    .enumerate()
                    .map(|(i, _)| {
                        ms.and_then(|v| v.get(i).copied())
                            .unwrap_or(BorrowMode::Owned)
                    })
                    .collect();
                (None, ams)
            }
            BirCallee::Method { receiver, name } => {
                if let Some(mfid) = self.sigs.resolve_method(&receiver.ty, name) {
                    let ms = self.sigs.fn_modes.get(&mfid);
                    let rm = ms
                        .and_then(|v| v.first().copied())
                        .unwrap_or(BorrowMode::SharedRef);
                    let ams = args
                        .iter()
                        .enumerate()
                        .map(|(i, _)| {
                            ms.and_then(|v| v.get(i + 1).copied())
                                .unwrap_or(BorrowMode::Owned)
                        })
                        .collect();
                    (Some(rm), ams)
                } else {
                    let (rm, ams) = stdlib_method_arg_modes(&receiver.ty, name, args.len());
                    (Some(rm), ams)
                }
            }
            BirCallee::Builtin(name) => {
                let ams = args
                    .iter()
                    .map(|a| {
                        let c = self.is_copy(&a.ty);
                        builtin_arg_mode(name, c)
                    })
                    .collect();
                (None, ams)
            }
            BirCallee::External(name) => (None, stdlib_external_arg_modes(name, args.len())),
            BirCallee::Value(_) => (None, vec![BorrowMode::Owned; args.len()]),
        };

        // Detect simultaneous conflicting borrows on the SAME local across `[receiver?, arg0, ...]`!
        // Examples:
        // - `f(&mut x, &x)` or `f(&x, &mut x)` -> E0502
        // - `f(&mut x, &mut x)` -> E0499
        // - `f(&x, move(x))` -> E0505
        // - `x.extend(&x)` -> E0502
        // Resolution: hoist `let [mut] __clone_k = implicit_clone(x);` before the call and pass
        // `__clone_k` in the conflicting operand slot, emitting `L0001`!
        let mut operand_roots: Vec<(Option<LocalId>, BorrowMode)> = Vec::new();
        let has_receiver = matches!(callee, BirCallee::Method { .. });
        if let BirCallee::Method { receiver, .. } = callee {
            operand_roots.push((
                root_expr_local(receiver),
                recv_mode.unwrap_or(BorrowMode::SharedRef),
            ));
        }
        for (arg, &am) in args.iter().zip(arg_modes.iter()) {
            operand_roots.push((root_expr_local(arg), am));
        }

        // Map local -> list of `(operand_idx, mode)` occurrences (ignoring Copy locals and
        // `SharedRef` params which can be freely shared).
        let mut by_local: HashMap<LocalId, Vec<(usize, BorrowMode)>> = HashMap::new();
        for (idx, (root, mode)) in operand_roots.iter().enumerate() {
            if let Some(lid) = *root {
                let is_copy = self
                    .local_info
                    .get(&lid)
                    .is_some_and(|(_, ty, _)| self.is_copy(ty));
                if !is_copy {
                    by_local.entry(lid).or_default().push((idx, *mode));
                }
            }
        }

        let mut conflict_clone_slots: HashSet<usize> = HashSet::new();
        for occurrences in by_local.values() {
            if occurrences.len() < 2 {
                continue;
            }
            let has_mut = occurrences.iter().any(|(_, m)| *m == BorrowMode::MutRef);
            let has_owned = occurrences.iter().any(|(_, m)| *m == BorrowMode::Owned);
            let has_shared = occurrences.iter().any(|(_, m)| *m == BorrowMode::SharedRef);

            if has_mut {
                // Keep the FIRST `MutRef` slot targeting the original variable so mutations take
                // effect on it; clone all other conflicting slots (`SharedRef`, extra `MutRef`,
                // or `Owned`) into hoisted temporaries!
                let first_mut_slot = occurrences
                    .iter()
                    .find(|(_, m)| *m == BorrowMode::MutRef)
                    .map(|(i, _)| *i)
                    .unwrap();
                for &(slot, _) in occurrences {
                    if slot != first_mut_slot {
                        conflict_clone_slots.insert(slot);
                    }
                }
            } else if has_owned && has_shared {
                // Borrow + move on the same local in one call (`f(&x, x)` causes E0505 even if `x`
                // isn't used afterwards!). Clone the borrowed slot into a hoisted temporary so
                // the `Owned` slot can still move (if last use).
                for &(slot, mode) in occurrences {
                    if mode == BorrowMode::SharedRef {
                        conflict_clone_slots.insert(slot);
                    }
                }
            }
        }

        // Hoist clones for any conflicting slots BEFORE rewriting the remaining operands.
        let mut hoisted_slots: HashSet<usize> = HashSet::new();
        let mut ordered_conflicts: Vec<usize> = conflict_clone_slots.into_iter().collect();
        ordered_conflicts.sort();

        for slot in ordered_conflicts {
            let target_expr: Option<&mut BirExpr> = if has_receiver {
                if slot == 0 {
                    match callee {
                        BirCallee::Method { receiver, .. } => Some(receiver.as_mut()),
                        _ => None,
                    }
                } else {
                    args.get_mut(slot - 1)
                }
            } else {
                args.get_mut(slot)
            };

            if let Some(arg_expr) = target_expr {
                let mode = operand_roots[slot].1;
                let arg_span = arg_expr.span;
                let arg_ty = arg_expr.ty.clone();
                let name = operand_roots[slot]
                    .0
                    .map(|lid| self.local_name(lid).to_owned())
                    .unwrap_or_else(|| "value".to_owned());

                self.emit_implicit_clone_lint(
                    &name,
                    arg_span,
                    "simultaneous conflicting borrows in call",
                );

                // Hoist `let [mut] __clone_k = implicit_clone(orig);`
                let tmp_is_mut = mode == BorrowMode::MutRef;
                let tmp_id = self.alloc_clone_temp(arg_ty.clone(), tmp_is_mut, arg_span);

                let mut orig = std::mem::replace(
                    arg_expr,
                    BirExpr::new(
                        BirExprKind::Lit(bag_bir::BirLit::Unit),
                        BirType::Unit,
                        arg_span,
                    ),
                );
                // Mark any subreads in `orig` live (without moving `orig`).
                self.mark_expr_subreads(&mut orig, live, hoisted);

                let clone_expr = BirExpr::new(
                    BirExprKind::Clone {
                        expr: Box::new(orig),
                        implicit: true,
                    },
                    arg_ty.clone(),
                    arg_span,
                );
                hoisted.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: tmp_id,
                        value: clone_expr,
                    },
                    arg_span,
                ));

                // Replace the conflicting operand with `&__clone_k` / `&mut __clone_k` / `move(__clone_k)`.
                let tmp_local = BirExpr::new(BirExprKind::Local(tmp_id), arg_ty.clone(), arg_span);
                *arg_expr = match mode {
                    BorrowMode::SharedRef => BirExpr::new(
                        BirExprKind::Borrow(Box::new(tmp_local)),
                        BirType::borrowed(BorrowMode::SharedRef, arg_ty),
                        arg_span,
                    ),
                    BorrowMode::MutRef => BirExpr::new(
                        BirExprKind::MutBorrow(Box::new(tmp_local)),
                        BirType::borrowed(BorrowMode::MutRef, arg_ty),
                        arg_span,
                    ),
                    BorrowMode::Owned => {
                        BirExpr::new(BirExprKind::Move(Box::new(tmp_local)), arg_ty, arg_span)
                    }
                };
                hoisted_slots.insert(slot);
            }
        }

        // Rewrite arguments RIGHT-TO-LEFT so last-use analysis respects Rust left-to-right eval!
        let is_builtin = matches!(callee, BirCallee::Builtin(_));
        for i in (0..args.len()).rev() {
            let slot = if has_receiver { i + 1 } else { i };
            if hoisted_slots.contains(&slot) {
                continue;
            }
            let am = arg_modes[i];
            // For builtins like `print("literal")` / `print(fib(10))`, avoid unnecessary `&("hi")`
            // on rvalues/literals while still borrowing non-Copy places (`Local`, `Field`, `Index`).
            let is_place = matches!(
                strip_ownership_wrappers(&args[i]).kind,
                BirExprKind::Local(_) | BirExprKind::Field { .. } | BirExprKind::Index { .. }
            );
            if is_builtin && am == BorrowMode::SharedRef && !is_place {
                self.rewrite_expr(&mut args[i], BorrowMode::Owned, live, hoisted);
            } else {
                self.rewrite_expr(&mut args[i], am, live, hoisted);
            }
        }

        // Rewrite receiver / indirect callee value last (evaluated first at runtime).
        match callee {
            BirCallee::Method { receiver, .. } => {
                if !hoisted_slots.contains(&0) {
                    let rm = recv_mode.unwrap_or(BorrowMode::SharedRef);
                    self.rewrite_expr(receiver, rm, live, hoisted);
                }
            }
            BirCallee::Value(v) => {
                self.rewrite_expr(v, BorrowMode::SharedRef, live, hoisted);
            }
            _ => {}
        }

        self.wrap_rvalue_if_borrowed(expr, expected);
    }

    fn rewrite_cmp_operand(
        &mut self,
        expr: &mut BirExpr,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        if self.is_copy(&expr.ty) {
            self.rewrite_expr(expr, BorrowMode::Owned, live, hoisted);
        } else {
            // Non-Copy operand of `==`/`!=`/`<`/etc.: read without moving and without injecting an
            // extra `&` that could mismatch `String == &str`.
            self.mark_expr_subreads(expr, live, hoisted);
        }
    }

    fn mark_expr_subreads(
        &mut self,
        expr: &mut BirExpr,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        match &mut expr.kind {
            BirExprKind::Local(lid) => {
                live.insert(*lid);
            }
            BirExprKind::Field { base, .. } => self.mark_expr_subreads(base, live, hoisted),
            BirExprKind::Index { base, index } => {
                self.rewrite_expr(index, BorrowMode::Owned, live, hoisted);
                self.mark_expr_subreads(base, live, hoisted);
            }
            BirExprKind::Move(e)
            | BirExprKind::Copy(e)
            | BirExprKind::Borrow(e)
            | BirExprKind::MutBorrow(e)
            | BirExprKind::UnwrapPtr { expr: e, .. } => {
                self.mark_expr_subreads(e, live, hoisted);
            }
            _ => self.rewrite_expr(expr, BorrowMode::Owned, live, hoisted),
        }
    }

    fn mark_place_expr_reads(
        &mut self,
        expr: &mut BirExpr,
        live: &mut HashSet<LocalId>,
        hoisted: &mut Vec<BirStmt>,
    ) {
        match &mut expr.kind {
            BirExprKind::Local(lid) => {
                live.insert(*lid);
            }
            BirExprKind::Field { base, .. } => self.mark_place_expr_reads(base, live, hoisted),
            BirExprKind::Index { base, index } => {
                self.rewrite_expr(index, BorrowMode::Owned, live, hoisted);
                self.mark_place_expr_reads(base, live, hoisted);
            }
            BirExprKind::UnwrapPtr { expr: inner, .. } => {
                self.mark_place_expr_reads(inner, live, hoisted);
            }
            _ => self.rewrite_expr(expr, BorrowMode::Owned, live, hoisted),
        }
    }

    fn wrap_rvalue_if_borrowed(&self, expr: &mut BirExpr, expected: BorrowMode) {
        if self.is_copy(&expr.ty) {
            return;
        }
        let span = expr.span;
        match expected {
            BorrowMode::SharedRef => {
                let inner = std::mem::replace(
                    expr,
                    BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                );
                let ty = BirType::borrowed(BorrowMode::SharedRef, inner.ty.clone());
                *expr = BirExpr::new(BirExprKind::Borrow(Box::new(inner)), ty, span);
            }
            BorrowMode::MutRef => {
                let inner = std::mem::replace(
                    expr,
                    BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span),
                );
                let ty = BirType::borrowed(BorrowMode::MutRef, inner.ty.clone());
                *expr = BirExpr::new(BirExprKind::MutBorrow(Box::new(inner)), ty, span);
            }
            BorrowMode::Owned => {}
        }
    }
}

fn collect_pattern_binds_mut(pat: &mut BirPattern, borrow_scrut: bool, out: &mut Vec<LocalId>) {
    match pat {
        BirPattern::Bind { local, mode } => {
            *mode = if borrow_scrut {
                BorrowMode::SharedRef
            } else {
                BorrowMode::Owned
            };
            out.push(*local);
        }
        BirPattern::Tuple(ps) | BirPattern::Or(ps) => {
            for p in ps {
                collect_pattern_binds_mut(p, borrow_scrut, out);
            }
        }
        BirPattern::Variant { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds_mut(p, borrow_scrut, out);
            }
        }
        BirPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds_mut(p, borrow_scrut, out);
            }
        }
        BirPattern::Wildcard | BirPattern::Literal(_) => {}
    }
}

fn collect_declared_locals(stmts: &[BirStmt]) -> HashSet<LocalId> {
    let mut out = HashSet::new();
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { local, .. } => {
                out.insert(*local);
            }
            BirStmtKind::If {
                then_body,
                else_body,
                ..
            } => {
                out.extend(collect_declared_locals(then_body));
                out.extend(collect_declared_locals(else_body));
            }
            BirStmtKind::While { body, .. }
            | BirStmtKind::Spawn { body, .. }
            | BirStmtKind::UnsafeBlock { body } => {
                out.extend(collect_declared_locals(body));
            }
            BirStmtKind::For { binding, body, .. } => {
                out.insert(*binding);
                out.extend(collect_declared_locals(body));
            }
            BirStmtKind::Match { arms, .. } => {
                for arm in arms {
                    collect_pattern_bind_set(&arm.pattern, &mut out);
                    out.extend(collect_declared_locals(&arm.body));
                }
            }
            BirStmtKind::WithScope { binding, body, .. } => {
                if let Some(b) = binding {
                    out.insert(*b);
                }
                out.extend(collect_declared_locals(body));
            }
            _ => {}
        }
    }
    out
}

fn collect_pattern_bind_set(pat: &BirPattern, out: &mut HashSet<LocalId>) {
    match pat {
        BirPattern::Bind { local, .. } => {
            out.insert(*local);
        }
        BirPattern::Tuple(ps) | BirPattern::Or(ps) => {
            for p in ps {
                collect_pattern_bind_set(p, out);
            }
        }
        BirPattern::Variant { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_bind_set(p, out);
            }
        }
        BirPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_bind_set(p, out);
            }
        }
        BirPattern::Wildcard | BirPattern::Literal(_) => {}
    }
}

fn collect_stmts_reads(stmts: &[BirStmt], out: &mut HashSet<LocalId>) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { value, .. } => collect_expr_reads(value, out),
            BirStmtKind::Assign { target, value } => {
                if !matches!(target, BirPlace::Local(_)) {
                    out.insert(root_place_local(target));
                }
                collect_place_index_reads(target, out);
                collect_expr_reads(value, out);
            }
            BirStmtKind::AugAssign { target, value, .. } => {
                out.insert(root_place_local(target));
                collect_place_index_reads(target, out);
                collect_expr_reads(value, out);
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => collect_expr_reads(e, out),
            BirStmtKind::Return(Some(e)) => collect_expr_reads(e, out),
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_expr_reads(cond, out);
                collect_stmts_reads(then_body, out);
                collect_stmts_reads(else_body, out);
            }
            BirStmtKind::While { cond, body } => {
                collect_expr_reads(cond, out);
                collect_stmts_reads(body, out);
            }
            BirStmtKind::For { iter, body, .. } => {
                collect_expr_reads(iter, out);
                collect_stmts_reads(body, out);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                collect_expr_reads(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_reads(g, out);
                    }
                    collect_stmts_reads(&arm.body, out);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                collect_expr_reads(resource, out);
                collect_stmts_reads(body, out);
            }
            BirStmtKind::Spawn { body, captured } => {
                out.extend(captured.iter().copied());
                collect_stmts_reads(body, out);
            }
            BirStmtKind::UnsafeBlock { body } => collect_stmts_reads(body, out),
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn collect_place_index_reads(place: &BirPlace, out: &mut HashSet<LocalId>) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            collect_place_index_reads(base, out);
        }
        BirPlace::Index { base, index } => {
            collect_place_index_reads(base, out);
            collect_expr_reads(index, out);
        }
    }
}

fn collect_expr_reads(expr: &BirExpr, out: &mut HashSet<LocalId>) {
    match &expr.kind {
        BirExprKind::Local(id) => {
            out.insert(*id);
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => collect_expr_reads(e, out),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_reads(lhs, out);
            collect_expr_reads(rhs, out);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    collect_expr_reads(receiver, out);
                }
                _ => {}
            }
            for a in args {
                collect_expr_reads(a, out);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_reads(e, out);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_reads(e, out);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                collect_expr_reads(e, out);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_expr_reads(k, out);
                collect_expr_reads(v, out);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    collect_expr_reads(e, out);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_reads(s, out);
            }
            if let Some(e) = end {
                collect_expr_reads(e, out);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_reads(cond, out);
            collect_expr_reads(then_expr, out);
            collect_expr_reads(else_expr, out);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            collect_stmts_reads(stmts, out);
            if let Some(t) = tail {
                collect_expr_reads(t, out);
            }
        }
        BirExprKind::Spawn { body, captured } => {
            out.extend(captured.iter().copied());
            collect_stmts_reads(body, out);
        }
        BirExprKind::Closure { body, .. } => collect_expr_reads(body, out),
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}

fn remap_place_locals(place: &mut BirPlace, map: &HashMap<LocalId, LocalId>) {
    match place {
        BirPlace::Local(id) => {
            if let Some(&new_id) = map.get(id) {
                *id = new_id;
            }
        }
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => remap_place_locals(base, map),
        BirPlace::Index { base, index } => {
            remap_place_locals(base, map);
            remap_expr_locals(index, map);
        }
    }
}

fn remap_stmts_locals(stmts: &mut [BirStmt], map: &HashMap<LocalId, LocalId>) {
    for stmt in stmts {
        match &mut stmt.kind {
            BirStmtKind::Let { value, .. }
            | BirStmtKind::Expr(value)
            | BirStmtKind::Raise(value) => {
                remap_expr_locals(value, map);
            }
            BirStmtKind::Assign { target, value }
            | BirStmtKind::AugAssign { target, value, .. } => {
                remap_place_locals(target, map);
                remap_expr_locals(value, map);
            }
            BirStmtKind::Return(Some(e)) => remap_expr_locals(e, map),
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                remap_expr_locals(cond, map);
                remap_stmts_locals(then_body, map);
                remap_stmts_locals(else_body, map);
            }
            BirStmtKind::While { cond, body } => {
                remap_expr_locals(cond, map);
                remap_stmts_locals(body, map);
            }
            BirStmtKind::For { iter, body, .. } => {
                remap_expr_locals(iter, map);
                remap_stmts_locals(body, map);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                remap_expr_locals(scrutinee, map);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        remap_expr_locals(g, map);
                    }
                    remap_stmts_locals(&mut arm.body, map);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                remap_expr_locals(resource, map);
                remap_stmts_locals(body, map);
            }
            BirStmtKind::Spawn { body, captured } => {
                for c in captured.iter_mut() {
                    if let Some(&new_id) = map.get(c) {
                        *c = new_id;
                    }
                }
                remap_stmts_locals(body, map);
            }
            BirStmtKind::UnsafeBlock { body } => remap_stmts_locals(body, map),
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn remap_expr_locals(expr: &mut BirExpr, map: &HashMap<LocalId, LocalId>) {
    match &mut expr.kind {
        BirExprKind::Local(id) => {
            if let Some(&new_id) = map.get(id) {
                *id = new_id;
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => remap_expr_locals(e, map),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            remap_expr_locals(lhs, map);
            remap_expr_locals(rhs, map);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    remap_expr_locals(receiver, map);
                }
                _ => {}
            }
            for a in args {
                remap_expr_locals(a, map);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                remap_expr_locals(e, map);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                remap_expr_locals(e, map);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                remap_expr_locals(e, map);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                remap_expr_locals(k, map);
                remap_expr_locals(v, map);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    remap_expr_locals(e, map);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                remap_expr_locals(s, map);
            }
            if let Some(e) = end {
                remap_expr_locals(e, map);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            remap_expr_locals(cond, map);
            remap_expr_locals(then_expr, map);
            remap_expr_locals(else_expr, map);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            remap_stmts_locals(stmts, map);
            if let Some(t) = tail {
                remap_expr_locals(t, map);
            }
        }
        BirExprKind::Spawn { body, captured } => {
            for c in captured.iter_mut() {
                if let Some(&new_id) = map.get(c) {
                    *c = new_id;
                }
            }
            remap_stmts_locals(body, map);
        }
        BirExprKind::Closure { body, .. } => remap_expr_locals(body, map),
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}
