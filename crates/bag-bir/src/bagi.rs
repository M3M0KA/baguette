//! `.bagi` public module interface model for inferred `pub` signatures and `bag explain`.

use std::fmt;

use crate::ir::BirModule;
use crate::pretty::{format_generics, format_type};
use crate::types::{BirType, BorrowMode, GenericParam, TraitBound};

/// Public API interface extracted from a typed/ownership-analyzed [`BirModule`].
///
/// Emitted to `<module>.bagi` so changes to inferred `pub` signatures are visible in version
/// control and caught as API changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiInterface {
    pub module_name: String,
    pub structs: Vec<BagiStruct>,
    pub enums: Vec<BagiEnum>,
    pub protocols: Vec<BagiProtocol>,
    pub functions: Vec<BagiFn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiStruct {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<(String, BirType, bool)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiEnum {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<(String, Vec<(String, BirType)>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiProtocol {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub super_traits: Vec<TraitBound>,
    pub methods: Vec<BagiFn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiFn {
    pub name: String,
    pub is_async: bool,
    pub generics: Vec<GenericParam>,
    pub params: Vec<(String, BorrowMode, BirType, bool)>,
    pub ret_ty: BirType,
    pub err_ty: Option<BirType>,
}

impl BagiInterface {
    /// Extracts all `pub` declarations and their inferred signatures from `module`.
    pub fn from_module(module: &BirModule) -> Self {
        let structs = module
            .structs
            .iter()
            .filter(|s| s.is_pub)
            .map(|s| BagiStruct {
                name: s.name.clone(),
                generics: s.generics.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone(), f.is_pub))
                    .collect(),
            })
            .collect();

        let enums = module
            .enums
            .iter()
            .filter(|e| e.is_pub)
            .map(|e| BagiEnum {
                name: e.name.clone(),
                generics: e.generics.clone(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| {
                        (
                            v.name.clone(),
                            v.fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect(),
                        )
                    })
                    .collect(),
            })
            .collect();

        let protocols = module
            .protocols
            .iter()
            .filter(|p| p.is_pub)
            .map(|p| BagiProtocol {
                name: p.name.clone(),
                generics: p.generics.clone(),
                super_traits: p.super_traits.clone(),
                methods: p
                    .methods
                    .iter()
                    .map(|m| BagiFn {
                        name: m.name.clone(),
                        is_async: false,
                        generics: m.generics.clone(),
                        params: m
                            .params
                            .iter()
                            .map(|param| {
                                (
                                    param.name.clone(),
                                    param.borrow,
                                    param.ty.clone(),
                                    param.is_self,
                                )
                            })
                            .collect(),
                        ret_ty: m.ret_ty.clone(),
                        err_ty: m.err_ty.clone(),
                    })
                    .collect(),
            })
            .collect();

        let functions = module
            .functions
            .iter()
            .filter(|f| f.is_pub)
            .map(|f| BagiFn {
                name: f.name.clone(),
                is_async: f.is_async,
                generics: f.generics.clone(),
                params: f
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.borrow, p.ty.clone(), p.is_self))
                    .collect(),
                ret_ty: f.ret_ty.clone(),
                err_ty: f.err_ty.clone(),
            })
            .collect();

        Self {
            module_name: module.name.clone(),
            structs,
            enums,
            protocols,
            functions,
        }
    }
}

fn fmt_bagi_fn(f: &mut fmt::Formatter<'_>, func: &BagiFn, prefix: &str) -> fmt::Result {
    let async_kw = if func.is_async { "async " } else { "" };
    write!(f, "{prefix}{async_kw}def {}", func.name)?;
    if !func.generics.is_empty() {
        write!(f, "[{}]", format_generics(&func.generics))?;
    }
    write!(f, "(")?;
    for (i, (name, mode, ty, is_self)) in func.params.iter().enumerate() {
        if i > 0 {
            write!(f, ", ")?;
        }
        if *is_self {
            write!(f, "{}self", mode.as_prefix())?;
        } else {
            write!(f, "{name}: {}{}", mode.as_prefix(), format_type(ty))?;
        }
    }
    write!(f, ") -> {}", format_type(&func.ret_ty))?;
    if let Some(err) = &func.err_ty {
        write!(f, " raises {}", format_type(err))?;
    }
    Ok(())
}

impl fmt::Display for BagiFn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_bagi_fn(f, self, "pub ")
    }
}

impl fmt::Display for BagiInterface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "# bag interface v0.1 — module {}", self.module_name)?;
        for s in &self.structs {
            write!(f, "pub struct {}", s.name)?;
            if !s.generics.is_empty() {
                write!(f, "[{}]", format_generics(&s.generics))?;
            }
            writeln!(f, ":")?;
            for (fname, fty, is_pub) in &s.fields {
                let vis = if *is_pub { "pub " } else { "" };
                writeln!(f, "    {vis}{fname}: {}", format_type(fty))?;
            }
        }
        for e in &self.enums {
            write!(f, "pub enum {}", e.name)?;
            if !e.generics.is_empty() {
                write!(f, "[{}]", format_generics(&e.generics))?;
            }
            writeln!(f, ":")?;
            for (vname, fields) in &e.variants {
                if fields.is_empty() {
                    writeln!(f, "    {vname}")?;
                } else {
                    write!(f, "    {vname}(")?;
                    for (i, (fname, fty)) in fields.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{fname}: {}", format_type(fty))?;
                    }
                    writeln!(f, ")")?;
                }
            }
        }
        for p in &self.protocols {
            write!(f, "pub protocol {}", p.name)?;
            if !p.generics.is_empty() {
                write!(f, "[{}]", format_generics(&p.generics))?;
            }
            writeln!(f, ":")?;
            for m in &p.methods {
                fmt_bagi_fn(f, m, "    ")?;
                writeln!(f)?;
            }
        }
        for func in &self.functions {
            fmt_bagi_fn(f, func, "pub ")?;
            writeln!(f)?;
        }
        Ok(())
    }
}
