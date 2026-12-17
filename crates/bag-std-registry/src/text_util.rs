//! Runtime implementation of `std.text_util`: domain registry: `std.regex`, `std.rand`, `std.hash`,
//! `std.encoding`, `std.cli`, `std.log`.

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_named, ty_param, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec, StdTypeSpec,
};

/// Returns domain module specifications owned by `text_util` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![
        register_regex(),
        register_rand(),
        register_hash(),
        register_encoding(),
        register_cli(),
        register_log(),
    ]
}

fn register_regex() -> StdModuleSpec {
    let regex_ty = ty_named("Regex", vec![]);
    let regex_err = ty_named("RegexError", vec![]);
    let mut spec = StdTypeSpec::new("Regex", "bag_std::text_util::regex::Regex");
    spec.static_methods = vec![StdMethodSpec {
        name: "compile".to_owned(),
        rust_name: "compile".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("pattern", BirType::Str)],
        ret_ty: regex_ty,
        err_ty: Some(regex_err),
    }];
    spec.methods = vec![
        StdMethodSpec {
            name: "is_match".to_owned(),
            rust_name: "is_match".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("text", BirType::Str)],
            ret_ty: BirType::Bool,
            err_ty: None,
        },
        StdMethodSpec {
            name: "find".to_owned(),
            rust_name: "find".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("text", BirType::Str)],
            ret_ty: BirType::option(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "find_all".to_owned(),
            rust_name: "find_all".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("text", BirType::Str)],
            ret_ty: BirType::list(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "replace_all".to_owned(),
            rust_name: "replace_all".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("text", BirType::Str),
                StdParamSpec::shared("replacement", BirType::Str),
            ],
            ret_ty: BirType::Str,
            err_ty: None,
        },
        StdMethodSpec {
            name: "split".to_owned(),
            rust_name: "split".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("text", BirType::Str)],
            ret_ty: BirType::list(BirType::Str),
            err_ty: None,
        },
    ];

    StdModuleSpec {
        name: "regex".to_owned(),
        rust_module: "bag_std::text_util::regex".to_owned(),
        types: vec![spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

fn register_rand() -> StdModuleSpec {
    let rng_ty = ty_named("Rng", vec![]);
    let t = ty_param(0, "T");

    let mut rng_spec = StdTypeSpec::new("Rng", "bag_std::text_util::rand::Rng");
    rng_spec.static_methods = vec![
        StdMethodSpec {
            name: "seeded".to_owned(),
            rust_name: "seeded".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("seed", BirType::I64)],
            ret_ty: rng_ty.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "new".to_owned(),
            rust_name: "new".to_owned(),
            receiver_mode: BorrowMode::Owned,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: rng_ty,
            err_ty: None,
        },
    ];
    rng_spec.methods = vec![
        StdMethodSpec {
            name: "next_int".to_owned(),
            rust_name: "next_int".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "range".to_owned(),
            rust_name: "range".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::owned("lo", BirType::I32),
                StdParamSpec::owned("hi", BirType::I32),
            ],
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "next_f64".to_owned(),
            rust_name: "next_f64".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::F64,
            err_ty: None,
        },
        StdMethodSpec {
            name: "next_bool".to_owned(),
            rust_name: "next_bool".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Bool,
            err_ty: None,
        },
    ];

    StdModuleSpec {
        name: "rand".to_owned(),
        rust_module: "bag_std::text_util::rand".to_owned(),
        types: vec![rng_spec],
        functions: vec![
            StdFnSpec {
                name: "randint".to_owned(),
                rust_path: "bag_std::text_util::rand::randint".to_owned(),
                type_params: Vec::new(),
                params: vec![
                    StdParamSpec::owned("lo", BirType::I32),
                    StdParamSpec::owned("hi", BirType::I32),
                ],
                ret_ty: BirType::I32,
                err_ty: None,
            },
            StdFnSpec {
                name: "random".to_owned(),
                rust_path: "bag_std::text_util::rand::random".to_owned(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret_ty: BirType::F64,
                err_ty: None,
            },
            StdFnSpec {
                name: "shuffle".to_owned(),
                rust_path: "bag_std::text_util::rand::shuffle".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![StdParamSpec::shared("items", BirType::list(t.clone()))],
                ret_ty: BirType::list(t.clone()),
                err_ty: None,
            },
            StdFnSpec {
                name: "choice".to_owned(),
                rust_path: "bag_std::text_util::rand::choice".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![StdParamSpec::shared("items", BirType::list(t.clone()))],
                ret_ty: BirType::option(t),
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}

fn register_hash() -> StdModuleSpec {
    StdModuleSpec {
        name: "hash".to_owned(),
        rust_module: "bag_std::text_util::hash".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "sha256".to_owned(),
                rust_path: "bag_std::text_util::hash::sha256".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("data", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
            StdFnSpec {
                name: "fnv1a".to_owned(),
                rust_path: "bag_std::text_util::hash::fnv1a".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("data", BirType::Str)],
                ret_ty: BirType::I64,
                err_ty: None,
            },
            StdFnSpec {
                name: "uuid_v4".to_owned(),
                rust_path: "bag_std::text_util::hash::uuid_v4".to_owned(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret_ty: BirType::Str,
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}

fn register_encoding() -> StdModuleSpec {
    let parse_err = ty_named("ParseError", vec![]);
    StdModuleSpec {
        name: "encoding".to_owned(),
        rust_module: "bag_std::text_util::encoding".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "hex_encode".to_owned(),
                rust_path: "bag_std::text_util::encoding::hex_encode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("data", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
            StdFnSpec {
                name: "hex_decode".to_owned(),
                rust_path: "bag_std::text_util::encoding::hex_decode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("hex", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: Some(parse_err.clone()),
            },
            StdFnSpec {
                name: "base64_encode".to_owned(),
                rust_path: "bag_std::text_util::encoding::base64_encode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("data", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
            StdFnSpec {
                name: "base64_decode".to_owned(),
                rust_path: "bag_std::text_util::encoding::base64_decode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("b64", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: Some(parse_err.clone()),
            },
            StdFnSpec {
                name: "url_encode".to_owned(),
                rust_path: "bag_std::text_util::encoding::url_encode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("s", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: None,
            },
            StdFnSpec {
                name: "url_decode".to_owned(),
                rust_path: "bag_std::text_util::encoding::url_decode".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("s", BirType::Str)],
                ret_ty: BirType::Str,
                err_ty: Some(parse_err),
            },
        ],
        consts: Vec::new(),
    }
}

fn register_cli() -> StdModuleSpec {
    let parser_ty = ty_named("ArgParser", vec![]);
    let parsed_ty = ty_named("ParsedArgs", vec![]);
    let parse_err = ty_named("ParseError", vec![]);

    let mut parser_spec = StdTypeSpec::new("ArgParser", "bag_std::text_util::cli::ArgParser");
    parser_spec.static_methods = vec![StdMethodSpec {
        name: "new".to_owned(),
        rust_name: "new".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("name", BirType::Str)],
        ret_ty: parser_ty,
        err_ty: None,
    }];
    parser_spec.methods = vec![
        StdMethodSpec {
            name: "flag".to_owned(),
            rust_name: "flag".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::shared("short", BirType::Str),
                StdParamSpec::shared("help", BirType::Str),
            ],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
        StdMethodSpec {
            name: "option".to_owned(),
            rust_name: "option".to_owned(),
            receiver_mode: BorrowMode::MutRef,
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::shared("short", BirType::Str),
                StdParamSpec::shared("default_val", BirType::Str),
                StdParamSpec::shared("help", BirType::Str),
            ],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
        StdMethodSpec {
            name: "parse".to_owned(),
            rust_name: "parse".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("args", BirType::list(BirType::Str))],
            ret_ty: parsed_ty,
            err_ty: Some(parse_err),
        },
    ];

    let mut parsed_spec = StdTypeSpec::new("ParsedArgs", "bag_std::text_util::cli::ParsedArgs");
    parsed_spec.methods = vec![
        StdMethodSpec {
            name: "has".to_owned(),
            rust_name: "has".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("name", BirType::Str)],
            ret_ty: BirType::Bool,
            err_ty: None,
        },
        StdMethodSpec {
            name: "get".to_owned(),
            rust_name: "get".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("name", BirType::Str)],
            ret_ty: BirType::option(BirType::Str),
            err_ty: None,
        },
        StdMethodSpec {
            name: "positional".to_owned(),
            rust_name: "positional".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::list(BirType::Str),
            err_ty: None,
        },
    ];

    StdModuleSpec {
        name: "cli".to_owned(),
        rust_module: "bag_std::text_util::cli".to_owned(),
        types: vec![parser_spec, parsed_spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

fn register_log() -> StdModuleSpec {
    StdModuleSpec {
        name: "log".to_owned(),
        rust_module: "bag_std::text_util::log".to_owned(),
        types: Vec::new(),
        functions: vec![
            StdFnSpec {
                name: "set_level".to_owned(),
                rust_path: "bag_std::text_util::log::set_level".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("level", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: None,
            },
            StdFnSpec {
                name: "debug".to_owned(),
                rust_path: "bag_std::text_util::log::debug".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("msg", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: None,
            },
            StdFnSpec {
                name: "info".to_owned(),
                rust_path: "bag_std::text_util::log::info".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("msg", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: None,
            },
            StdFnSpec {
                name: "warn".to_owned(),
                rust_path: "bag_std::text_util::log::warn".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("msg", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: None,
            },
            StdFnSpec {
                name: "error".to_owned(),
                rust_path: "bag_std::text_util::log::error".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::shared("msg", BirType::Str)],
                ret_ty: BirType::Unit,
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}
