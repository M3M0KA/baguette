//! Lane 3 (`lib-dataframe`) domain registry: `std.dataframe`
//! (`DataFrame`, `Series`, `Row`, `GroupBy`, joins, CSV/JSON I/O).

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_fn, ty_named, StdMethodSpec, StdModuleSpec, StdOpKind, StdOpSpec, StdParamSpec, StdTypeSpec,
};

/// Returns domain module specifications owned by Lane 3 (`lib-dataframe`).
pub fn register() -> Vec<StdModuleSpec> {
    vec![register_dataframe()]
}

fn method(
    name: &str,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: name.to_owned(),
        receiver_mode: BorrowMode::SharedRef,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty,
    }
}

fn static_method(
    name: &str,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: name.to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty,
    }
}

fn static_method_path(
    name: &str,
    rust_name: &str,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: rust_name.to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty,
    }
}

fn register_dataframe() -> StdModuleSpec {
    let series_ty = ty_named("Series", vec![]);
    let row_ty = ty_named("Row", vec![]);
    let df_ty = ty_named("DataFrame", vec![]);
    let groupby_ty = ty_named("GroupBy", vec![]);
    let csv_err = ty_named("CsvError", vec![]);
    let io_err = ty_named("IoError", vec![]);
    let json_err = ty_named("JsonError", vec![]);

    // -----------------------------------------------------------------------
    // Series
    // -----------------------------------------------------------------------
    let mut series_spec = StdTypeSpec::new("Series", "bag_std::dataframe::Series");
    series_spec.static_methods = vec![
        static_method_path(
            "from_ints",
            "bag_std::dataframe::series_from_ints_owned",
            vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::owned("vals", BirType::list(BirType::I32)),
            ],
            series_ty.clone(),
            None,
        ),
        static_method_path(
            "from_floats",
            "bag_std::dataframe::series_from_floats_owned",
            vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::owned("vals", BirType::list(BirType::F64)),
            ],
            series_ty.clone(),
            None,
        ),
        static_method_path(
            "from_strs",
            "bag_std::dataframe::series_from_strs_owned",
            vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::owned("vals", BirType::list(BirType::Str)),
            ],
            series_ty.clone(),
            None,
        ),
        static_method_path(
            "from_bools",
            "bag_std::dataframe::series_from_bools_owned",
            vec![
                StdParamSpec::shared("name", BirType::Str),
                StdParamSpec::owned("vals", BirType::list(BirType::Bool)),
            ],
            series_ty.clone(),
            None,
        ),
    ];
    series_spec.methods = vec![
        method("name", Vec::new(), BirType::Str, None),
        method(
            "rename",
            vec![StdParamSpec::shared("new_name", BirType::Str)],
            series_ty.clone(),
            None,
        ),
        method("dtype", Vec::new(), BirType::Str, None),
        method("len", Vec::new(), BirType::I32, None),
        method("is_empty", Vec::new(), BirType::Bool, None),
        method(
            "get_int",
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::option(BirType::I32),
            None,
        ),
        method(
            "get_f64",
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::option(BirType::F64),
            None,
        ),
        method(
            "get_str",
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::option(BirType::Str),
            None,
        ),
        method(
            "get_bool",
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::option(BirType::Bool),
            None,
        ),
        method("to_f64_list", Vec::new(), BirType::list(BirType::F64), None),
        method("to_i32_list", Vec::new(), BirType::list(BirType::I32), None),
        method("to_str_list", Vec::new(), BirType::list(BirType::Str), None),
        method("to_ndarray", Vec::new(), ty_named("NdArray", vec![]), None),
        method("sum", Vec::new(), BirType::F64, None),
        method("mean", Vec::new(), BirType::F64, None),
        method("min", Vec::new(), BirType::F64, None),
        method("max", Vec::new(), BirType::F64, None),
        method("unique_strs", Vec::new(), BirType::list(BirType::Str), None),
    ];
    series_spec.ops = vec![
        // Series op Series
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(series_ty.clone()),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_add",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(series_ty.clone()),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_sub",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(series_ty.clone()),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_mul",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(series_ty.clone()),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_div",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        // Series op f64
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_add_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_sub_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_mul_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_div_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        // f64 op Series (reverse)
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::scalar_add_series",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::scalar_sub_series",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::scalar_mul_series",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(BirType::F64),
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::scalar_div_series",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        // Unary -Series
        StdOpSpec {
            op: StdOpKind::Neg,
            rhs_ty: None,
            ret_ty: series_ty.clone(),
            rust_fn: "dataframe::series_neg",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
    ];

    // -----------------------------------------------------------------------
    // Row
    // -----------------------------------------------------------------------
    let mut row_spec = StdTypeSpec::new("Row", "bag_std::dataframe::Row");
    row_spec.methods = vec![
        method(
            "get_int",
            vec![StdParamSpec::shared("col", BirType::Str)],
            BirType::option(BirType::I32),
            None,
        ),
        method(
            "get_f64",
            vec![StdParamSpec::shared("col", BirType::Str)],
            BirType::option(BirType::F64),
            None,
        ),
        method(
            "get_str",
            vec![StdParamSpec::shared("col", BirType::Str)],
            BirType::option(BirType::Str),
            None,
        ),
        method(
            "get_bool",
            vec![StdParamSpec::shared("col", BirType::Str)],
            BirType::option(BirType::Bool),
            None,
        ),
        method(
            "int_or",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::owned("default", BirType::I32),
            ],
            BirType::I32,
            None,
        ),
        method(
            "f64_or",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::owned("default", BirType::F64),
            ],
            BirType::F64,
            None,
        ),
        method(
            "str_or",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::shared("default", BirType::Str),
            ],
            BirType::Str,
            None,
        ),
    ];

    // -----------------------------------------------------------------------
    // GroupBy
    // -----------------------------------------------------------------------
    let mut groupby_spec = StdTypeSpec::new("GroupBy", "bag_std::dataframe::GroupBy");
    groupby_spec.methods = vec![
        method("count", Vec::new(), df_ty.clone(), None),
        method(
            "sum",
            vec![StdParamSpec::shared("val_col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
        method(
            "mean",
            vec![StdParamSpec::shared("val_col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
        method(
            "min",
            vec![StdParamSpec::shared("val_col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
        method(
            "max",
            vec![StdParamSpec::shared("val_col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
    ];

    // -----------------------------------------------------------------------
    // DataFrame
    // -----------------------------------------------------------------------
    let mut df_spec = StdTypeSpec::new("DataFrame", "bag_std::dataframe::DataFrame");
    df_spec.static_methods = vec![
        static_method("new", Vec::new(), df_ty.clone(), None),
        static_method_path(
            "from_series",
            "bag_std::dataframe::dataframe_from_series_owned",
            vec![StdParamSpec::owned("cols", BirType::list(series_ty.clone()))],
            df_ty.clone(),
            Some(csv_err.clone()),
        ),
        static_method(
            "from_csv",
            vec![StdParamSpec::shared("text", BirType::Str)],
            df_ty.clone(),
            Some(csv_err.clone()),
        ),
        static_method(
            "read_csv",
            vec![StdParamSpec::shared("path", BirType::Str)],
            df_ty.clone(),
            Some(io_err),
        ),
        static_method(
            "from_json",
            vec![StdParamSpec::shared("text", BirType::Str)],
            df_ty.clone(),
            Some(json_err),
        ),
    ];
    df_spec.methods = vec![
        method("to_csv", Vec::new(), BirType::Str, None),
        method("to_json", Vec::new(), BirType::Str, None),
        method("nrows", Vec::new(), BirType::I32, None),
        method("ncols", Vec::new(), BirType::I32, None),
        method("columns", Vec::new(), BirType::list(BirType::Str), None),
        method(
            "column",
            vec![StdParamSpec::shared("name", BirType::Str)],
            series_ty.clone(),
            Some(csv_err.clone()),
        ),
        method(
            "head",
            vec![StdParamSpec::owned("n", BirType::I32)],
            df_ty.clone(),
            None,
        ),
        method(
            "tail",
            vec![StdParamSpec::owned("n", BirType::I32)],
            df_ty.clone(),
            None,
        ),
        method("pretty", Vec::new(), BirType::Str, None),
        method("describe", Vec::new(), df_ty.clone(), None),
        method(
            "with_column",
            vec![StdParamSpec::shared("s", series_ty)],
            df_ty.clone(),
            None,
        ),
        method(
            "select",
            vec![StdParamSpec::shared("cols", BirType::list(BirType::Str))],
            df_ty.clone(),
            Some(csv_err),
        ),
        method(
            "drop",
            vec![StdParamSpec::shared("col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
        method(
            "rename",
            vec![
                StdParamSpec::shared("old", BirType::Str),
                StdParamSpec::shared("new", BirType::Str),
            ],
            df_ty.clone(),
            None,
        ),
        method(
            "filter",
            vec![StdParamSpec::owned(
                "pred",
                ty_fn(vec![row_ty], BirType::Bool),
            )],
            df_ty.clone(),
            None,
        ),
        method(
            "filter_gt_f64",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::owned("threshold", BirType::F64),
            ],
            df_ty.clone(),
            None,
        ),
        method(
            "filter_eq_str",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::shared("value", BirType::Str),
            ],
            df_ty.clone(),
            None,
        ),
        method(
            "sort_by",
            vec![
                StdParamSpec::shared("col", BirType::Str),
                StdParamSpec::owned("ascending", BirType::Bool),
            ],
            df_ty.clone(),
            None,
        ),
        method(
            "limit",
            vec![StdParamSpec::owned("n", BirType::I32)],
            df_ty.clone(),
            None,
        ),
        method(
            "unique",
            vec![StdParamSpec::shared("col", BirType::Str)],
            df_ty.clone(),
            None,
        ),
        method(
            "group_by",
            vec![StdParamSpec::shared("col", BirType::Str)],
            groupby_ty,
            None,
        ),
        method(
            "inner_join",
            vec![
                StdParamSpec::shared("other", df_ty.clone()),
                StdParamSpec::shared("on_col", BirType::Str),
            ],
            df_ty.clone(),
            None,
        ),
        method(
            "left_join",
            vec![
                StdParamSpec::shared("other", df_ty.clone()),
                StdParamSpec::shared("on_col", BirType::Str),
            ],
            df_ty,
            None,
        ),
    ];

    StdModuleSpec {
        name: "dataframe".to_owned(),
        rust_module: "bag_std::dataframe".to_owned(),
        types: vec![series_spec, row_spec, groupby_spec, df_spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bag_bir::BirType;

    use crate::{ty_named, StdOpKind, StdRegistry};

    #[test]
    fn registers_dataframe_types_methods_and_distinct_ops() {
        let reg = StdRegistry::global();
        assert!(reg.get_module("dataframe").is_some());

        for ty_name in ["Series", "Row", "GroupBy", "DataFrame"] {
            assert!(reg.find_type(ty_name).is_some(), "missing type {ty_name}");
        }

        let series_spec = reg.find_type("Series").unwrap();
        let mut op_fns = HashSet::new();
        for op in &series_spec.ops {
            assert!(
                op_fns.insert(op.rust_fn),
                "duplicate StdOpSpec rust_fn: {}",
                op.rust_fn
            );
        }

        let series_ty = ty_named("Series", vec![]);
        assert!(reg.find_method("Series", "to_ndarray").is_some());
        assert!(reg
            .find_binary_op(StdOpKind::Add, &series_ty, &series_ty)
            .is_some());
        assert!(reg
            .find_binary_op(StdOpKind::Mul, &series_ty, &BirType::F64)
            .is_some());
        assert!(reg
            .find_binary_op(StdOpKind::Mul, &BirType::F64, &series_ty)
            .is_some());
        assert!(reg.find_unary_op(StdOpKind::Neg, &series_ty).is_some());

        for m in [
            "nrows",
            "ncols",
            "columns",
            "column",
            "head",
            "tail",
            "pretty",
            "describe",
            "with_column",
            "select",
            "drop",
            "rename",
            "filter",
            "filter_gt_f64",
            "filter_eq_str",
            "sort_by",
            "limit",
            "unique",
            "group_by",
            "inner_join",
            "left_join",
            "to_csv",
            "to_json",
        ] {
            assert!(
                reg.find_method("DataFrame", m).is_some(),
                "missing DataFrame.{m}"
            );
        }
    }
}
