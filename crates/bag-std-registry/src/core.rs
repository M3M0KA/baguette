//! Core built-in standard library registrations (`std.math`, `std.fs`, `std.errors`).

use bag_bir::BirType;

use crate::{
    error_type_spec, ty_named, ty_param, StdConstSpec, StdFnSpec, StdModuleSpec, StdParamSpec,
};

/// Registers the core built-in modules shipped in Phase M6-0.
pub fn register() -> Vec<StdModuleSpec> {
    vec![
        register_errors(),
        register_math(),
        register_fs(),
    ]
}

fn register_errors() -> StdModuleSpec {
    let error_names = [
        "IoError",
        "ParseError",
        "JsonError",
        "NetError",
        "RegexError",
        "HttpError",
        "ProcessError",
        "CsvError",
        "TomlError",
    ];
    StdModuleSpec {
        name: "errors".to_owned(),
        rust_module: "bag_std::errors".to_owned(),
        types: error_names.into_iter().map(error_type_spec).collect(),
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

fn register_math() -> StdModuleSpec {
    let t = ty_param(0, "T");
    StdModuleSpec {
        name: "math".to_owned(),
        rust_module: "bag_std::prelude::math".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "min".to_owned(),
                rust_path: "bag_std::prelude::math::min".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![
                    StdParamSpec::owned("a", t.clone()),
                    StdParamSpec::owned("b", t.clone()),
                ],
                ret_ty: t.clone(),
                err_ty: None,
            },
            StdFnSpec {
                name: "max".to_owned(),
                rust_path: "bag_std::prelude::math::max".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![
                    StdParamSpec::owned("a", t.clone()),
                    StdParamSpec::owned("b", t.clone()),
                ],
                ret_ty: t,
                err_ty: None,
            },
            StdFnSpec {
                name: "abs".to_owned(),
                rust_path: "bag_std::prelude::math::abs".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::owned("x", BirType::I32)],
                ret_ty: BirType::I32,
                err_ty: None,
            },
            StdFnSpec {
                name: "sqrt".to_owned(),
                rust_path: "bag_std::prelude::math::sqrt".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::owned("x", BirType::F64)],
                ret_ty: BirType::F64,
                err_ty: None,
            },
        ],
        consts: vec![
            StdConstSpec {
                name: "PI".to_owned(),
                rust_path: "bag_std::prelude::math::PI".to_owned(),
                ty: BirType::F64,
            },
            StdConstSpec {
                name: "E".to_owned(),
                rust_path: "bag_std::prelude::math::E".to_owned(),
                ty: BirType::F64,
            },
        ],
    }
}

fn register_fs() -> StdModuleSpec {
    let io_err = ty_named("IoError", vec![]);
    StdModuleSpec {
        name: "fs".to_owned(),
        rust_module: "bag_std::fs".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "read".to_owned(),
                rust_path: "bag_std::fs::read".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("path", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: Some(io_err.clone()),
            },
            StdFnSpec {
                name: "write".to_owned(),
                rust_path: "bag_std::fs::write".to_owned(),
                type_params: Vec::new(),
                params: vec![
                    StdParamSpec::shared("path", BirType::Str),
                    StdParamSpec::shared("contents", BirType::Str),
                ],
                ret_ty: BirType::Unit,
                err_ty: Some(io_err),
            },
            StdFnSpec {
                name: "exists".to_owned(),
                rust_path: "bag_std::fs::exists".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("path", BirType::Str)],
                ret_ty: BirType::Bool,
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}
