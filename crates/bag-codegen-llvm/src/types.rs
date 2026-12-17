//! LLVM IR type lowering, target triple/datalayout selection, and size/alignment helpers.

use std::collections::HashMap;
use std::fmt::Write as _;

use bag_bir::{BirEnum, BirModule, BirStruct, BirType, EnumId, StructId};

/// Returns the default LLVM target triple for the host platform.
pub fn default_target_triple() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "aarch64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", not(target_env = "musl")))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
    {
        "x86_64-unknown-linux-musl"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64", not(target_env = "musl")))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "musl"))]
    {
        "aarch64-unknown-linux-musl"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
    )))]
    {
        "x86_64-unknown-linux-gnu"
    }
}

/// Returns an LLVM 18+ `target datalayout` string matching `triple`.
pub fn datalayout_for_triple(triple: &str) -> &'static str {
    if triple.contains("windows-msvc") {
        if triple.starts_with("aarch64") {
            "e-m:w-p:64:64-i32:32-i64:64-i128:128-n32:64-S128"
        } else {
            "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
        }
    } else if triple.contains("apple-darwin") {
        if triple.starts_with("aarch64") {
            "e-m:o-i64:64-i128:128-n32:64-S128-Fn32"
        } else {
            "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
        }
    } else if triple.starts_with("aarch64") {
        "e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128"
    } else {
        "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
    }
}

/// Sanitizes an arbitrary Baguette identifier into a valid LLVM identifier fragment.
pub fn sanitize_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, ch) in name.chars().enumerate() {
        let valid = ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == '$';
        if i == 0 && ch.is_ascii_digit() {
            out.push('_');
        }
        if valid {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("_anon");
    }
    out
}

/// Returns the canonical LLVM named struct type for a `BirStruct` name.
pub fn struct_llvm_name(name: &str) -> String {
    format!("%struct.{}", sanitize_ident(name))
}

/// Returns the canonical LLVM named enum type for a `BirEnum` name.
pub fn enum_llvm_name(name: &str) -> String {
    format!("%enum.{}", sanitize_ident(name))
}

/// Returns the canonical LLVM named payload struct type for an enum variant.
pub fn enum_variant_llvm_name(enum_name: &str, variant_name: &str) -> String {
    format!(
        "%enum.{}.{}",
        sanitize_ident(enum_name),
        sanitize_ident(variant_name)
    )
}

/// Precomputed layout metadata for an enum type.
#[derive(Clone, Debug)]
pub struct EnumLayout {
    pub payload_size: usize,
    pub has_payload: bool,
    pub variant_indices: HashMap<String, u32>,
}

/// Registry of lowered struct/enum layouts for a `BirModule`.
#[derive(Clone, Debug)]
pub struct TypeContext {
    pub struct_by_id: HashMap<StructId, usize>,
    pub struct_by_name: HashMap<String, usize>,
    pub enum_by_id: HashMap<EnumId, usize>,
    pub enum_by_name: HashMap<String, usize>,
    pub enum_layouts: HashMap<EnumId, EnumLayout>,
    pub needs_list_type: bool,
    pub needs_dict_type: bool,
}

impl TypeContext {
    /// Builds layout tables for all structs and enums in `module`.
    pub fn from_module(module: &BirModule) -> Self {
        let mut ctx = Self {
            struct_by_id: HashMap::new(),
            struct_by_name: HashMap::new(),
            enum_by_id: HashMap::new(),
            enum_by_name: HashMap::new(),
            enum_layouts: HashMap::new(),
            needs_list_type: false,
            needs_dict_type: false,
        };

        for (idx, s) in module.structs.iter().enumerate() {
            ctx.struct_by_id.insert(s.id, idx);
            ctx.struct_by_name.insert(s.name.clone(), idx);
        }
        for (idx, e) in module.enums.iter().enumerate() {
            ctx.enum_by_id.insert(e.id, idx);
            ctx.enum_by_name.insert(e.name.clone(), idx);
        }

        // Compute enum layouts (max variant payload size in bytes).
        for e in &module.enums {
            let mut max_payload = 0usize;
            let mut has_payload = false;
            let mut variant_indices = HashMap::new();
            for (v_idx, v) in e.variants.iter().enumerate() {
                variant_indices.insert(v.name.clone(), v_idx as u32);
                if !v.fields.is_empty() {
                    has_payload = true;
                    let sz = ctx.aggregate_size(module, v.fields.iter().map(|f| &f.ty), 0);
                    if sz > max_payload {
                        max_payload = sz;
                    }
                }
            }
            if has_payload && max_payload == 0 {
                max_payload = 1;
            }
            ctx.enum_layouts.insert(
                e.id,
                EnumLayout {
                    payload_size: max_payload,
                    has_payload,
                    variant_indices,
                },
            );
        }

        ctx
    }

    /// Marks any auxiliary collection types referenced by `ty`.
    pub fn record_type_uses(&mut self, ty: &BirType) {
        match ty {
            BirType::List(inner) => {
                self.needs_list_type = true;
                self.record_type_uses(inner);
            }
            BirType::Dict { key, value } => {
                self.needs_dict_type = true;
                self.record_type_uses(key);
                self.record_type_uses(value);
            }
            BirType::Option(inner)
            | BirType::Future(inner)
            | BirType::SmartPtr { inner, .. }
            | BirType::Ref { inner, .. } => {
                self.record_type_uses(inner);
            }
            BirType::Result { ok, err } => {
                self.record_type_uses(ok);
                self.record_type_uses(err);
            }
            BirType::Tuple(elems) => {
                for e in elems {
                    self.record_type_uses(e);
                }
            }
            BirType::Struct { type_args, .. } | BirType::Enum { type_args, .. } => {
                for a in type_args {
                    self.record_type_uses(a);
                }
            }
            BirType::FnPtr { params, ret } => {
                for p in params {
                    self.record_type_uses(p);
                }
                self.record_type_uses(ret);
            }
            _ => {}
        }
    }

    /// Returns the LLVM IR type string for `ty` in value/field/alloca position.
    ///
    /// Note: `BirType::Unit` lowers to `{}` in value position (use [`Self::llvm_ret_type`]
    /// for function return types where `Unit` becomes `void`).
    pub fn llvm_value_type(&self, ty: &BirType) -> String {
        match ty {
            BirType::Unit | BirType::Never => "{}".to_owned(),
            BirType::Bool => "i1".to_owned(),
            BirType::I8 | BirType::U8 => "i8".to_owned(),
            BirType::I16 | BirType::U16 => "i16".to_owned(),
            BirType::I32 | BirType::U32 | BirType::Char => "i32".to_owned(),
            BirType::I64 | BirType::U64 | BirType::Isize | BirType::Usize => "i64".to_owned(),
            BirType::F32 => "float".to_owned(),
            BirType::F64 => "double".to_owned(),
            BirType::Str => "ptr".to_owned(),
            BirType::Option(inner) => {
                format!("{{ i1, {} }}", self.llvm_value_type(inner))
            }
            BirType::Result { ok, err } => {
                format!(
                    "{{ i1, {}, {} }}",
                    self.llvm_value_type(ok),
                    self.llvm_value_type(err)
                )
            }
            BirType::Tuple(elems) => {
                if elems.is_empty() {
                    "{}".to_owned()
                } else {
                    let parts: Vec<String> =
                        elems.iter().map(|e| self.llvm_value_type(e)).collect();
                    format!("{{ {} }}", parts.join(", "))
                }
            }
            BirType::List(_) => "%struct.BagList".to_owned(),
            BirType::Dict { .. } => "%struct.BagDict".to_owned(),
            BirType::Struct { name, .. } => struct_llvm_name(name),
            BirType::Enum { name, .. } => enum_llvm_name(name),
            BirType::TypeParam { .. } => "i64".to_owned(),
            BirType::FnPtr { .. }
            | BirType::Future(_)
            | BirType::SmartPtr { .. }
            | BirType::Ref { .. }
            | BirType::Named { .. }
            | BirType::Opaque(_) => "ptr".to_owned(),
        }
    }

    /// Returns the LLVM IR type string for a function return type.
    pub fn llvm_ret_type(&self, ty: &BirType) -> String {
        match ty {
            BirType::Unit | BirType::Never => "void".to_owned(),
            other => self.llvm_value_type(other),
        }
    }

    /// Returns `true` if `ty` is a signed integer type.
    pub fn is_signed_int(ty: &BirType) -> bool {
        matches!(
            ty,
            BirType::I8 | BirType::I16 | BirType::I32 | BirType::I64 | BirType::Isize
        )
    }

    /// Returns `true` if `ty` is an unsigned integer type (or `char`).
    pub fn is_unsigned_int(ty: &BirType) -> bool {
        matches!(
            ty,
            BirType::U8
                | BirType::U16
                | BirType::U32
                | BirType::U64
                | BirType::Usize
                | BirType::Char
        )
    }

    /// Returns `true` if `ty` is a floating-point type.
    pub fn is_float(ty: &BirType) -> bool {
        matches!(ty, BirType::F32 | BirType::F64)
    }

    /// Returns the integer bit width of `ty`, if it is an integer/bool/char type.
    pub fn int_bit_width(ty: &BirType) -> Option<u32> {
        match ty {
            BirType::Bool => Some(1),
            BirType::I8 | BirType::U8 => Some(8),
            BirType::I16 | BirType::U16 => Some(16),
            BirType::I32 | BirType::U32 | BirType::Char => Some(32),
            BirType::I64 | BirType::U64 | BirType::Isize | BirType::Usize => Some(64),
            BirType::TypeParam { .. } => Some(64),
            _ => None,
        }
    }

    /// Computes approximate byte size of `ty` on a 64-bit target (for `@malloc` and enum payloads).
    pub fn type_size(&self, module: &BirModule, ty: &BirType) -> usize {
        self.type_size_inner(module, ty, 0)
    }

    /// Computes alignment in bytes of `ty` on a 64-bit target.
    pub fn type_align(&self, module: &BirModule, ty: &BirType) -> usize {
        self.type_align_inner(module, ty, 0)
    }

    fn type_size_inner(&self, module: &BirModule, ty: &BirType, depth: usize) -> usize {
        if depth > 16 {
            return 8;
        }
        match ty {
            BirType::Unit | BirType::Never => 0,
            BirType::Bool | BirType::I8 | BirType::U8 => 1,
            BirType::I16 | BirType::U16 => 2,
            BirType::I32 | BirType::U32 | BirType::F32 | BirType::Char => 4,
            BirType::I64
            | BirType::U64
            | BirType::Isize
            | BirType::Usize
            | BirType::F64
            | BirType::Str
            | BirType::TypeParam { .. }
            | BirType::FnPtr { .. }
            | BirType::Future(_)
            | BirType::SmartPtr { .. }
            | BirType::Ref { .. }
            | BirType::Named { .. }
            | BirType::Opaque(_) => 8,
            BirType::List(_) | BirType::Dict { .. } => 24,
            BirType::Option(inner) => self.aggregate_size(
                module,
                [&BirType::Bool, inner.as_ref()].into_iter(),
                depth + 1,
            ),
            BirType::Result { ok, err } => self.aggregate_size(
                module,
                [&BirType::Bool, ok.as_ref(), err.as_ref()].into_iter(),
                depth + 1,
            ),
            BirType::Tuple(elems) => self.aggregate_size(module, elems.iter(), depth + 1),
            BirType::Struct { id, .. } => {
                if let Some(&idx) = self.struct_by_id.get(id) {
                    let s = &module.structs[idx];
                    self.aggregate_size(module, s.fields.iter().map(|f| &f.ty), depth + 1)
                } else {
                    8
                }
            }
            BirType::Enum { id, .. } => {
                if let Some(layout) = self.enum_layouts.get(id) {
                    if layout.has_payload {
                        align_up(4 + layout.payload_size, 8)
                    } else {
                        4
                    }
                } else {
                    16
                }
            }
        }
    }

    fn type_align_inner(&self, module: &BirModule, ty: &BirType, depth: usize) -> usize {
        if depth > 16 {
            return 8;
        }
        match ty {
            BirType::Unit | BirType::Never | BirType::Bool | BirType::I8 | BirType::U8 => 1,
            BirType::I16 | BirType::U16 => 2,
            BirType::I32 | BirType::U32 | BirType::F32 | BirType::Char => 4,
            BirType::I64
            | BirType::U64
            | BirType::Isize
            | BirType::Usize
            | BirType::F64
            | BirType::Str
            | BirType::List(_)
            | BirType::Dict { .. }
            | BirType::TypeParam { .. }
            | BirType::FnPtr { .. }
            | BirType::Future(_)
            | BirType::SmartPtr { .. }
            | BirType::Ref { .. }
            | BirType::Named { .. }
            | BirType::Opaque(_) => 8,
            BirType::Option(inner) => self.type_align_inner(module, inner, depth + 1).max(1),
            BirType::Result { ok, err } => self
                .type_align_inner(module, ok, depth + 1)
                .max(self.type_align_inner(module, err, depth + 1))
                .max(1),
            BirType::Tuple(elems) => elems
                .iter()
                .map(|e| self.type_align_inner(module, e, depth + 1))
                .max()
                .unwrap_or(1),
            BirType::Struct { id, .. } => {
                if let Some(&idx) = self.struct_by_id.get(id) {
                    module.structs[idx]
                        .fields
                        .iter()
                        .map(|f| self.type_align_inner(module, &f.ty, depth + 1))
                        .max()
                        .unwrap_or(1)
                } else {
                    8
                }
            }
            BirType::Enum { id, .. } => {
                if let Some(layout) = self.enum_layouts.get(id) {
                    if layout.has_payload {
                        8
                    } else {
                        4
                    }
                } else {
                    8
                }
            }
        }
    }

    fn aggregate_size<'a>(
        &self,
        module: &BirModule,
        fields: impl Iterator<Item = &'a BirType>,
        depth: usize,
    ) -> usize {
        let mut offset = 0usize;
        let mut max_align = 1usize;
        for fty in fields {
            let align = self.type_align_inner(module, fty, depth + 1).max(1);
            let size = self.type_size_inner(module, fty, depth + 1);
            offset = align_up(offset, align);
            offset += size;
            if align > max_align {
                max_align = align;
            }
        }
        align_up(offset, max_align)
    }

    /// Emits all `%struct.*`, `%enum.*`, and helper collection type definitions into `out`.
    pub fn emit_type_definitions(&self, module: &BirModule, out: &mut String) {
        let mut emitted_any = false;

        if self.needs_list_type {
            out.push_str("%struct.BagList = type { ptr, i64, i64 }\n");
            emitted_any = true;
        }
        if self.needs_dict_type {
            out.push_str("%struct.BagDict = type { ptr, i64, i64 }\n");
            emitted_any = true;
        }

        for s in &module.structs {
            emit_struct_type(self, s, out);
            emitted_any = true;
        }

        for e in &module.enums {
            emit_enum_types(self, e, out);
            emitted_any = true;
        }

        if emitted_any {
            out.push('\n');
        }
    }

    /// Looks up a struct definition by id or name.
    pub fn find_struct<'a>(
        &self,
        module: &'a BirModule,
        id: Option<StructId>,
        name: Option<&str>,
    ) -> Option<&'a BirStruct> {
        if let Some(sid) = id {
            if let Some(&idx) = self.struct_by_id.get(&sid) {
                return module.structs.get(idx);
            }
        }
        if let Some(nm) = name {
            if let Some(&idx) = self.struct_by_name.get(nm) {
                return module.structs.get(idx);
            }
        }
        None
    }

    /// Looks up an enum definition by id or name.
    pub fn find_enum<'a>(
        &self,
        module: &'a BirModule,
        id: Option<EnumId>,
        name: Option<&str>,
    ) -> Option<&'a BirEnum> {
        if let Some(eid) = id {
            if let Some(&idx) = self.enum_by_id.get(&eid) {
                return module.enums.get(idx);
            }
        }
        if let Some(nm) = name {
            if let Some(&idx) = self.enum_by_name.get(nm) {
                return module.enums.get(idx);
            }
        }
        None
    }
}

fn emit_struct_type(ctx: &TypeContext, s: &BirStruct, out: &mut String) {
    let fields: Vec<String> = s
        .fields
        .iter()
        .map(|f| ctx.llvm_value_type(&f.ty))
        .collect();
    let _ = writeln!(
        out,
        "{} = type {{ {} }}",
        struct_llvm_name(&s.name),
        fields.join(", ")
    );
}

fn emit_enum_types(ctx: &TypeContext, e: &BirEnum, out: &mut String) {
    let layout = ctx.enum_layouts.get(&e.id);
    match layout {
        Some(l) if l.has_payload => {
            let _ = writeln!(
                out,
                "{} = type {{ i32, [{} x i8] }}",
                enum_llvm_name(&e.name),
                l.payload_size
            );
            for v in &e.variants {
                if !v.fields.is_empty() {
                    let vfields: Vec<String> = v
                        .fields
                        .iter()
                        .map(|f| ctx.llvm_value_type(&f.ty))
                        .collect();
                    let _ = writeln!(
                        out,
                        "{} = type {{ {} }}",
                        enum_variant_llvm_name(&e.name, &v.name),
                        vfields.join(", ")
                    );
                }
            }
        }
        _ => {
            let _ = writeln!(out, "{} = type {{ i32 }}", enum_llvm_name(&e.name));
        }
    }
}

#[inline]
const fn align_up(offset: usize, align: usize) -> usize {
    if align <= 1 {
        offset
    } else {
        (offset + align - 1) & !(align - 1)
    }
}

/// Formats an IEEE-754 float constant cleanly for LLVM IR (`double` or `float`).
pub fn format_llvm_float(value: f64, is_f32: bool) -> String {
    let normalized = if is_f32 { (value as f32) as f64 } else { value };
    if normalized.is_finite()
        && normalized.fract() == 0.0
        && normalized.abs() < 1e12
        && !(normalized == 0.0 && normalized.is_sign_negative())
    {
        format!("{normalized:.1}")
    } else {
        format!("0x{:016X}", normalized.to_bits())
    }
}

/// Escapes a byte string into LLVM `c"...\00"` syntax and returns `(escaped, byte_len_with_nul)`.
pub fn format_llvm_cstring(s: &str) -> (String, usize) {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 8);
    for &b in bytes {
        if (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out.push_str("\\00");
    (out, bytes.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_triples_and_datalayouts_cover_linux_windows_and_macos() {
        let host = default_target_triple();
        assert!(!host.is_empty());
        assert!(!datalayout_for_triple(host).is_empty());

        assert!(datalayout_for_triple("x86_64-unknown-linux-gnu").starts_with("e-m:e-p270:32:32"));
        assert!(datalayout_for_triple("aarch64-unknown-linux-gnu").starts_with("e-m:e-i8:8:32"));
        assert!(datalayout_for_triple("x86_64-unknown-linux-musl").starts_with("e-m:e-p270:32:32"));
        assert!(datalayout_for_triple("aarch64-unknown-linux-musl").starts_with("e-m:e-i8:8:32"));
        assert!(datalayout_for_triple("x86_64-pc-windows-msvc").starts_with("e-m:w-p270:32:32"));
        assert!(datalayout_for_triple("aarch64-pc-windows-msvc").starts_with("e-m:w-p:64:64"));
        assert!(datalayout_for_triple("aarch64-apple-darwin").starts_with("e-m:o-i64:64"));
        assert!(datalayout_for_triple("x86_64-apple-darwin").starts_with("e-m:o-p270:32:32"));
    }
}
