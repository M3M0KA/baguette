//! Automatic trait derive computation (`Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Default`)
//! for BIR structs and enums based on their field capabilities.

use std::collections::HashMap;

use bag_bir::{BirModule, BirType, BorrowMode, DeriveKind, EnumId, SmartPtrKind, StructId};

/// Computes and populates the maximal safe subset of automatic derives
/// (`Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Default`) on every struct and enum in `module`.
pub fn compute_auto_derives(module: &mut BirModule) {
    let struct_ids: Vec<StructId> = module.structs.iter().map(|s| s.id).collect();
    let enum_ids: Vec<EnumId> = module.enums.iter().map(|e| e.id).collect();

    // Optimistic fixed-point traits (inductive over recursive types).
    let debug = solve_optimistic(module, &struct_ids, &enum_ids, TraitQuery::Debug);
    let clone = solve_optimistic(module, &struct_ids, &enum_ids, TraitQuery::Clone);
    let hash = solve_optimistic(module, &struct_ids, &enum_ids, TraitQuery::Hash);
    let eq = solve_optimistic_with_hash(module, &struct_ids, &enum_ids, &hash, TraitQuery::Eq);
    let partial_eq = solve_optimistic_with_hash_and_eq(
        module,
        &struct_ids,
        &enum_ids,
        &hash,
        &eq,
        TraitQuery::PartialEq,
    );

    // Pessimistic fixed-point for `Default` (enums never auto-derive `Default` in Rust without
    // an explicit `#[default]` variant attribute, and non-Option cyclic structs cannot be Default).
    let default_map = solve_default(module, &struct_ids);

    for s in &mut module.structs {
        let mut derives = Vec::new();
        if *debug.0.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::Debug);
        }
        if *clone.0.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::Clone);
        }
        if *partial_eq.0.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::PartialEq);
        }
        if *eq.0.get(&s.id).unwrap_or(&false) && *partial_eq.0.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::Eq);
        }
        if *hash.0.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::Hash);
        }
        if *default_map.get(&s.id).unwrap_or(&false) {
            derives.push(DeriveKind::Default);
        }
        s.derives = derives;
    }

    for e in &mut module.enums {
        let mut derives = Vec::new();
        if *debug.1.get(&e.id).unwrap_or(&false) {
            derives.push(DeriveKind::Debug);
        }
        if *clone.1.get(&e.id).unwrap_or(&false) {
            derives.push(DeriveKind::Clone);
        }
        if *partial_eq.1.get(&e.id).unwrap_or(&false) {
            derives.push(DeriveKind::PartialEq);
        }
        if *eq.1.get(&e.id).unwrap_or(&false) && *partial_eq.1.get(&e.id).unwrap_or(&false) {
            derives.push(DeriveKind::Eq);
        }
        if *hash.1.get(&e.id).unwrap_or(&false) {
            derives.push(DeriveKind::Hash);
        }
        e.derives = derives;
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TraitQuery {
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
}

type FlagMaps = (HashMap<StructId, bool>, HashMap<EnumId, bool>);

fn init_maps(struct_ids: &[StructId], enum_ids: &[EnumId], initial: bool) -> FlagMaps {
    let sm: HashMap<StructId, bool> = struct_ids.iter().map(|&id| (id, initial)).collect();
    let em: HashMap<EnumId, bool> = enum_ids.iter().map(|&id| (id, initial)).collect();
    (sm, em)
}

fn solve_optimistic(
    module: &BirModule,
    struct_ids: &[StructId],
    enum_ids: &[EnumId],
    query: TraitQuery,
) -> FlagMaps {
    let mut maps = init_maps(struct_ids, enum_ids, true);
    let empty = init_maps(&[], &[], false);
    loop {
        let mut changed = false;
        for s in &module.structs {
            if !maps.0[&s.id] {
                continue;
            }
            let ok = s
                .fields
                .iter()
                .all(|f| type_supports(&f.ty, query, &maps, &empty, &empty));
            if !ok {
                maps.0.insert(s.id, false);
                changed = true;
            }
        }
        for e in &module.enums {
            if !maps.1[&e.id] {
                continue;
            }
            let ok = e.variants.iter().all(|v| {
                v.fields
                    .iter()
                    .all(|f| type_supports(&f.ty, query, &maps, &empty, &empty))
            });
            if !ok {
                maps.1.insert(e.id, false);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    maps
}

fn solve_optimistic_with_hash(
    module: &BirModule,
    struct_ids: &[StructId],
    enum_ids: &[EnumId],
    hash_maps: &FlagMaps,
    query: TraitQuery,
) -> FlagMaps {
    let mut maps = init_maps(struct_ids, enum_ids, true);
    let empty = init_maps(&[], &[], false);
    loop {
        let mut changed = false;
        for s in &module.structs {
            if !maps.0[&s.id] {
                continue;
            }
            let ok = s
                .fields
                .iter()
                .all(|f| type_supports(&f.ty, query, &maps, hash_maps, &empty));
            if !ok {
                maps.0.insert(s.id, false);
                changed = true;
            }
        }
        for e in &module.enums {
            if !maps.1[&e.id] {
                continue;
            }
            let ok = e.variants.iter().all(|v| {
                v.fields
                    .iter()
                    .all(|f| type_supports(&f.ty, query, &maps, hash_maps, &empty))
            });
            if !ok {
                maps.1.insert(e.id, false);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    maps
}

fn solve_optimistic_with_hash_and_eq(
    module: &BirModule,
    struct_ids: &[StructId],
    enum_ids: &[EnumId],
    hash_maps: &FlagMaps,
    eq_maps: &FlagMaps,
    query: TraitQuery,
) -> FlagMaps {
    let mut maps = init_maps(struct_ids, enum_ids, true);
    loop {
        let mut changed = false;
        for s in &module.structs {
            if !maps.0[&s.id] {
                continue;
            }
            let ok = s
                .fields
                .iter()
                .all(|f| type_supports(&f.ty, query, &maps, hash_maps, eq_maps));
            if !ok {
                maps.0.insert(s.id, false);
                changed = true;
            }
        }
        for e in &module.enums {
            if !maps.1[&e.id] {
                continue;
            }
            let ok = e.variants.iter().all(|v| {
                v.fields
                    .iter()
                    .all(|f| type_supports(&f.ty, query, &maps, hash_maps, eq_maps))
            });
            if !ok {
                maps.1.insert(e.id, false);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    maps
}

fn type_supports(
    ty: &BirType,
    query: TraitQuery,
    current: &FlagMaps,
    hash_maps: &FlagMaps,
    eq_maps: &FlagMaps,
) -> bool {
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
        | BirType::Char
        | BirType::Str
        | BirType::TypeParam { .. } => true,

        BirType::F32 | BirType::F64 => matches!(
            query,
            TraitQuery::Debug | TraitQuery::Clone | TraitQuery::PartialEq
        ),

        BirType::Named { name, .. } => {
            let Some(spec) = bag_std_registry::StdRegistry::global().find_type(name) else {
                return false;
            };
            match query {
                TraitQuery::Debug => spec.is_debug,
                TraitQuery::Clone => spec.is_clone,
                _ => spec.is_copy,
            }
        }

        BirType::Opaque(_) | BirType::Future(_) => false,

        BirType::FnPtr { params, .. } => match query {
            TraitQuery::Clone => true,
            _ => params.len() <= 12,
        },

        BirType::Option(inner) | BirType::List(inner) => {
            type_supports(inner, query, current, hash_maps, eq_maps)
        }

        BirType::Result { ok, err } => {
            type_supports(ok, query, current, hash_maps, eq_maps)
                && type_supports(err, query, current, hash_maps, eq_maps)
        }

        BirType::Dict { key, value } => match query {
            TraitQuery::Hash => false,
            TraitQuery::PartialEq => {
                type_supports(key, TraitQuery::Hash, hash_maps, hash_maps, eq_maps)
                    && type_supports(key, TraitQuery::Eq, eq_maps, hash_maps, eq_maps)
                    && type_supports(value, query, current, hash_maps, eq_maps)
            }
            TraitQuery::Eq => {
                type_supports(key, TraitQuery::Hash, hash_maps, hash_maps, eq_maps)
                    && type_supports(key, TraitQuery::Eq, current, hash_maps, eq_maps)
                    && type_supports(value, query, current, hash_maps, eq_maps)
            }
            TraitQuery::Debug | TraitQuery::Clone => {
                type_supports(key, query, current, hash_maps, eq_maps)
                    && type_supports(value, query, current, hash_maps, eq_maps)
            }
        },

        BirType::Tuple(elems) => {
            elems.len() <= 12
                && elems
                    .iter()
                    .all(|e| type_supports(e, query, current, hash_maps, eq_maps))
        }

        BirType::SmartPtr { kind, inner } => match query {
            TraitQuery::Debug => type_supports(inner, query, current, hash_maps, eq_maps),
            TraitQuery::Clone => match kind {
                SmartPtrKind::Rc
                | SmartPtrKind::RcRefCell
                | SmartPtrKind::Arc
                | SmartPtrKind::ArcMutex
                | SmartPtrKind::ArcRwLock => true,
                SmartPtrKind::None | SmartPtrKind::Box => {
                    type_supports(inner, query, current, hash_maps, eq_maps)
                }
            },
            TraitQuery::PartialEq | TraitQuery::Eq => match kind {
                SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock => false,
                SmartPtrKind::None
                | SmartPtrKind::Box
                | SmartPtrKind::Rc
                | SmartPtrKind::RcRefCell
                | SmartPtrKind::Arc => type_supports(inner, query, current, hash_maps, eq_maps),
            },
            TraitQuery::Hash => match kind {
                SmartPtrKind::RcRefCell | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock => false,
                SmartPtrKind::None | SmartPtrKind::Box | SmartPtrKind::Rc | SmartPtrKind::Arc => {
                    type_supports(inner, query, current, hash_maps, eq_maps)
                }
            },
        },

        BirType::Ref { mode, inner } => match query {
            TraitQuery::Clone => *mode == BorrowMode::SharedRef,
            _ => type_supports(inner, query, current, hash_maps, eq_maps),
        },

        BirType::Struct { id, type_args, .. } => {
            *current.0.get(id).unwrap_or(&false)
                && type_args
                    .iter()
                    .all(|a| type_supports(a, query, current, hash_maps, eq_maps))
        }

        BirType::Enum { id, type_args, .. } => {
            *current.1.get(id).unwrap_or(&false)
                && type_args
                    .iter()
                    .all(|a| type_supports(a, query, current, hash_maps, eq_maps))
        }
    }
}

fn solve_default(module: &BirModule, struct_ids: &[StructId]) -> HashMap<StructId, bool> {
    let mut map: HashMap<StructId, bool> = struct_ids.iter().map(|&id| (id, false)).collect();
    loop {
        let mut changed = false;
        for s in &module.structs {
            if map[&s.id] {
                continue;
            }
            if s.fields.iter().all(|f| type_supports_default(&f.ty, &map)) {
                map.insert(s.id, true);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    map
}

fn type_supports_default(ty: &BirType, struct_defaults: &HashMap<StructId, bool>) -> bool {
    match ty {
        BirType::Unit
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
        | BirType::Option(_)
        | BirType::List(_)
        | BirType::Dict { .. } => true,

        BirType::Never
        | BirType::Result { .. }
        | BirType::FnPtr { .. }
        | BirType::Future(_)
        | BirType::Ref { .. }
        | BirType::Enum { .. }
        | BirType::Named { .. }
        | BirType::Opaque(_) => false,

        BirType::Tuple(elems) => {
            elems.len() <= 12
                && elems
                    .iter()
                    .all(|e| type_supports_default(e, struct_defaults))
        }

        BirType::SmartPtr { inner, .. } => type_supports_default(inner, struct_defaults),

        BirType::Struct { id, type_args, .. } => {
            *struct_defaults.get(id).unwrap_or(&false)
                && type_args
                    .iter()
                    .all(|a| type_supports_default(a, struct_defaults))
        }
    }
}
