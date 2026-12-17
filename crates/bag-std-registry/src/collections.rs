//! Runtime implementation of `std.collections`: domain registry: `std.collections` (`Set[T]`, `Deque[T]`,
//! `Heap[T]`, `BTreeMap[K, V]`, `str` methods), `std.iter`, expanded `std.math`, and `std.parse`.

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_fn, ty_named, ty_param, StdConstSpec, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec,
    StdTypeSpec,
};

/// Returns domain module specifications owned by `collections` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![
        register_collections(),
        register_iter(),
        register_math(),
        register_parse(),
    ]
}

fn method(
    name: &str,
    rust_name: &str,
    receiver_mode: BorrowMode,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: rust_name.to_owned(),
        receiver_mode,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty: None,
    }
}

fn static_new(type_name: &str, type_args: Vec<BirType>) -> StdMethodSpec {
    StdMethodSpec {
        name: "new".to_owned(),
        rust_name: "new".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: Vec::new(),
        ret_ty: ty_named(type_name, type_args),
        err_ty: None,
    }
}

fn fn_spec(
    name: &str,
    rust_fn: &str,
    type_params: Vec<&str>,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdFnSpec {
    StdFnSpec {
        name: name.to_owned(),
        rust_path: format!("bag_std::collections::{rust_fn}"),
        type_params: type_params.into_iter().map(str::to_owned).collect(),
        params,
        ret_ty,
        err_ty,
    }
}

fn str_method(
    name: &str,
    rust_fn: &str,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
) -> StdMethodSpec {
    method(
        name,
        &format!("bag_std::collections::{rust_fn}"),
        BorrowMode::SharedRef,
        params,
        ret_ty,
    )
}

fn register_collections() -> StdModuleSpec {
    let t = ty_param(0, "T");
    let k = ty_param(0, "K");
    let v = ty_param(1, "V");

    let set_t = ty_named("Set", vec![t.clone()]);
    let mut set_spec = StdTypeSpec::new("Set", "bag_std::collections::BagSet");
    set_spec.type_params = vec!["T".to_owned()];
    set_spec.iter_elem = Some(t.clone());
    set_spec.contains_elem = Some(t.clone());
    set_spec.static_methods = vec![static_new("Set", vec![t.clone()])];
    set_spec.methods = vec![
        method(
            "insert",
            "insert",
            BorrowMode::MutRef,
            vec![StdParamSpec::owned("v", t.clone())],
            BirType::Bool,
        ),
        method(
            "remove",
            "remove",
            BorrowMode::MutRef,
            vec![StdParamSpec::shared("v", t.clone())],
            BirType::Bool,
        ),
        method(
            "contains",
            "contains",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("v", t.clone())],
            BirType::Bool,
        ),
        method(
            "len",
            "len",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::I32,
        ),
        method(
            "is_empty",
            "is_empty",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::Bool,
        ),
        method(
            "clear",
            "clear",
            BorrowMode::MutRef,
            Vec::new(),
            BirType::Unit,
        ),
        method(
            "union",
            "union",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("other", set_t.clone())],
            set_t.clone(),
        ),
        method(
            "intersection",
            "intersection",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("other", set_t)],
            ty_named("Set", vec![t.clone()]),
        ),
        method(
            "to_list",
            "to_list",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::List(Box::new(t.clone())),
        ),
    ];

    let opt_t = BirType::Option(Box::new(t.clone()));
    let mut deque_spec = StdTypeSpec::new("Deque", "bag_std::collections::BagDeque");
    deque_spec.type_params = vec!["T".to_owned()];
    deque_spec.iter_elem = Some(t.clone());
    deque_spec.contains_elem = Some(t.clone());
    deque_spec.static_methods = vec![static_new("Deque", vec![t.clone()])];
    deque_spec.methods = vec![
        method(
            "push_front",
            "push_front",
            BorrowMode::MutRef,
            vec![StdParamSpec::owned("v", t.clone())],
            BirType::Unit,
        ),
        method(
            "push_back",
            "push_back",
            BorrowMode::MutRef,
            vec![StdParamSpec::owned("v", t.clone())],
            BirType::Unit,
        ),
        method(
            "pop_front",
            "pop_front",
            BorrowMode::MutRef,
            Vec::new(),
            opt_t.clone(),
        ),
        method(
            "pop_back",
            "pop_back",
            BorrowMode::MutRef,
            Vec::new(),
            opt_t.clone(),
        ),
        method(
            "front",
            "front",
            BorrowMode::SharedRef,
            Vec::new(),
            opt_t.clone(),
        ),
        method(
            "back",
            "back",
            BorrowMode::SharedRef,
            Vec::new(),
            opt_t.clone(),
        ),
        method(
            "len",
            "len",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::I32,
        ),
        method(
            "is_empty",
            "is_empty",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::Bool,
        ),
        method(
            "contains",
            "contains",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("v", t.clone())],
            BirType::Bool,
        ),
    ];

    let mut heap_spec = StdTypeSpec::new("Heap", "bag_std::collections::BagHeap");
    heap_spec.type_params = vec!["T".to_owned()];
    heap_spec.iter_elem = Some(t.clone());
    heap_spec.contains_elem = Some(t.clone());
    heap_spec.static_methods = vec![static_new("Heap", vec![t.clone()])];
    heap_spec.methods = vec![
        method(
            "push",
            "push",
            BorrowMode::MutRef,
            vec![StdParamSpec::owned("v", t.clone())],
            BirType::Unit,
        ),
        method("pop", "pop", BorrowMode::MutRef, Vec::new(), opt_t.clone()),
        method("peek", "peek", BorrowMode::SharedRef, Vec::new(), opt_t),
        method(
            "len",
            "len",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::I32,
        ),
        method(
            "is_empty",
            "is_empty",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::Bool,
        ),
        method(
            "contains",
            "contains",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("v", t)],
            BirType::Bool,
        ),
    ];

    let opt_v = BirType::Option(Box::new(v.clone()));
    let mut btree_spec = StdTypeSpec::new("BTreeMap", "bag_std::collections::BagBTreeMap");
    btree_spec.type_params = vec!["K".to_owned(), "V".to_owned()];
    btree_spec.iter_elem = Some(BirType::Tuple(vec![k.clone(), v.clone()]));
    btree_spec.contains_elem = Some(k.clone());
    btree_spec.static_methods = vec![static_new("BTreeMap", vec![k.clone(), v.clone()])];
    btree_spec.methods = vec![
        method(
            "insert",
            "insert",
            BorrowMode::MutRef,
            vec![
                StdParamSpec::owned("k", k.clone()),
                StdParamSpec::owned("v", v.clone()),
            ],
            opt_v.clone(),
        ),
        method(
            "get",
            "get",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("k", k.clone())],
            opt_v.clone(),
        ),
        method(
            "remove",
            "remove",
            BorrowMode::MutRef,
            vec![StdParamSpec::shared("k", k.clone())],
            opt_v,
        ),
        method(
            "contains_key",
            "contains_key",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("k", k.clone())],
            BirType::Bool,
        ),
        method(
            "contains",
            "contains_key",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("k", k.clone())],
            BirType::Bool,
        ),
        method(
            "keys",
            "keys",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::List(Box::new(k)),
        ),
        method(
            "values",
            "values",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::List(Box::new(v)),
        ),
        method(
            "len",
            "len",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::I32,
        ),
        method(
            "is_empty",
            "is_empty",
            BorrowMode::SharedRef,
            Vec::new(),
            BirType::Bool,
        ),
    ];

    let mut str_spec = StdTypeSpec::new("str", "String");
    str_spec.methods = vec![
        str_method(
            "replace",
            "str_replace",
            vec![
                StdParamSpec::shared("from", BirType::Str),
                StdParamSpec::shared("to", BirType::Str),
            ],
            BirType::Str,
        ),
        str_method(
            "starts_with",
            "str_starts_with",
            vec![StdParamSpec::shared("pat", BirType::Str)],
            BirType::Bool,
        ),
        str_method(
            "ends_with",
            "str_ends_with",
            vec![StdParamSpec::shared("pat", BirType::Str)],
            BirType::Bool,
        ),
        str_method(
            "contains",
            "str_contains",
            vec![StdParamSpec::shared("pat", BirType::Str)],
            BirType::Bool,
        ),
        str_method("to_lower", "str_to_lower", Vec::new(), BirType::Str),
        str_method("to_upper", "str_to_upper", Vec::new(), BirType::Str),
        str_method(
            "lines",
            "str_lines",
            Vec::new(),
            BirType::List(Box::new(BirType::Str)),
        ),
        str_method(
            "split",
            "str_split",
            vec![StdParamSpec::shared("sep", BirType::Str)],
            BirType::List(Box::new(BirType::Str)),
        ),
        str_method("trim", "str_trim", Vec::new(), BirType::Str),
        str_method(
            "repeat",
            "str_repeat",
            vec![StdParamSpec::owned("n", BirType::I32)],
            BirType::Str,
        ),
    ];

    StdModuleSpec {
        name: "collections".to_owned(),
        rust_module: "bag_std::collections".to_owned(),
        types: vec![set_spec, deque_spec, heap_spec, btree_spec, str_spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

fn register_iter() -> StdModuleSpec {
    let t = ty_param(0, "T");
    let u = ty_param(1, "U");
    let a = ty_param(0, "A");
    let b = ty_param(1, "B");
    let acc = ty_param(1, "Acc");

    let list_t = BirType::List(Box::new(t.clone()));
    let list_u = BirType::List(Box::new(u.clone()));
    let list_a = BirType::List(Box::new(a.clone()));
    let list_b = BirType::List(Box::new(b.clone()));
    let pred_t = ty_fn(vec![t.clone()], BirType::Bool);

    StdModuleSpec {
        name: "iter".to_owned(),
        rust_module: "bag_std::collections".to_owned(),
        types: Vec::new(),
        functions: vec![
            fn_spec(
                "enumerate",
                "iter_enumerate",
                vec!["T"],
                vec![StdParamSpec::shared("xs", list_t.clone())],
                BirType::List(Box::new(BirType::Tuple(vec![BirType::I32, t.clone()]))),
                None,
            ),
            fn_spec(
                "zip",
                "iter_zip",
                vec!["A", "B"],
                vec![
                    StdParamSpec::shared("a", list_a),
                    StdParamSpec::shared("b", list_b),
                ],
                BirType::List(Box::new(BirType::Tuple(vec![a, b]))),
                None,
            ),
            fn_spec(
                "sorted",
                "iter_sorted",
                vec!["T"],
                vec![StdParamSpec::shared("xs", list_t.clone())],
                list_t.clone(),
                None,
            ),
            fn_spec(
                "reversed",
                "iter_reversed",
                vec!["T"],
                vec![StdParamSpec::shared("xs", list_t.clone())],
                list_t.clone(),
                None,
            ),
            fn_spec(
                "sum_int",
                "iter_sum_int",
                Vec::new(),
                vec![StdParamSpec::shared(
                    "xs",
                    BirType::List(Box::new(BirType::I32)),
                )],
                BirType::I32,
                None,
            ),
            fn_spec(
                "sum_f64",
                "iter_sum_f64",
                Vec::new(),
                vec![StdParamSpec::shared(
                    "xs",
                    BirType::List(Box::new(BirType::F64)),
                )],
                BirType::F64,
                None,
            ),
            fn_spec(
                "map",
                "iter_map",
                vec!["T", "U"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("f", ty_fn(vec![t.clone()], u)),
                ],
                list_u,
                None,
            ),
            fn_spec(
                "filter",
                "iter_filter",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("pred", pred_t.clone()),
                ],
                list_t.clone(),
                None,
            ),
            fn_spec(
                "any",
                "iter_any",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("pred", pred_t.clone()),
                ],
                BirType::Bool,
                None,
            ),
            fn_spec(
                "all",
                "iter_all",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("pred", pred_t),
                ],
                BirType::Bool,
                None,
            ),
            fn_spec(
                "chunks",
                "iter_chunks",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("size", BirType::I32),
                ],
                BirType::List(Box::new(list_t.clone())),
                None,
            ),
            fn_spec(
                "fold",
                "iter_fold",
                vec!["T", "Acc"],
                vec![
                    StdParamSpec::shared("xs", list_t),
                    StdParamSpec::owned("init", acc.clone()),
                    StdParamSpec::owned("f", ty_fn(vec![acc.clone(), t], acc.clone())),
                ],
                acc,
                None,
            ),
        ],
        consts: Vec::new(),
    }
}

fn register_math() -> StdModuleSpec {
    let unary_f64 = [
        ("sin", "math_sin"),
        ("cos", "math_cos"),
        ("tan", "math_tan"),
        ("asin", "math_asin"),
        ("acos", "math_acos"),
        ("atan", "math_atan"),
        ("ln", "math_ln"),
        ("log10", "math_log10"),
        ("log2", "math_log2"),
        ("exp", "math_exp"),
        ("floor", "math_floor"),
        ("ceil", "math_ceil"),
        ("round", "math_round"),
        ("abs_f64", "math_abs_f64"),
    ];

    let mut functions: Vec<StdFnSpec> = unary_f64
        .into_iter()
        .map(|(name, rust_fn)| {
            fn_spec(
                name,
                rust_fn,
                Vec::new(),
                vec![StdParamSpec::owned("x", BirType::F64)],
                BirType::F64,
                None,
            )
        })
        .collect();

    functions.extend([
        fn_spec(
            "atan2",
            "math_atan2",
            Vec::new(),
            vec![
                StdParamSpec::owned("y", BirType::F64),
                StdParamSpec::owned("x", BirType::F64),
            ],
            BirType::F64,
            None,
        ),
        fn_spec(
            "pow_f64",
            "math_pow_f64",
            Vec::new(),
            vec![
                StdParamSpec::owned("base", BirType::F64),
                StdParamSpec::owned("exp", BirType::F64),
            ],
            BirType::F64,
            None,
        ),
        fn_spec(
            "clamp_int",
            "math_clamp_int",
            Vec::new(),
            vec![
                StdParamSpec::owned("x", BirType::I32),
                StdParamSpec::owned("lo", BirType::I32),
                StdParamSpec::owned("hi", BirType::I32),
            ],
            BirType::I32,
            None,
        ),
        fn_spec(
            "clamp_f64",
            "math_clamp_f64",
            Vec::new(),
            vec![
                StdParamSpec::owned("x", BirType::F64),
                StdParamSpec::owned("lo", BirType::F64),
                StdParamSpec::owned("hi", BirType::F64),
            ],
            BirType::F64,
            None,
        ),
    ]);

    StdModuleSpec {
        name: "math".to_owned(),
        rust_module: "bag_std::collections".to_owned(),
        types: Vec::new(),
        functions,
        consts: vec![StdConstSpec {
            name: "TAU".to_owned(),
            rust_path: "bag_std::collections::MATH_TAU".to_owned(),
            ty: BirType::F64,
        }],
    }
}

fn register_parse() -> StdModuleSpec {
    let parse_err = Some(ty_named("ParseError", vec![]));
    let cases = [
        ("parse_int", "parse_int", BirType::I32),
        ("parse_i64", "parse_i64", BirType::I64),
        ("parse_f64", "parse_f64", BirType::F64),
        ("parse_bool", "parse_bool", BirType::Bool),
    ];

    StdModuleSpec {
        name: "parse".to_owned(),
        rust_module: "bag_std::collections".to_owned(),
        types: Vec::new(),
        functions: cases
            .into_iter()
            .map(|(name, rust_fn, ret_ty)| {
                fn_spec(
                    name,
                    rust_fn,
                    Vec::new(),
                    vec![StdParamSpec::shared("s", BirType::Str)],
                    ret_ty,
                    parse_err.clone(),
                )
            })
            .collect(),
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::StdRegistry;

    #[test]
    fn collections_iter_math_parse_and_str_registered() {
        let reg = StdRegistry::global();

        for ty in ["Set", "Deque", "Heap", "BTreeMap"] {
            assert!(reg.find_type_in_module("collections", ty).is_some(), "{ty}");
            assert!(reg.find_static_method(ty, "new").is_some(), "{ty}.new");
        }
        assert!(reg.find_type("Set").unwrap().iter_elem.is_some());
        assert!(reg.find_type("Set").unwrap().contains_elem.is_some());
        assert!(reg.find_type("Deque").unwrap().iter_elem.is_some());
        assert!(reg.find_type("Heap").unwrap().iter_elem.is_some());
        assert!(reg.find_type("BTreeMap").unwrap().iter_elem.is_some());
        assert!(reg.find_type("BTreeMap").unwrap().contains_elem.is_some());

        for m in [
            "replace",
            "starts_with",
            "ends_with",
            "contains",
            "to_lower",
            "to_upper",
            "lines",
            "split",
            "trim",
            "repeat",
        ] {
            let ms = reg.find_method("str", m).expect(m);
            assert!(ms.rust_name.contains("::"), "{m}");
        }

        for f in [
            "enumerate",
            "zip",
            "sorted",
            "reversed",
            "sum_int",
            "sum_f64",
            "map",
            "filter",
            "any",
            "all",
            "chunks",
            "fold",
        ] {
            assert!(reg.find_fn("iter", f).is_some(), "iter.{f}");
        }

        // Merged std.math preserves core items and adds new functions + TAU.
        for f in [
            "min",
            "max",
            "abs",
            "sqrt",
            "sin",
            "cos",
            "tan",
            "asin",
            "acos",
            "atan",
            "atan2",
            "ln",
            "log10",
            "log2",
            "exp",
            "floor",
            "ceil",
            "round",
            "pow_f64",
            "abs_f64",
            "clamp_int",
            "clamp_f64",
        ] {
            assert!(reg.find_fn("math", f).is_some(), "math.{f}");
        }
        assert!(reg.find_const("math", "PI").is_some());
        assert!(reg.find_const("math", "E").is_some());
        assert!(reg.find_const("math", "TAU").is_some());

        for f in ["parse_int", "parse_i64", "parse_f64", "parse_bool"] {
            let spec = reg.find_fn("parse", f).expect(f);
            assert!(spec.err_ty.is_some(), "{f} raises ParseError");
        }
    }
}
