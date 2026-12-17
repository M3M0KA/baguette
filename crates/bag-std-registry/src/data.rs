//! Runtime implementation of `std.data`: domain registry: `std.json`, `std.csv`, `std.toml`.

use bag_bir::{BirType, BorrowMode};

use crate::{ty_named, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec, StdTypeSpec};

/// Returns domain module specifications owned by `data` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![register_json(), register_csv(), register_toml()]
}

fn register_json() -> StdModuleSpec {
    let json_val = ty_named("JsonValue", vec![]);
    let json_err = ty_named("JsonError", vec![]);

    let mut json_type = StdTypeSpec::new("JsonValue", "bag_std::data::JsonValue");
    json_type.static_methods = vec![
        StdMethodSpec {
            name: "null".to_owned(),
            rust_name: "null".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "bool".to_owned(),
            rust_name: "bool".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("b", BirType::Bool)],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "int".to_owned(),
            rust_name: "int".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("n", BirType::I64)],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "float".to_owned(),
            rust_name: "float".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("f", BirType::F64)],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "str".to_owned(),
            rust_name: "str".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("s", BirType::Str)],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "array".to_owned(),
            rust_name: "array".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned(
                "items",
                BirType::list(json_val.clone()),
            )],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "object".to_owned(),
            rust_name: "object".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned(
                "entries",
                BirType::dict(BirType::Str, json_val.clone()),
            )],
            ret_ty: json_val.clone(),
            err_ty: None,
        },
    ];

    json_type.methods = vec![
        StdMethodSpec {
            name: "is_null".to_owned(),
            rust_name: "is_null".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Bool,
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_bool".to_owned(),
            rust_name: "as_bool".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::Bool),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_int".to_owned(),
            rust_name: "as_int".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::I64),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_f64".to_owned(),
            rust_name: "as_f64".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::F64),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_str".to_owned(),
            rust_name: "as_str".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "get".to_owned(),
            rust_name: "get".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("key", BirType::Str)],
            ret_ty: BirType::option(json_val.clone()),
            err_ty: None,
        },
        StdMethodSpec {
            name: "get_index".to_owned(),
            rust_name: "get_index".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("idx", BirType::I32)],
            ret_ty: BirType::option(json_val.clone()),
            err_ty: None,
        },
        StdMethodSpec {
            name: "len".to_owned(),
            rust_name: "len".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "keys".to_owned(),
            rust_name: "keys".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::list(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "to_string".to_owned(),
            rust_name: "to_compact_string".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: None,
        },
        StdMethodSpec {
            name: "to_pretty_string".to_owned(),
            rust_name: "to_pretty_string".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: None,
        },
    ];

    StdModuleSpec {
        name: "json".to_owned(),
        rust_module: "bag_std::data".to_owned(),
        types: vec![json_type],
        functions: vec![
            StdFnSpec {
                name: "parse".to_owned(),
                rust_path: "bag_std::data::json_parse".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("s", BirType::Str)],
                ret_ty: json_val.clone(),
                err_ty: Some(json_err),
            },
            StdFnSpec {
                name: "stringify".to_owned(),
                rust_path: "bag_std::data::json_stringify".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("v", json_val.clone())],
                ret_ty: BirType::Str,
                err_ty: None,
            },
            StdFnSpec {
                name: "stringify_pretty".to_owned(),
                rust_path: "bag_std::data::json_stringify_pretty".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("v", json_val)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}

fn register_csv() -> StdModuleSpec {
    let csv_err = ty_named("CsvError", vec![]);
    let rows_ty = BirType::list(BirType::list(BirType::Str));
    let header_rows_ty = BirType::list(BirType::dict(BirType::Str, BirType::Str));

    StdModuleSpec {
        name: "csv".to_owned(),
        rust_module: "bag_std::data".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "parse".to_owned(),
                rust_path: "bag_std::data::csv_parse".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("text", BirType::Str)],
                ret_ty: rows_ty.clone(),
                err_ty: Some(csv_err.clone()),
            },
            StdFnSpec {
                name: "parse_with_header".to_owned(),
                rust_path: "bag_std::data::csv_parse_with_header".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("text", BirType::Str)],
                ret_ty: header_rows_ty,
                err_ty: Some(csv_err),
            },
            StdFnSpec {
                name: "stringify".to_owned(),
                rust_path: "bag_std::data::csv_stringify".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("rows", rows_ty)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}

fn register_toml() -> StdModuleSpec {
    let toml_val = ty_named("TomlValue", vec![]);
    let toml_err = ty_named("TomlError", vec![]);

    let mut toml_type = StdTypeSpec::new("TomlValue", "bag_std::data::TomlValue");
    toml_type.methods = vec![
        StdMethodSpec {
            name: "get".to_owned(),
            rust_name: "get".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("key", BirType::Str)],
            ret_ty: BirType::option(toml_val.clone()),
            err_ty: None,
        },
        StdMethodSpec {
            name: "get_path".to_owned(),
            rust_name: "get_path".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("dotted", BirType::Str)],
            ret_ty: BirType::option(toml_val.clone()),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_str".to_owned(),
            rust_name: "as_str".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_int".to_owned(),
            rust_name: "as_int".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::I64),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_f64".to_owned(),
            rust_name: "as_f64".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::F64),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_bool".to_owned(),
            rust_name: "as_bool".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::Bool),
            err_ty: None,
        },
        StdMethodSpec {
            name: "as_array".to_owned(),
            rust_name: "as_array".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::option(BirType::list(toml_val.clone())),
            err_ty: None,
        },
        StdMethodSpec {
            name: "keys".to_owned(),
            rust_name: "keys".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::list(BirType::Str),
            err_ty: None,
        },
    ];

    StdModuleSpec {
        name: "toml".to_owned(),
        rust_module: "bag_std::data".to_owned(),
        types: vec![toml_type],
        functions: vec![StdFnSpec {
            name: "parse".to_owned(),
            rust_path: "bag_std::data::toml_parse".to_owned(),
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("text", BirType::Str)],
            ret_ty: toml_val,
            err_ty: Some(toml_err),
        }],
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::StdRegistry;

    #[test]
    fn registers_json_csv_and_toml_modules() {
        let reg = StdRegistry::global();

        assert!(reg.find_fn("json", "parse").is_some());
        assert!(reg.find_fn("json", "stringify").is_some());
        assert!(reg.find_fn("json", "stringify_pretty").is_some());
        assert!(reg.find_type("JsonValue").is_some());
        for sm in ["null", "bool", "int", "float", "str", "array", "object"] {
            assert!(reg.find_static_method("JsonValue", sm).is_some(), "{sm}");
        }
        for m in [
            "is_null",
            "as_bool",
            "as_int",
            "as_f64",
            "as_str",
            "get",
            "get_index",
            "len",
            "keys",
            "to_string",
            "to_pretty_string",
        ] {
            assert!(reg.find_method("JsonValue", m).is_some(), "{m}");
        }

        assert!(reg.find_fn("csv", "parse").is_some());
        assert!(reg.find_fn("csv", "parse_with_header").is_some());
        assert!(reg.find_fn("csv", "stringify").is_some());

        assert!(reg.find_fn("toml", "parse").is_some());
        assert!(reg.find_type("TomlValue").is_some());
        for m in [
            "get", "get_path", "as_str", "as_int", "as_f64", "as_bool", "as_array", "keys",
        ] {
            assert!(reg.find_method("TomlValue", m).is_some(), "{m}");
        }
    }
}
