use super::*;

// Automatic Derive Fixed-Point Computation

pub(super) const STRUCT_DERIVES: &[DeriveKind] = &[
    DeriveKind::Debug,
    DeriveKind::Clone,
    DeriveKind::PartialEq,
    DeriveKind::Eq,
    DeriveKind::Hash,
    DeriveKind::Default,
];

pub(super) const ENUM_DERIVES: &[DeriveKind] = &[
    DeriveKind::Debug,
    DeriveKind::Clone,
    DeriveKind::PartialEq,
    DeriveKind::Eq,
    DeriveKind::Hash,
];

pub(super) fn compute_automatic_derives(
    struct_order: &[DefId],
    enum_order: &[DefId],
    structs: &mut HashMap<DefId, StructTypeInfo>,
    enums: &mut HashMap<DefId, EnumTypeInfo>,
) {
    let mut struct_flags: HashMap<StructId, HashSet<DeriveKind>> = HashMap::new();
    let mut enum_flags: HashMap<EnumId, HashSet<DeriveKind>> = HashMap::new();

    for &def_id in struct_order {
        let s = &structs[&def_id];
        let sid = StructId(struct_order.iter().position(|&d| d == def_id).unwrap_or(0) as u32);
        let _ = s;
        struct_flags.insert(sid, STRUCT_DERIVES.iter().copied().collect());
    }
    for &def_id in enum_order {
        let eid = EnumId(enum_order.iter().position(|&d| d == def_id).unwrap_or(0) as u32);
        enum_flags.insert(eid, ENUM_DERIVES.iter().copied().collect());
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (i, &def_id) in struct_order.iter().enumerate() {
            let sid = StructId(i as u32);
            let s = &structs[&def_id];
            let current = struct_flags[&sid].clone();
            for dk in current {
                if !s
                    .fields
                    .iter()
                    .all(|f| bir_type_supports_derive(&f.ty, dk, &struct_flags, &enum_flags))
                {
                    if let Some(flags) = struct_flags.get_mut(&sid) {
                        flags.remove(&dk);
                    }
                    changed = true;
                }
            }
        }
        for (i, &def_id) in enum_order.iter().enumerate() {
            let eid = EnumId(i as u32);
            let e = &enums[&def_id];
            let current = enum_flags[&eid].clone();
            for dk in current {
                let ok = e.variants.iter().all(|v| {
                    v.fields
                        .iter()
                        .all(|(_, ty)| bir_type_supports_derive(ty, dk, &struct_flags, &enum_flags))
                });
                if !ok {
                    if let Some(flags) = enum_flags.get_mut(&eid) {
                        flags.remove(&dk);
                    }
                    changed = true;
                }
            }
        }
    }

    for (i, &def_id) in struct_order.iter().enumerate() {
        let sid = StructId(i as u32);
        let flags = &struct_flags[&sid];
        let ordered: Vec<DeriveKind> = STRUCT_DERIVES
            .iter()
            .copied()
            .filter(|dk| flags.contains(dk))
            .collect();
        if let Some(meta) = structs.get_mut(&def_id) {
            meta.derives = ordered;
        }
    }
    for (i, &def_id) in enum_order.iter().enumerate() {
        let eid = EnumId(i as u32);
        let flags = &enum_flags[&eid];
        let ordered: Vec<DeriveKind> = ENUM_DERIVES
            .iter()
            .copied()
            .filter(|dk| flags.contains(dk))
            .collect();
        if let Some(meta) = enums.get_mut(&def_id) {
            meta.derives = ordered;
        }
    }
}

pub(super) fn bir_type_supports_derive(
    ty: &BirType,
    dk: DeriveKind,
    struct_flags: &HashMap<StructId, HashSet<DeriveKind>>,
    enum_flags: &HashMap<EnumId, HashSet<DeriveKind>>,
) -> bool {
    match ty {
        BirType::F32 | BirType::F64 => !matches!(dk, DeriveKind::Eq | DeriveKind::Hash),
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
        | BirType::Char => true,
        BirType::Str => !matches!(dk, DeriveKind::Copy),
        BirType::Option(inner) => match dk {
            DeriveKind::Default => true, // `Option<T>::default()` is `None` regardless of `T`.
            _ => bir_type_supports_derive(inner, dk, struct_flags, enum_flags),
        },
        BirType::Result { ok, err } => match dk {
            DeriveKind::Default => false,
            _ => {
                bir_type_supports_derive(ok, dk, struct_flags, enum_flags)
                    && bir_type_supports_derive(err, dk, struct_flags, enum_flags)
            }
        },
        BirType::Tuple(elems) => elems
            .iter()
            .all(|e| bir_type_supports_derive(e, dk, struct_flags, enum_flags)),
        BirType::List(elem) => match dk {
            DeriveKind::Copy => false,
            DeriveKind::Default => true,
            _ => bir_type_supports_derive(elem, dk, struct_flags, enum_flags),
        },
        BirType::Dict { key, value } => match dk {
            DeriveKind::Copy | DeriveKind::Hash => false,
            DeriveKind::Default => true,
            _ => {
                bir_type_supports_derive(key, dk, struct_flags, enum_flags)
                    && bir_type_supports_derive(value, dk, struct_flags, enum_flags)
            }
        },
        BirType::Struct { id, type_args, .. } => {
            let base_ok = struct_flags.get(id).is_some_and(|s| s.contains(&dk));
            base_ok
                && type_args
                    .iter()
                    .all(|a| bir_type_supports_derive(a, dk, struct_flags, enum_flags))
        }
        BirType::Enum { id, type_args, .. } => {
            let base_ok = enum_flags.get(id).is_some_and(|s| s.contains(&dk));
            base_ok
                && type_args
                    .iter()
                    .all(|a| bir_type_supports_derive(a, dk, struct_flags, enum_flags))
        }
        BirType::SmartPtr { inner, .. } => match dk {
            DeriveKind::Copy => false,
            _ => bir_type_supports_derive(inner, dk, struct_flags, enum_flags),
        },
        BirType::TypeParam { .. } => matches!(dk, DeriveKind::Debug | DeriveKind::Clone),
        BirType::Named { name, .. } => {
            let Some(spec) = StdRegistry::global().find_type(name) else {
                return false;
            };
            match dk {
                DeriveKind::Copy => spec.is_copy,
                DeriveKind::Clone => spec.is_clone,
                DeriveKind::Debug => spec.is_debug,
                _ => false,
            }
        }
        BirType::FnPtr { .. } | BirType::Future(_) | BirType::Ref { .. } | BirType::Opaque(_) => {
            false
        }
    }
}
