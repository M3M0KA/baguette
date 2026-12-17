//! AST + typed metadata lowering to Baguette IR (BIR) (Lane D).
//!
//! Converts `(Module, AstArena, ResolvedModule, TypedModule)` into an unannotated [`BirModule`]
//! with canonical BIR IDs, lowered consts/structs/enums/protocols/impls/functions/methods,
//! computed auto-derives, and preserved source [`Span`]s on every item, statement, and expression.

mod derives;
mod expr;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use bag_ast::{
    AstArena, ConstDecl, EnumDecl, ExprId, FnDecl, GenericParam as AstGenericParam, ImplDecl,
    ImportDecl, ImportKind, ItemId, ItemKind, Module, ProtocolDecl, StructDecl, Symbol, TypeId,
    TypeKind, VariantFields,
};
use bag_bir::{
    BirConst, BirEnum, BirExpr, BirField, BirImpl, BirImport, BirModule, BirParam, BirProtocol,
    BirProtocolMethod, BirStruct, BirType, BirVariant, BorrowMode, EnumId, FnId, GenericParam,
    LocalId, ProtocolId, SmartPtrKind, StructId, TraitBound, TypeParamId,
};
use bag_diag::DiagnosticBag;
use bag_resolve::{DefId, DefKind, ResolvedModule};
use bag_span::Span;
use bag_types::TypedModule;

use crate::derives::compute_auto_derives;
use crate::expr::{coerce_to_expected, FnLowerer};

/// Lowers a resolved, type-checked AST into an unannotated [`BirModule`].
pub fn lower(
    module_name: &str,
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
    typed: &TypedModule,
    diags: &mut DiagnosticBag,
) -> BirModule {
    let mut lowerer = Lowerer::new(module_name, module.file, arena, resolved, typed, diags);

    // Pass 1: Pre-register all declarations (structs, enums, protocols, impls, functions, methods,
    // type aliases) and assign canonical BIR IDs so forward & mutual references resolve cleanly.
    for &item_id in &module.items {
        lowerer.register_item(item_id);
    }

    // Pass 1b: Resolve type aliases, populate struct/enum layouts, and lower module constants
    // before function bodies so const references expand to typed BIR expressions.
    for &item_id in &module.items {
        lowerer.populate_type_alias(item_id);
    }
    for &item_id in &module.items {
        lowerer.populate_type_layout(item_id);
    }
    for &item_id in &module.items {
        lowerer.lower_const_item(item_id);
    }

    // Pass 2: Lower all remaining items and function/method bodies.
    for &item_id in &module.items {
        lowerer.lower_item(item_id);
    }

    // Ensure `bir.functions` is deterministically ordered by `FnId`.
    lowerer.bir.functions.sort_by_key(|f| f.id);

    // Compute maximal safe auto-derives (`Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Default`)
    // on every struct and enum based on their lowered field types.
    compute_auto_derives(&mut lowerer.bir);

    lowerer.bir
}

/// Extracts the direct (or `Option`-wrapped) [`SmartPtrKind`] from a [`BirType`].
pub(crate) fn smart_ptr_of(ty: &BirType) -> SmartPtrKind {
    match ty {
        BirType::SmartPtr { kind, .. } => *kind,
        BirType::Option(inner) => match inner.as_ref() {
            BirType::SmartPtr { kind, .. } => *kind,
            _ => SmartPtrKind::None,
        },
        _ => SmartPtrKind::None,
    }
}

pub(crate) struct Lowerer<'a> {
    pub arena: &'a AstArena,
    pub resolved: &'a ResolvedModule,
    pub typed: &'a TypedModule,
    #[allow(dead_code)]
    pub diags: &'a mut DiagnosticBag,
    pub bir: BirModule,

    pub def_to_struct: HashMap<DefId, StructId>,
    pub name_to_struct: HashMap<String, StructId>,
    pub def_to_enum: HashMap<DefId, EnumId>,
    pub name_to_enum: HashMap<String, EnumId>,
    pub def_to_variant: HashMap<DefId, (EnumId, String, String)>,
    pub def_to_protocol: HashMap<DefId, ProtocolId>,
    pub def_to_fn: HashMap<DefId, FnId>,
    pub name_to_fn: HashMap<String, FnId>,
    pub item_to_fn: HashMap<ItemId, FnId>,
    pub method_span_to_fn: HashMap<Span, FnId>,
    pub static_method_names: HashMap<FnId, String>,

    pub struct_field_defaults: HashMap<(StructId, String), ExprId>,
    pub fn_param_info: HashMap<FnId, Vec<(String, Option<ExprId>)>>,
    pub const_values: HashMap<DefId, BirExpr>,
    pub const_values_by_name: HashMap<String, BirExpr>,
    pub type_aliases: HashMap<DefId, BirType>,
    pub type_aliases_by_name: HashMap<String, BirType>,

    next_fn_id: u32,
}

impl<'a> Lowerer<'a> {
    fn new(
        module_name: &str,
        file: bag_span::FileId,
        arena: &'a AstArena,
        resolved: &'a ResolvedModule,
        typed: &'a TypedModule,
        diags: &'a mut DiagnosticBag,
    ) -> Self {
        Self {
            arena,
            resolved,
            typed,
            diags,
            bir: BirModule::new(module_name, file),
            def_to_struct: HashMap::new(),
            name_to_struct: HashMap::new(),
            def_to_enum: HashMap::new(),
            name_to_enum: HashMap::new(),
            def_to_variant: HashMap::new(),
            def_to_protocol: HashMap::new(),
            def_to_fn: HashMap::new(),
            name_to_fn: HashMap::new(),
            item_to_fn: HashMap::new(),
            method_span_to_fn: HashMap::new(),
            static_method_names: HashMap::new(),
            struct_field_defaults: HashMap::new(),
            fn_param_info: HashMap::new(),
            const_values: HashMap::new(),
            const_values_by_name: HashMap::new(),
            type_aliases: HashMap::new(),
            type_aliases_by_name: HashMap::new(),
            next_fn_id: 0,
        }
    }

    pub fn alloc_fn_id(&mut self) -> FnId {
        let id = FnId(self.next_fn_id);
        self.next_fn_id += 1;
        id
    }

    fn find_item_def(&self, item_id: ItemId, name_sym: Option<Symbol>, span: Span) -> Option<DefId> {
        self.resolved
            .item_defs
            .get(&item_id)
            .copied()
            .or_else(|| self.resolved.decl_defs.get(&span).copied())
            .or_else(|| name_sym.and_then(|s| self.resolved.top_level_defs.get(&s).copied()))
    }

    fn find_method_def(&self, parent_def: Option<DefId>, decl: &FnDecl) -> Option<DefId> {
        if let Some(&d) = self.resolved.decl_defs.get(&decl.span) {
            return Some(d);
        }
        let mname = self.arena.resolve(decl.name);
        self.resolved
            .defs
            .iter()
            .find(|d| {
                d.kind == DefKind::Method
                    && d.parent == parent_def
                    && (d.symbol == Some(decl.name) || d.name == mname)
            })
            .map(|d| d.id)
    }

    fn find_variant_def(&self, parent_def: Option<DefId>, vname_sym: Symbol, span: Span) -> Option<DefId> {
        if let Some(&d) = self.resolved.decl_defs.get(&span) {
            return Some(d);
        }
        let vname = self.arena.resolve(vname_sym);
        self.resolved
            .defs
            .iter()
            .find(|d| {
                d.kind == DefKind::Variant
                    && d.parent == parent_def
                    && (d.symbol == Some(vname_sym) || d.name == vname)
            })
            .map(|d| d.id)
    }

    fn register_fn_params(&mut self, fn_id: FnId, decl: &FnDecl) {
        let info = decl
            .params
            .iter()
            .map(|p| (self.arena.resolve(p.name).to_owned(), p.default))
            .collect();
        self.fn_param_info.insert(fn_id, info);
    }

    fn register_item(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        match &item.kind {
            ItemKind::Struct(s) => {
                let sname = self.arena.resolve(s.name).to_owned();
                let sdef = self.find_item_def(item_id, Some(s.name), s.span);
                let sid = StructId(self.bir.structs.len() as u32);
                if let Some(d) = sdef {
                    self.def_to_struct.insert(d, sid);
                }
                self.name_to_struct.insert(sname.clone(), sid);

                let mut method_ids = Vec::with_capacity(s.methods.len());
                for m in &s.methods {
                    let fid = self.alloc_fn_id();
                    let mdef = self.find_method_def(sdef, m);
                    if let Some(md) = mdef {
                        self.def_to_fn.insert(md, fid);
                    }
                    self.method_span_to_fn.insert(m.span, fid);
                    self.register_fn_params(fid, m);
                    if m.self_param.is_none() {
                        let mname = self.arena.resolve(m.name);
                        self.static_method_names
                            .insert(fid, format!("{sname}::{mname}"));
                    }
                    method_ids.push(fid);
                }

                self.bir.structs.push(BirStruct {
                    id: sid,
                    name: sname,
                    is_pub: s.vis.is_pub(),
                    generics: Vec::new(),
                    fields: Vec::new(),
                    derives: Vec::new(),
                    methods: method_ids,
                    span: s.span,
                });
            }

            ItemKind::Enum(e) => {
                let ename = self.arena.resolve(e.name).to_owned();
                let edef = self.find_item_def(item_id, Some(e.name), e.span);
                let eid = EnumId(self.bir.enums.len() as u32);
                if let Some(d) = edef {
                    self.def_to_enum.insert(d, eid);
                }
                self.name_to_enum.insert(ename.clone(), eid);

                for v in &e.variants {
                    let vname = self.arena.resolve(v.name).to_owned();
                    if let Some(vdef) = self.find_variant_def(edef, v.name, v.span) {
                        self.def_to_variant
                            .insert(vdef, (eid, ename.clone(), vname));
                    }
                }

                let mut method_ids = Vec::with_capacity(e.methods.len());
                for m in &e.methods {
                    let fid = self.alloc_fn_id();
                    let mdef = self.find_method_def(edef, m);
                    if let Some(md) = mdef {
                        self.def_to_fn.insert(md, fid);
                    }
                    self.method_span_to_fn.insert(m.span, fid);
                    self.register_fn_params(fid, m);
                    if m.self_param.is_none() {
                        let mname = self.arena.resolve(m.name);
                        self.static_method_names
                            .insert(fid, format!("{ename}::{mname}"));
                    }
                    method_ids.push(fid);
                }

                self.bir.enums.push(BirEnum {
                    id: eid,
                    name: ename,
                    is_pub: e.vis.is_pub(),
                    generics: Vec::new(),
                    variants: Vec::new(),
                    derives: Vec::new(),
                    methods: method_ids,
                    span: e.span,
                });
            }

            ItemKind::Protocol(p) => {
                let pdef = self.find_item_def(item_id, Some(p.name), p.span);
                let pid = ProtocolId(self.bir.protocols.len() as u32);
                if let Some(d) = pdef {
                    self.def_to_protocol.insert(d, pid);
                }
                for m in &p.methods {
                    if m.body.is_some() {
                        let fid = self.alloc_fn_id();
                        if let Some(md) = self.find_method_def(pdef, m) {
                            self.def_to_fn.insert(md, fid);
                        }
                        self.method_span_to_fn.insert(m.span, fid);
                        self.register_fn_params(fid, m);
                    }
                }
            }

            ItemKind::Impl(im) => {
                let im_def = self.find_item_def(item_id, None, im.span);
                for m in &im.methods {
                    let fid = self.alloc_fn_id();
                    if let Some(md) = self.find_method_def(im_def, m) {
                        self.def_to_fn.insert(md, fid);
                    }
                    self.method_span_to_fn.insert(m.span, fid);
                    self.register_fn_params(fid, m);
                }
            }

            ItemKind::Fn(f) => {
                let fname = self.arena.resolve(f.name).to_owned();
                let fdef = self.find_item_def(item_id, Some(f.name), f.span);
                let fid = self.alloc_fn_id();
                if let Some(d) = fdef {
                    self.def_to_fn.insert(d, fid);
                }
                self.name_to_fn.insert(fname, fid);
                self.item_to_fn.insert(item_id, fid);
                self.register_fn_params(fid, f);
            }

            ItemKind::TypeAlias(_)
            | ItemKind::Const(_)
            | ItemKind::Import(_)
            | ItemKind::InlineRust { .. }
            | ItemKind::Error => {}
        }
    }

    fn populate_type_alias(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        if let ItemKind::TypeAlias(ta) = item.kind {
            let def_id = self.find_item_def(item_id, Some(ta.name), ta.span);
            let name = self.arena.resolve(ta.name).to_owned();
            let resolved_ty = def_id
                .and_then(|d| self.typed.def_types.get(&d))
                .map(|t| self.remap_type(t))
                .unwrap_or_else(|| self.lower_type(ta.ty, None));
            if let Some(d) = def_id {
                self.type_aliases.insert(d, resolved_ty.clone());
            }
            self.type_aliases_by_name.insert(name, resolved_ty);
        }
    }

    fn populate_type_layout(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        match item.kind {
            ItemKind::Struct(s) => self.populate_struct_layout(item_id, &s),
            ItemKind::Enum(e) => self.populate_enum_layout(item_id, &e),
            _ => {}
        }
    }

    fn populate_struct_layout(&mut self, item_id: ItemId, s: &StructDecl) {
        let sname = self.arena.resolve(s.name).to_owned();
        let sdef = self.find_item_def(item_id, Some(s.name), s.span);
        let Some(&sid) = sdef
            .and_then(|d| self.def_to_struct.get(&d))
            .or_else(|| self.name_to_struct.get(&sname))
        else {
            return;
        };

        let typed_info = sdef.and_then(|d| self.typed.structs.get(&d).cloned());
        let generics = if let Some(ref info) = typed_info {
            if !info.generics.is_empty() {
                info.generics
                    .iter()
                    .map(|g| self.remap_generic_param(g))
                    .collect()
            } else {
                self.lower_generics(&s.generics, None)
            }
        } else {
            self.lower_generics(&s.generics, None)
        };

        let self_ty = BirType::Struct {
            id: sid,
            name: sname.clone(),
            type_args: generics
                .iter()
                .map(|g| BirType::TypeParam {
                    id: g.id,
                    name: g.name.clone(),
                })
                .collect(),
        };

        let mut fields = Vec::with_capacity(s.fields.len());
        for (idx, field) in s.fields.iter().enumerate() {
            let fname = self.arena.resolve(field.name).to_owned();
            if let Some(def_expr) = field.default {
                self.struct_field_defaults
                    .insert((sid, fname.clone()), def_expr);
            }
            let fty = typed_info
                .as_ref()
                .and_then(|info| {
                    info.fields
                        .iter()
                        .find(|f| f.name == fname)
                        .or_else(|| info.fields.get(idx))
                })
                .map(|f| self.remap_type(&f.ty))
                .or_else(|| {
                    self.resolved
                        .decl_defs
                        .get(&field.span)
                        .and_then(|d| self.typed.def_types.get(d))
                        .map(|t| self.remap_type(t))
                })
                .or_else(|| field.ty.map(|t| self.lower_type(t, Some(&self_ty))))
                .or_else(|| {
                    field
                        .default
                        .and_then(|e| self.typed.expr_types.get(&e))
                        .map(|t| self.remap_type(t))
                })
                .unwrap_or(BirType::Unit);

            let ptr = smart_ptr_of(&fty);
            fields.push(BirField {
                name: fname,
                ty: fty,
                is_pub: field.vis.is_pub(),
                ptr,
                span: field.span,
            });
        }

        if let Some(bs) = self.bir.structs.get_mut(sid.index()) {
            bs.generics = generics;
            bs.fields = fields;
        }
    }

    fn populate_enum_layout(&mut self, item_id: ItemId, e: &EnumDecl) {
        let ename = self.arena.resolve(e.name).to_owned();
        let edef = self.find_item_def(item_id, Some(e.name), e.span);
        let Some(&eid) = edef
            .and_then(|d| self.def_to_enum.get(&d))
            .or_else(|| self.name_to_enum.get(&ename))
        else {
            return;
        };

        let typed_info = edef.and_then(|d| self.typed.enums.get(&d).cloned());
        let generics = if let Some(ref info) = typed_info {
            if !info.generics.is_empty() {
                info.generics
                    .iter()
                    .map(|g| self.remap_generic_param(g))
                    .collect()
            } else {
                self.lower_generics(&e.generics, None)
            }
        } else {
            self.lower_generics(&e.generics, None)
        };

        let self_ty = BirType::Enum {
            id: eid,
            name: ename.clone(),
            type_args: generics
                .iter()
                .map(|g| BirType::TypeParam {
                    id: g.id,
                    name: g.name.clone(),
                })
                .collect(),
        };

        let mut variants = Vec::with_capacity(e.variants.len());
        for (vidx, variant) in e.variants.iter().enumerate() {
            let vname = self.arena.resolve(variant.name).to_owned();
            let typed_var = typed_info.as_ref().and_then(|info| {
                info.variants
                    .iter()
                    .find(|v| v.name == vname)
                    .or_else(|| info.variants.get(vidx))
            });

            let fields = match &variant.fields {
                VariantFields::Unit => Vec::new(),
                VariantFields::Tuple(vfields) => vfields
                    .iter()
                    .enumerate()
                    .map(|(fidx, vf)| {
                        let fname = vf
                            .name
                            .map(|s| self.arena.resolve(s).to_owned())
                            .unwrap_or_else(|| fidx.to_string());
                        let fty = typed_var
                            .and_then(|tv| tv.fields.get(fidx))
                            .map(|(_, t)| self.remap_type(t))
                            .unwrap_or_else(|| self.lower_type(vf.ty, Some(&self_ty)));
                        let ptr = smart_ptr_of(&fty);
                        BirField {
                            name: fname,
                            ty: fty,
                            is_pub: true,
                            ptr,
                            span: vf.span,
                        }
                    })
                    .collect(),
                VariantFields::Struct(sfields) => sfields
                    .iter()
                    .enumerate()
                    .map(|(fidx, sf)| {
                        let fname = self.arena.resolve(sf.name).to_owned();
                        let fty = typed_var
                            .and_then(|tv| {
                                tv.fields
                                    .iter()
                                    .find(|(n, _)| n == &fname)
                                    .or_else(|| tv.fields.get(fidx))
                            })
                            .map(|(_, t)| self.remap_type(t))
                            .or_else(|| sf.ty.map(|t| self.lower_type(t, Some(&self_ty))))
                            .unwrap_or(BirType::Unit);
                        let ptr = smart_ptr_of(&fty);
                        BirField {
                            name: fname,
                            ty: fty,
                            is_pub: true,
                            ptr,
                            span: sf.span,
                        }
                    })
                    .collect(),
            };

            variants.push(BirVariant {
                name: vname,
                fields,
                span: variant.span,
            });
        }

        if let Some(be) = self.bir.enums.get_mut(eid.index()) {
            be.generics = generics;
            be.variants = variants;
        }
    }

    fn lower_const_item(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        if let ItemKind::Const(c) = item.kind {
            self.lower_const(item_id, &c);
        }
    }

    fn lower_const(&mut self, item_id: ItemId, c: &ConstDecl) {
        let cname = self.arena.resolve(c.name).to_owned();
        let cdef = self.find_item_def(item_id, Some(c.name), c.span);

        // Lower const value expression using a temporary `FnLowerer` context.
        let val_expr = {
            let mut fl = FnLowerer {
                lowerer: self,
                locals: Vec::new(),
                def_to_local: HashMap::new(),
                name_to_local: HashMap::new(),
                self_local: None,
                self_ty: None,
                ret_ty: BirType::Unit,
                err_ty: None,
                temp_counter: 0,
            };
            fl.lower_expr(c.value)
        };

        let ty = cdef
            .and_then(|d| self.typed.def_types.get(&d))
            .map(|t| self.remap_type(t))
            .or_else(|| c.ty.map(|t| self.lower_type(t, None)))
            .unwrap_or_else(|| val_expr.ty.clone());

        let val_expr = coerce_to_expected(val_expr, &ty);

        if let Some(d) = cdef {
            self.const_values.insert(d, val_expr.clone());
        }
        self.const_values_by_name
            .insert(cname.clone(), val_expr.clone());

        self.bir.consts.push(BirConst {
            name: cname,
            is_pub: c.vis.is_pub(),
            ty,
            value: val_expr,
            span: c.span,
        });
    }

    pub fn lower_nested_item(&mut self, item_id: ItemId) {
        self.register_item(item_id);
        self.populate_type_alias(item_id);
        self.populate_type_layout(item_id);
        self.lower_const_item(item_id);
        self.lower_item(item_id);
    }

    pub fn lower_item(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        match item.kind {
            ItemKind::Fn(f) => {
                let fdef = self.find_item_def(item_id, Some(f.name), f.span);
                let fid = self
                    .item_to_fn
                    .get(&item_id)
                    .copied()
                    .or_else(|| fdef.and_then(|d| self.def_to_fn.get(&d).copied()))
                    .unwrap_or_else(|| self.alloc_fn_id());
                let bir_fn = FnLowerer::lower_fn(self, fid, fdef, &f, None);
                self.bir.functions.push(bir_fn);
            }

            ItemKind::Struct(s) => {
                let sname = self.arena.resolve(s.name).to_owned();
                let sdef = self.find_item_def(item_id, Some(s.name), s.span);
                let sid = sdef
                    .and_then(|d| self.def_to_struct.get(&d).copied())
                    .or_else(|| self.name_to_struct.get(&sname).copied());
                let self_ty = sid.map(|id| {
                    let type_args = self
                        .bir
                        .get_struct(id)
                        .map(|bs| {
                            bs.generics
                                .iter()
                                .map(|g| BirType::TypeParam {
                                    id: g.id,
                                    name: g.name.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    BirType::Struct {
                        id,
                        name: sname.clone(),
                        type_args,
                    }
                });
                let registered_methods: Vec<FnId> = sid
                    .and_then(|id| self.bir.get_struct(id))
                    .map(|bs| bs.methods.clone())
                    .unwrap_or_default();

                for (idx, m) in s.methods.iter().enumerate() {
                    let mdef = self.find_method_def(sdef, m);
                    let fid = registered_methods
                        .get(idx)
                        .copied()
                        .or_else(|| self.method_span_to_fn.get(&m.span).copied())
                        .or_else(|| mdef.and_then(|d| self.def_to_fn.get(&d).copied()))
                        .unwrap_or_else(|| self.alloc_fn_id());
                    let bir_fn = FnLowerer::lower_fn(self, fid, mdef, m, self_ty.clone());
                    self.bir.functions.push(bir_fn);
                }
            }

            ItemKind::Enum(e) => {
                let ename = self.arena.resolve(e.name).to_owned();
                let edef = self.find_item_def(item_id, Some(e.name), e.span);
                let eid = edef
                    .and_then(|d| self.def_to_enum.get(&d).copied())
                    .or_else(|| self.name_to_enum.get(&ename).copied());
                let self_ty = eid.map(|id| {
                    let type_args = self
                        .bir
                        .get_enum(id)
                        .map(|be| {
                            be.generics
                                .iter()
                                .map(|g| BirType::TypeParam {
                                    id: g.id,
                                    name: g.name.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    BirType::Enum {
                        id,
                        name: ename.clone(),
                        type_args,
                    }
                });
                let registered_methods: Vec<FnId> = eid
                    .and_then(|id| self.bir.get_enum(id))
                    .map(|be| be.methods.clone())
                    .unwrap_or_default();

                for (idx, m) in e.methods.iter().enumerate() {
                    let mdef = self.find_method_def(edef, m);
                    let fid = registered_methods
                        .get(idx)
                        .copied()
                        .or_else(|| self.method_span_to_fn.get(&m.span).copied())
                        .or_else(|| mdef.and_then(|d| self.def_to_fn.get(&d).copied()))
                        .unwrap_or_else(|| self.alloc_fn_id());
                    let bir_fn = FnLowerer::lower_fn(self, fid, mdef, m, self_ty.clone());
                    self.bir.functions.push(bir_fn);
                }
            }

            ItemKind::Protocol(p) => self.lower_protocol(item_id, &p),

            ItemKind::Impl(im) => self.lower_impl(item_id, &im),

            ItemKind::Import(imp) => self.lower_import(&imp),

            ItemKind::InlineRust { code } => {
                let text = self.arena.resolve(code).to_owned();
                self.bir.inline_rust.push((text, item.span));
            }

            // Consts & TypeAliases already lowered in Pass 1b.
            ItemKind::Const(_) | ItemKind::TypeAlias(_) | ItemKind::Error => {}
        }
    }

    fn lower_protocol(&mut self, item_id: ItemId, p: &ProtocolDecl) {
        let pname = self.arena.resolve(p.name).to_owned();
        let pdef = self.find_item_def(item_id, Some(p.name), p.span);
        let pid = pdef
            .and_then(|d| self.def_to_protocol.get(&d).copied())
            .unwrap_or(ProtocolId(self.bir.protocols.len() as u32));

        let generics = self.lower_generics(&p.generics, None);
        let super_traits = p
            .super_protocols
            .iter()
            .map(|&t| self.lower_trait_bound(t, None))
            .collect();

        let self_ty = BirType::Opaque("Self".to_owned());
        let mut methods = Vec::with_capacity(p.methods.len());
        for m in &p.methods {
            let mdef = self.find_method_def(pdef, m);
            let mname = self.arena.resolve(m.name).to_owned();
            let m_generics = self.lower_generics(&m.generics, Some(&self_ty));

            let mut params = Vec::new();
            let mut next_lid = 0u32;
            if let Some(sp) = m.self_param {
                params.push(BirParam {
                    local: LocalId(next_lid),
                    name: "self".to_owned(),
                    ty: self_ty.clone(),
                    borrow: BorrowMode::SharedRef,
                    is_self: true,
                    span: sp.span,
                });
                next_lid += 1;
            }
            for param in &m.params {
                let p_ty = param
                    .ty
                    .map(|t| self.lower_type(t, Some(&self_ty)))
                    .unwrap_or(BirType::Unit);
                params.push(BirParam {
                    local: LocalId(next_lid),
                    name: self.arena.resolve(param.name).to_owned(),
                    ty: p_ty,
                    borrow: BorrowMode::Owned,
                    is_self: false,
                    span: param.span,
                });
                next_lid += 1;
            }

            let ret_ty = m
                .ret_ty
                .map(|t| self.lower_type(t, Some(&self_ty)))
                .unwrap_or(BirType::Unit);
            let err_ty = m.raises_ty.map(|t| self.lower_type(t, Some(&self_ty)));

            let default_body = if m.body.is_some() {
                let fid = self
                    .method_span_to_fn
                    .get(&m.span)
                    .copied()
                    .or_else(|| mdef.and_then(|d| self.def_to_fn.get(&d).copied()))
                    .unwrap_or_else(|| self.alloc_fn_id());
                let bir_fn = FnLowerer::lower_fn(self, fid, mdef, m, Some(self_ty.clone()));
                self.bir.functions.push(bir_fn);
                Some(fid)
            } else {
                None
            };

            methods.push(BirProtocolMethod {
                name: mname,
                generics: m_generics,
                params,
                ret_ty,
                err_ty,
                default_body,
                span: m.span,
            });
        }

        self.bir.protocols.push(BirProtocol {
            id: pid,
            name: pname,
            is_pub: p.vis.is_pub(),
            generics,
            super_traits,
            methods,
            span: p.span,
        });
    }

    fn lower_impl(&mut self, item_id: ItemId, im: &ImplDecl) {
        let im_def = self.find_item_def(item_id, None, im.span);
        let generics = self.lower_generics(&im.generics, None);
        let target_ty = self.lower_type(im.target, None);
        let protocol = im
            .protocol
            .map(|p| self.lower_trait_bound(p, Some(&target_ty)));

        let mut method_ids = Vec::with_capacity(im.methods.len());
        for m in &im.methods {
            let mdef = self.find_method_def(im_def, m);
            let fid = self
                .method_span_to_fn
                .get(&m.span)
                .copied()
                .or_else(|| mdef.and_then(|d| self.def_to_fn.get(&d).copied()))
                .unwrap_or_else(|| self.alloc_fn_id());
            let bir_fn = FnLowerer::lower_fn(self, fid, mdef, m, Some(target_ty.clone()));
            self.bir.functions.push(bir_fn);
            method_ids.push(fid);
        }

        self.bir.impls.push(BirImpl {
            protocol,
            target_ty,
            generics,
            methods: method_ids,
            span: im.span,
        });
    }

    fn lower_import(&mut self, imp: &ImportDecl) {
        let bir_imp = match &imp.kind {
            ImportKind::Module { path, alias } => BirImport {
                path: path
                    .iter()
                    .map(|&s| self.arena.resolve(s).to_owned())
                    .collect(),
                alias: alias.map(|s| self.arena.resolve(s).to_owned()),
                items: Vec::new(),
                wildcard: false,
                span: imp.span,
            },
            ImportKind::From {
                path,
                items,
                wildcard,
            } => BirImport {
                path: path
                    .iter()
                    .map(|&s| self.arena.resolve(s).to_owned())
                    .collect(),
                alias: None,
                items: items
                    .iter()
                    .map(|it| {
                        (
                            self.arena.resolve(it.name).to_owned(),
                            it.alias.map(|a| self.arena.resolve(a).to_owned()),
                        )
                    })
                    .collect(),
                wildcard: *wildcard,
                span: imp.span,
            },
        };
        self.bir.imports.push(bir_imp);
    }

    pub fn lower_generics(
        &self,
        params: &[AstGenericParam],
        self_ty: Option<&BirType>,
    ) -> Vec<GenericParam> {
        params
            .iter()
            .enumerate()
            .map(|(idx, g)| GenericParam {
                id: TypeParamId(idx as u32),
                name: self.arena.resolve(g.name).to_owned(),
                bounds: g
                    .bounds
                    .iter()
                    .map(|&b| self.lower_trait_bound(b, self_ty))
                    .collect(),
            })
            .collect()
    }

    pub fn lower_trait_bound(&self, ty_id: TypeId, self_ty: Option<&BirType>) -> TraitBound {
        let texpr = self.arena.ty(ty_id);
        match &texpr.kind {
            TypeKind::Named { path, args } => {
                let trait_name = path
                    .iter()
                    .map(|&s| self.arena.resolve(s))
                    .collect::<Vec<_>>()
                    .join("::");
                let type_args = args
                    .iter()
                    .map(|&a| self.lower_type(a, self_ty))
                    .collect();
                TraitBound {
                    trait_name,
                    type_args,
                }
            }
            _ => TraitBound::simple("Unknown"),
        }
    }

    pub fn lower_type(&self, ty_id: TypeId, self_ty: Option<&BirType>) -> BirType {
        let texpr = self.arena.ty(ty_id);
        match &texpr.kind {
            TypeKind::Named { path, args } => {
                let lowered_args: Vec<BirType> =
                    args.iter().map(|&a| self.lower_type(a, self_ty)).collect();

                if let Some(&def_id) = self.resolved.type_resolutions.get(&ty_id) {
                    let def = self.resolved.def(def_id);
                    match def.kind {
                        DefKind::Struct => {
                            if let Some(&sid) = self.def_to_struct.get(&def_id) {
                                return BirType::Struct {
                                    id: sid,
                                    name: def.name.clone(),
                                    type_args: lowered_args,
                                };
                            }
                        }
                        DefKind::Enum => {
                            if let Some(&eid) = self.def_to_enum.get(&def_id) {
                                return BirType::Enum {
                                    id: eid,
                                    name: def.name.clone(),
                                    type_args: lowered_args,
                                };
                            }
                        }
                        DefKind::TypeParam => {
                            return BirType::TypeParam {
                                id: TypeParamId(def_id.0),
                                name: def.name.clone(),
                            };
                        }
                        DefKind::TypeAlias => {
                            if let Some(aliased) = self.type_aliases.get(&def_id) {
                                return aliased.clone();
                            }
                            if let Some(aliased) = self.typed.def_types.get(&def_id) {
                                return self.remap_type(aliased);
                            }
                        }
                        _ => {}
                    }
                }

                let names: Vec<&str> = path.iter().map(|&s| self.arena.resolve(s)).collect();
                if names.len() == 1 {
                    let name = names[0];
                    match name {
                        "int" | "i32" => return BirType::I32,
                        "i8" => return BirType::I8,
                        "i16" => return BirType::I16,
                        "i64" => return BirType::I64,
                        "isize" => return BirType::Isize,
                        "u8" => return BirType::U8,
                        "u16" => return BirType::U16,
                        "u32" => return BirType::U32,
                        "u64" => return BirType::U64,
                        "usize" => return BirType::Usize,
                        "f32" => return BirType::F32,
                        "f64" | "float" => return BirType::F64,
                        "bool" => return BirType::Bool,
                        "char" => return BirType::Char,
                        "str" | "String" => return BirType::Str,
                        "list" | "List" | "Vec" if lowered_args.len() == 1 => {
                            return BirType::list(lowered_args[0].clone());
                        }
                        "dict" | "Dict" | "HashMap" if lowered_args.len() == 2 => {
                            return BirType::dict(lowered_args[0].clone(), lowered_args[1].clone());
                        }
                        "Option" if lowered_args.len() == 1 => {
                            return BirType::option(lowered_args[0].clone());
                        }
                        "Result" if lowered_args.len() == 2 => {
                            return BirType::result(
                                lowered_args[0].clone(),
                                lowered_args[1].clone(),
                            );
                        }
                        "Box" if lowered_args.len() == 1 => {
                            return BirType::smart_ptr(SmartPtrKind::Box, lowered_args[0].clone());
                        }
                        "Rc" if lowered_args.len() == 1 => {
                            return BirType::smart_ptr(SmartPtrKind::Rc, lowered_args[0].clone());
                        }
                        "Arc" if lowered_args.len() == 1 => {
                            return BirType::smart_ptr(SmartPtrKind::Arc, lowered_args[0].clone());
                        }
                        "Future" if lowered_args.len() == 1 => {
                            return BirType::future(lowered_args[0].clone());
                        }
                        _ => {}
                    }
                    if let Some(&sid) = self.name_to_struct.get(name) {
                        return BirType::Struct {
                            id: sid,
                            name: name.to_owned(),
                            type_args: lowered_args,
                        };
                    }
                    if let Some(&eid) = self.name_to_enum.get(name) {
                        return BirType::Enum {
                            id: eid,
                            name: name.to_owned(),
                            type_args: lowered_args,
                        };
                    }
                    if let Some(aliased) = self.type_aliases_by_name.get(name) {
                        return aliased.clone();
                    }
                    if bag_std_registry::StdRegistry::global()
                        .find_type(name)
                        .is_some()
                    {
                        return BirType::Named {
                            name: name.to_owned(),
                            type_args: lowered_args,
                        };
                    }
                }
                if let Some(&def_id) = self.resolved.type_resolutions.get(&ty_id) {
                    if let Some(target) = self.resolved.import_targets.get(&def_id) {
                        let reg = bag_std_registry::StdRegistry::global();
                        let spec = match target {
                            bag_resolve::ImportTarget::StdItem { module, item }
                                if names.len() == 1 =>
                            {
                                reg.find_type_in_module(module, item)
                            }
                            bag_resolve::ImportTarget::StdModule { module } if names.len() == 2 => {
                                reg.find_type_in_module(module, names[1])
                            }
                            bag_resolve::ImportTarget::StdRoot if names.len() == 3 => {
                                reg.find_type_in_module(names[1], names[2])
                            }
                            _ => None,
                        };
                        if let Some(s) = spec {
                            return BirType::Named {
                                name: s.name.clone(),
                                type_args: lowered_args,
                            };
                        }
                    }
                }
                BirType::Opaque(names.join("::"))
            }
            TypeKind::Optional(inner) => BirType::option(self.lower_type(*inner, self_ty)),
            TypeKind::List(elem) => BirType::list(self.lower_type(*elem, self_ty)),
            TypeKind::Dict { key, value } => {
                BirType::dict(self.lower_type(*key, self_ty), self.lower_type(*value, self_ty))
            }
            TypeKind::Tuple(elems) => {
                if elems.is_empty() {
                    BirType::Unit
                } else {
                    BirType::Tuple(elems.iter().map(|&t| self.lower_type(t, self_ty)).collect())
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                let ps = params
                    .iter()
                    .map(|&p| self.lower_type(p, self_ty))
                    .collect();
                let mut r = ret
                    .map(|t| self.lower_type(t, self_ty))
                    .unwrap_or(BirType::Unit);
                if let Some(err_id) = raises {
                    r = BirType::result(r, self.lower_type(*err_id, self_ty));
                }
                BirType::FnPtr {
                    params: ps,
                    ret: Box::new(r),
                }
            }
            TypeKind::Box(inner) => {
                BirType::smart_ptr(SmartPtrKind::Box, self.lower_type(*inner, self_ty))
            }
            TypeKind::Shared(inner) => {
                BirType::smart_ptr(SmartPtrKind::Rc, self.lower_type(*inner, self_ty))
            }
            TypeKind::Unit | TypeKind::Infer | TypeKind::Error => BirType::Unit,
            TypeKind::SelfType => self_ty
                .cloned()
                .unwrap_or_else(|| BirType::Opaque("Self".to_owned())),
        }
    }

    /// Rewrites [`BirType::Struct`] / [`BirType::Enum`] IDs coming from [`TypedModule`] so they
    /// match the canonical [`StructId`] / [`EnumId`] indices assigned in this [`BirModule`].
    pub fn remap_type(&self, ty: &BirType) -> BirType {
        match ty {
            BirType::Unit
            | BirType::Never
            | BirType::Bool
            | BirType::I8
            | BirType::I16
            | BirType::I32
            | BirType::I64
            | BirType::Isize
            | BirType::U8
            | BirType::U16
            | BirType::U32
            | BirType::U64
            | BirType::Usize
            | BirType::F32
            | BirType::F64
            | BirType::Char
            | BirType::Str
            | BirType::TypeParam { .. }
            | BirType::Opaque(_) => ty.clone(),

            BirType::Option(inner) => BirType::option(self.remap_type(inner)),
            BirType::Result { ok, err } => {
                BirType::result(self.remap_type(ok), self.remap_type(err))
            }
            BirType::Tuple(elems) => {
                BirType::Tuple(elems.iter().map(|e| self.remap_type(e)).collect())
            }
            BirType::List(elem) => BirType::list(self.remap_type(elem)),
            BirType::Dict { key, value } => {
                BirType::dict(self.remap_type(key), self.remap_type(value))
            }
            BirType::Struct {
                id,
                name,
                type_args,
            } => {
                let canon_id = self.name_to_struct.get(name).copied().unwrap_or(*id);
                BirType::Struct {
                    id: canon_id,
                    name: name.clone(),
                    type_args: type_args.iter().map(|a| self.remap_type(a)).collect(),
                }
            }
            BirType::Enum {
                id,
                name,
                type_args,
            } => {
                let canon_id = self.name_to_enum.get(name).copied().unwrap_or(*id);
                BirType::Enum {
                    id: canon_id,
                    name: name.clone(),
                    type_args: type_args.iter().map(|a| self.remap_type(a)).collect(),
                }
            }
            BirType::FnPtr { params, ret } => BirType::FnPtr {
                params: params.iter().map(|p| self.remap_type(p)).collect(),
                ret: Box::new(self.remap_type(ret)),
            },
            BirType::SmartPtr { kind, inner } => {
                BirType::smart_ptr(*kind, self.remap_type(inner))
            }
            BirType::Future(inner) => BirType::future(self.remap_type(inner)),
            BirType::Ref { mode, inner } => BirType::borrowed(*mode, self.remap_type(inner)),
            BirType::Named { name, type_args } => BirType::Named {
                name: name.clone(),
                type_args: type_args.iter().map(|a| self.remap_type(a)).collect(),
            },
        }
    }

    pub fn remap_generic_param(&self, g: &GenericParam) -> GenericParam {
        GenericParam {
            id: g.id,
            name: g.name.clone(),
            bounds: g
                .bounds
                .iter()
                .map(|b| TraitBound {
                    trait_name: b.trait_name.clone(),
                    type_args: b.type_args.iter().map(|t| self.remap_type(t)).collect(),
                })
                .collect(),
        }
    }
}
