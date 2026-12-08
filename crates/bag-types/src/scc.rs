//! Call-graph construction and Tarjan's Strongly Connected Components (SCC) algorithm.
//!
//! Functions and methods are partitioned into SCCs and returned in bottom-up topological order
//! (callees before callers) so Hindley-Milner inference processes each SCC once all of its
//! callees already have polymorphic schemes.

use std::collections::{HashMap, HashSet};

use bag_ast::{
    AstArena, Block, ExprId, ExprKind, FnDecl, FStringSegment, ItemKind, Module, StmtId, StmtKind,
};
use bag_resolve::{DefId, DefKind, ResolvedModule};

/// Computes the bottom-up topological ordering of strongly connected components over `nodes`
/// given directed edges `edges[u] = [v1, v2, ...]` (`u` calls `v`).
///
/// Because Tarjan's DFS finishes callees before callers and emits each SCC upon popping its root,
/// the resulting `Vec<Vec<DefId>>` is naturally ordered **callees first, callers last**.
pub(crate) fn compute_sccs(
    nodes: &[DefId],
    edges: &HashMap<DefId, HashSet<DefId>>,
) -> Vec<Vec<DefId>> {
    let node_set: HashSet<DefId> = nodes.iter().copied().collect();
    let mut index_counter: u32 = 0;
    let mut indices: HashMap<DefId, u32> = HashMap::new();
    let mut lowlink: HashMap<DefId, u32> = HashMap::new();
    let mut on_stack: HashSet<DefId> = HashSet::new();
    let mut stack: Vec<DefId> = Vec::new();
    let mut sccs: Vec<Vec<DefId>> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn strongconnect(
        v: DefId,
        node_set: &HashSet<DefId>,
        edges: &HashMap<DefId, HashSet<DefId>>,
        index_counter: &mut u32,
        indices: &mut HashMap<DefId, u32>,
        lowlink: &mut HashMap<DefId, u32>,
        on_stack: &mut HashSet<DefId>,
        stack: &mut Vec<DefId>,
        sccs: &mut Vec<Vec<DefId>>,
    ) {
        let idx = *index_counter;
        *index_counter += 1;
        indices.insert(v, idx);
        lowlink.insert(v, idx);
        stack.push(v);
        on_stack.insert(v);

        if let Some(neighbors) = edges.get(&v) {
            // Sort neighbors for deterministic SCC ordering across runs.
            let mut sorted: Vec<DefId> = neighbors
                .iter()
                .copied()
                .filter(|n| node_set.contains(n))
                .collect();
            sorted.sort();

            for w in sorted {
                if !indices.contains_key(&w) {
                    strongconnect(
                        w,
                        node_set,
                        edges,
                        index_counter,
                        indices,
                        lowlink,
                        on_stack,
                        stack,
                        sccs,
                    );
                    let low_v = lowlink[&v].min(lowlink[&w]);
                    lowlink.insert(v, low_v);
                } else if on_stack.contains(&w) {
                    let low_v = lowlink[&v].min(indices[&w]);
                    lowlink.insert(v, low_v);
                }
            }
        }

        if lowlink[&v] == indices[&v] {
            let mut component = Vec::new();
            while let Some(w) = stack.pop() {
                on_stack.remove(&w);
                component.push(w);
                if w == v {
                    break;
                }
            }
            component.sort();
            sccs.push(component);
        }
    }

    for &node in nodes {
        if !indices.contains_key(&node) {
            strongconnect(
                node,
                &node_set,
                edges,
                &mut index_counter,
                &mut indices,
                &mut lowlink,
                &mut on_stack,
                &mut stack,
                &mut sccs,
            );
        }
    }

    sccs
}

/// Collects direct call-graph edges from a function/method body to other `Fn`/`Method` definitions
/// within `module` (including conservative method-name edges for receiver calls).
pub(crate) fn collect_fn_callees(
    arena: &AstArena,
    resolved: &ResolvedModule,
    decl: &FnDecl,
    methods_by_name: &HashMap<bag_ast::Symbol, Vec<DefId>>,
) -> HashSet<DefId> {
    let mut callees = HashSet::new();
    if let Some(body) = &decl.body {
        visit_block(arena, resolved, body, methods_by_name, &mut callees);
    }
    callees
}

fn visit_block(
    arena: &AstArena,
    resolved: &ResolvedModule,
    block: &Block,
    methods_by_name: &HashMap<bag_ast::Symbol, Vec<DefId>>,
    callees: &mut HashSet<DefId>,
) {
    for &stmt_id in &block.stmts {
        visit_stmt(arena, resolved, stmt_id, methods_by_name, callees);
    }
    if let Some(tail) = block.tail {
        visit_expr(arena, resolved, tail, methods_by_name, callees);
    }
}

fn visit_stmt(
    arena: &AstArena,
    resolved: &ResolvedModule,
    stmt_id: StmtId,
    methods_by_name: &HashMap<bag_ast::Symbol, Vec<DefId>>,
    callees: &mut HashSet<DefId>,
) {
    match &arena.stmt(stmt_id).kind {
        StmtKind::Let { value, .. } => {
            visit_expr(arena, resolved, *value, methods_by_name, callees);
        }
        StmtKind::Assign { target, value, .. } | StmtKind::AugAssign { target, value, .. } => {
            visit_expr(arena, resolved, *target, methods_by_name, callees);
            visit_expr(arena, resolved, *value, methods_by_name, callees);
        }
        StmtKind::Expr(e) | StmtKind::Raise(e) => {
            visit_expr(arena, resolved, *e, methods_by_name, callees);
        }
        StmtKind::Return(opt) | StmtKind::Break(opt) => {
            if let Some(e) = *opt {
                visit_expr(arena, resolved, e, methods_by_name, callees);
            }
        }
        StmtKind::If {
            cond,
            then_block,
            elifs,
            else_block,
        } => {
            visit_expr(arena, resolved, *cond, methods_by_name, callees);
            visit_block(arena, resolved, then_block, methods_by_name, callees);
            for (ec, eb) in elifs {
                visit_expr(arena, resolved, *ec, methods_by_name, callees);
                visit_block(arena, resolved, eb, methods_by_name, callees);
            }
            if let Some(eb) = else_block {
                visit_block(arena, resolved, eb, methods_by_name, callees);
            }
        }
        StmtKind::While { cond, body } => {
            visit_expr(arena, resolved, *cond, methods_by_name, callees);
            visit_block(arena, resolved, body, methods_by_name, callees);
        }
        StmtKind::For { iter, body, .. } => {
            visit_expr(arena, resolved, *iter, methods_by_name, callees);
            visit_block(arena, resolved, body, methods_by_name, callees);
        }
        StmtKind::Match { scrutinee, arms } => {
            visit_expr(arena, resolved, *scrutinee, methods_by_name, callees);
            for arm in arms {
                if let Some(g) = arm.guard {
                    visit_expr(arena, resolved, g, methods_by_name, callees);
                }
                visit_block(arena, resolved, &arm.body, methods_by_name, callees);
            }
        }
        StmtKind::Try {
            body,
            excepts,
            finally,
        } => {
            visit_block(arena, resolved, body, methods_by_name, callees);
            for ex in excepts {
                visit_block(arena, resolved, &ex.body, methods_by_name, callees);
            }
            if let Some(fb) = finally {
                visit_block(arena, resolved, fb, methods_by_name, callees);
            }
        }
        StmtKind::With { items, body } => {
            for item in items {
                visit_expr(arena, resolved, item.expr, methods_by_name, callees);
            }
            visit_block(arena, resolved, body, methods_by_name, callees);
        }
        StmtKind::Spawn { body } | StmtKind::Unsafe { body } => {
            visit_block(arena, resolved, body, methods_by_name, callees);
        }
        StmtKind::Item(item_id) => {
            if let ItemKind::Fn(nested) = &arena.item(*item_id).kind {
                if let Some(body) = &nested.body {
                    visit_block(arena, resolved, body, methods_by_name, callees);
                }
            }
        }
        StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {}
    }
}

fn visit_expr(
    arena: &AstArena,
    resolved: &ResolvedModule,
    expr_id: ExprId,
    methods_by_name: &HashMap<bag_ast::Symbol, Vec<DefId>>,
    callees: &mut HashSet<DefId>,
) {
    if let Some(&def_id) = resolved.expr_resolutions.get(&expr_id) {
        if matches!(resolved.def(def_id).kind, DefKind::Fn | DefKind::Method) {
            callees.insert(def_id);
        }
    }

    match &arena.expr(expr_id).kind {
        ExprKind::Call { callee, args, .. } => {
            visit_expr(arena, resolved, *callee, methods_by_name, callees);
            if let ExprKind::Field { field, .. } = &arena.expr(*callee).kind {
                if let Some(mids) = methods_by_name.get(field) {
                    for &mid in mids {
                        callees.insert(mid);
                    }
                }
            }
            for arg in args {
                visit_expr(arena, resolved, arg.value, methods_by_name, callees);
            }
        }
        ExprKind::FString(segs) => {
            for seg in segs {
                if let FStringSegment::Expr { expr, .. } = seg {
                    visit_expr(arena, resolved, *expr, methods_by_name, callees);
                }
            }
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::TryPropagate(operand)
        | ExprKind::Await { expr: operand }
        | ExprKind::Cast { expr: operand, .. } => {
            visit_expr(arena, resolved, *operand, methods_by_name, callees);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            visit_expr(arena, resolved, *lhs, methods_by_name, callees);
            visit_expr(arena, resolved, *rhs, methods_by_name, callees);
        }
        ExprKind::Field { object, .. } => {
            visit_expr(arena, resolved, *object, methods_by_name, callees);
        }
        ExprKind::Index { object, index } => {
            visit_expr(arena, resolved, *object, methods_by_name, callees);
            visit_expr(arena, resolved, *index, methods_by_name, callees);
        }
        ExprKind::Slice {
            object,
            start,
            end,
            step,
        } => {
            visit_expr(arena, resolved, *object, methods_by_name, callees);
            if let Some(s) = *start {
                visit_expr(arena, resolved, s, methods_by_name, callees);
            }
            if let Some(e) = *end {
                visit_expr(arena, resolved, e, methods_by_name, callees);
            }
            if let Some(st) = *step {
                visit_expr(arena, resolved, st, methods_by_name, callees);
            }
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = *start {
                visit_expr(arena, resolved, s, methods_by_name, callees);
            }
            if let Some(e) = *end {
                visit_expr(arena, resolved, e, methods_by_name, callees);
            }
        }
        ExprKind::Tuple(es) | ExprKind::List(es) => {
            for &e in es {
                visit_expr(arena, resolved, e, methods_by_name, callees);
            }
        }
        ExprKind::Dict(entries) => {
            for &(k, v) in entries {
                visit_expr(arena, resolved, k, methods_by_name, callees);
                visit_expr(arena, resolved, v, methods_by_name, callees);
            }
        }
        ExprKind::ListComp { element, clauses } => {
            for c in clauses {
                visit_expr(arena, resolved, c.iter, methods_by_name, callees);
                if let Some(cond) = c.cond {
                    visit_expr(arena, resolved, cond, methods_by_name, callees);
                }
            }
            visit_expr(arena, resolved, *element, methods_by_name, callees);
        }
        ExprKind::DictComp {
            key,
            value,
            clauses,
        } => {
            for c in clauses {
                visit_expr(arena, resolved, c.iter, methods_by_name, callees);
                if let Some(cond) = c.cond {
                    visit_expr(arena, resolved, cond, methods_by_name, callees);
                }
            }
            visit_expr(arena, resolved, *key, methods_by_name, callees);
            visit_expr(arena, resolved, *value, methods_by_name, callees);
        }
        ExprKind::Lambda { body, .. } => {
            visit_expr(arena, resolved, *body, methods_by_name, callees);
        }
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            visit_expr(arena, resolved, *cond, methods_by_name, callees);
            visit_expr(arena, resolved, *then_expr, methods_by_name, callees);
            visit_expr(arena, resolved, *else_expr, methods_by_name, callees);
        }
        ExprKind::MatchExpr { scrutinee, arms } => {
            visit_expr(arena, resolved, *scrutinee, methods_by_name, callees);
            for arm in arms {
                if let Some(g) = arm.guard {
                    visit_expr(arena, resolved, g, methods_by_name, callees);
                }
                visit_block(arena, resolved, &arm.body, methods_by_name, callees);
            }
        }
        ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => {
            visit_block(arena, resolved, b, methods_by_name, callees);
        }
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfExpr
        | ExprKind::Path(_)
        | ExprKind::InlineRust(_)
        | ExprKind::Error => {}
    }
}

/// Unused-helper guard: keeps `Module` imported if needed for future module-wide graph utilities.
#[allow(dead_code)]
pub(crate) fn _module_item_count(module: &Module) -> usize {
    module.items.len()
}
