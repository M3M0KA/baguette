//! Runtime implementation of `std.ndarray`: domain registry: `std.ndarray` (`NdArray`, `IntArray`, math & matmul).
//!
//! Registers `NdArray` (`f64`) and `IntArray` (`i32`) with declarative `StdOpSpec` operator
//! Runtime implementation of `std.ndarray`: overloads (`+`, `-`, `*`, `/`, unary `-`, indexing), module-level & static constructors,
//! Runtime implementation of `std.ndarray`: elementwise math/activations, reductions, and high-speed `matmul` / `par_matmul`.

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_fn, ty_named, StdFnSpec, StdMethodSpec, StdModuleSpec, StdOpKind, StdOpSpec, StdParamSpec,
    StdTypeSpec,
};

/// Returns domain module specifications owned by `ndarray` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![register_ndarray()]
}

fn method(
    name: &str,
    receiver_mode: BorrowMode,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: name.to_owned(),
        receiver_mode,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty: None,
    }
}

fn static_method(name: &str, params: Vec<StdParamSpec>, ret_ty: BirType) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: name.to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty: None,
    }
}

fn fn_spec(name: &str, params: Vec<StdParamSpec>, ret_ty: BirType) -> StdFnSpec {
    StdFnSpec {
        name: name.to_owned(),
        rust_path: format!("bag_std::ndarray::{name}"),
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty: None,
    }
}

fn register_ndarray() -> StdModuleSpec {
    let nd_ty = ty_named("NdArray", vec![]);
    let int_arr_ty = ty_named("IntArray", vec![]);
    let list_i32 = BirType::list(BirType::I32);
    let list_f64 = BirType::list(BirType::F64);
    let list_2d_f64 = BirType::list(list_f64.clone());

    // ---- NdArray (f64) ----
    let mut nd_spec = StdTypeSpec::new("NdArray", "bag_std::ndarray::NdArray");
    nd_spec.static_methods = vec![
        static_method(
            "zeros",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            nd_ty.clone(),
        ),
        static_method(
            "ones",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            nd_ty.clone(),
        ),
        static_method(
            "full",
            vec![
                StdParamSpec::shared("shape", list_i32.clone()),
                StdParamSpec::owned("val", BirType::F64),
            ],
            nd_ty.clone(),
        ),
        static_method(
            "arange",
            vec![
                StdParamSpec::owned("start", BirType::F64),
                StdParamSpec::owned("stop", BirType::F64),
                StdParamSpec::owned("step", BirType::F64),
            ],
            nd_ty.clone(),
        ),
        static_method(
            "linspace",
            vec![
                StdParamSpec::owned("start", BirType::F64),
                StdParamSpec::owned("stop", BirType::F64),
                StdParamSpec::owned("n", BirType::I32),
            ],
            nd_ty.clone(),
        ),
        static_method(
            "eye",
            vec![StdParamSpec::owned("n", BirType::I32)],
            nd_ty.clone(),
        ),
        static_method(
            "from_list",
            vec![StdParamSpec::shared("xs", list_f64.clone())],
            nd_ty.clone(),
        ),
        static_method(
            "from_2d",
            vec![StdParamSpec::shared("rows", list_2d_f64.clone())],
            nd_ty.clone(),
        ),
    ];

    nd_spec.methods = vec![
        // Shape & indexing
        method("shape", BorrowMode::SharedRef, vec![], list_i32.clone()),
        method("ndim", BorrowMode::SharedRef, vec![], BirType::I32),
        method("len", BorrowMode::SharedRef, vec![], BirType::I32),
        method("is_empty", BorrowMode::SharedRef, vec![], BirType::Bool),
        method(
            "reshape",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            nd_ty.clone(),
        ),
        method("transpose", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("flatten", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method(
            "at",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::F64,
        ),
        method(
            "at2",
            BorrowMode::SharedRef,
            vec![
                StdParamSpec::owned("r", BirType::I32),
                StdParamSpec::owned("c", BirType::I32),
            ],
            BirType::F64,
        ),
        method(
            "set",
            BorrowMode::MutRef,
            vec![
                StdParamSpec::owned("idx", BirType::I32),
                StdParamSpec::owned("val", BirType::F64),
            ],
            BirType::Unit,
        ),
        method(
            "set2",
            BorrowMode::MutRef,
            vec![
                StdParamSpec::owned("r", BirType::I32),
                StdParamSpec::owned("c", BirType::I32),
                StdParamSpec::owned("val", BirType::F64),
            ],
            BirType::Unit,
        ),
        method(
            "slice_1d",
            BorrowMode::SharedRef,
            vec![
                StdParamSpec::owned("start", BirType::I32),
                StdParamSpec::owned("end", BirType::I32),
            ],
            nd_ty.clone(),
        ),
        method("to_list", BorrowMode::SharedRef, vec![], list_f64.clone()),
        // Elementwise math & ML activations
        method("exp", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("ln", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("sqrt", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("sin", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("cos", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("abs", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method(
            "pow",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned("p", BirType::F64)],
            nd_ty.clone(),
        ),
        method(
            "clip",
            BorrowMode::SharedRef,
            vec![
                StdParamSpec::owned("lo", BirType::F64),
                StdParamSpec::owned("hi", BirType::F64),
            ],
            nd_ty.clone(),
        ),
        method("relu", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("sigmoid", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method(
            "map",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned(
                "f",
                ty_fn(vec![BirType::F64], BirType::F64),
            )],
            nd_ty.clone(),
        ),
        // Reductions
        method("sum", BorrowMode::SharedRef, vec![], BirType::F64),
        method("mean", BorrowMode::SharedRef, vec![], BirType::F64),
        method("min", BorrowMode::SharedRef, vec![], BirType::F64),
        method("max", BorrowMode::SharedRef, vec![], BirType::F64),
        method("var", BorrowMode::SharedRef, vec![], BirType::F64),
        method("std", BorrowMode::SharedRef, vec![], BirType::F64),
        method("argmax", BorrowMode::SharedRef, vec![], BirType::I32),
        method("argmin", BorrowMode::SharedRef, vec![], BirType::I32),
        method(
            "sum_axis",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned("axis", BirType::I32)],
            nd_ty.clone(),
        ),
        method(
            "mean_axis",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned("axis", BirType::I32)],
            nd_ty.clone(),
        ),
        // High-speed linear algebra
        method(
            "dot",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("other", nd_ty.clone())],
            BirType::F64,
        ),
        method(
            "matmul",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("other", nd_ty.clone())],
            nd_ty.clone(),
        ),
        method(
            "par_matmul",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("other", nd_ty.clone())],
            nd_ty.clone(),
        ),
    ];

    nd_spec.ops = vec![
        // Array op Array (with NumPy right-aligned broadcasting)
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(nd_ty.clone()),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_add",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(nd_ty.clone()),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_sub",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(nd_ty.clone()),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_mul",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(nd_ty.clone()),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_div",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        // Array op f64 scalar
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_add_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_sub_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_mul_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_div_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        // Reverse f64 scalar op Array (source order: (lhs: f64, rhs: &NdArray))
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_radd_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_rsub_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_rmul_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(BirType::F64),
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_rdiv_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        // Unary negation (-arr)
        StdOpSpec {
            op: StdOpKind::Neg,
            rhs_ty: None,
            ret_ty: nd_ty.clone(),
            rust_fn: "ndarray::nd_neg",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        // Flat indexing (arr[i] -> f64)
        StdOpSpec {
            op: StdOpKind::Index,
            rhs_ty: Some(BirType::I32),
            ret_ty: BirType::F64,
            rust_fn: "ndarray::nd_index",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
    ];

    // ---- IntArray (i32) ----
    let mut int_spec = StdTypeSpec::new("IntArray", "bag_std::ndarray::IntArray");
    int_spec.static_methods = vec![
        static_method(
            "zeros",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            int_arr_ty.clone(),
        ),
        static_method(
            "ones",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            int_arr_ty.clone(),
        ),
        static_method(
            "full",
            vec![
                StdParamSpec::shared("shape", list_i32.clone()),
                StdParamSpec::owned("val", BirType::I32),
            ],
            int_arr_ty.clone(),
        ),
        static_method(
            "arange",
            vec![
                StdParamSpec::owned("start", BirType::I32),
                StdParamSpec::owned("stop", BirType::I32),
                StdParamSpec::owned("step", BirType::I32),
            ],
            int_arr_ty.clone(),
        ),
        static_method(
            "from_list",
            vec![StdParamSpec::shared("xs", list_i32.clone())],
            int_arr_ty.clone(),
        ),
    ];

    int_spec.methods = vec![
        method("shape", BorrowMode::SharedRef, vec![], list_i32.clone()),
        method("ndim", BorrowMode::SharedRef, vec![], BirType::I32),
        method("len", BorrowMode::SharedRef, vec![], BirType::I32),
        method("is_empty", BorrowMode::SharedRef, vec![], BirType::Bool),
        method(
            "reshape",
            BorrowMode::SharedRef,
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            int_arr_ty.clone(),
        ),
        method(
            "at",
            BorrowMode::SharedRef,
            vec![StdParamSpec::owned("idx", BirType::I32)],
            BirType::I32,
        ),
        method(
            "set",
            BorrowMode::MutRef,
            vec![
                StdParamSpec::owned("idx", BirType::I32),
                StdParamSpec::owned("val", BirType::I32),
            ],
            BirType::Unit,
        ),
        method("sum", BorrowMode::SharedRef, vec![], BirType::I64),
        method("min", BorrowMode::SharedRef, vec![], BirType::I32),
        method("max", BorrowMode::SharedRef, vec![], BirType::I32),
        method("to_ndarray", BorrowMode::SharedRef, vec![], nd_ty.clone()),
        method("to_list", BorrowMode::SharedRef, vec![], list_i32.clone()),
    ];

    int_spec.ops = vec![
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(int_arr_ty.clone()),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_add",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(int_arr_ty.clone()),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_sub",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(int_arr_ty.clone()),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_mul",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::SharedRef,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Neg,
            rhs_ty: None,
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_neg",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_add_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_sub_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_mul_scalar",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_radd_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_rsub_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::I32),
            ret_ty: int_arr_ty.clone(),
            rust_fn: "ndarray::int_rmul_scalar",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::SharedRef,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Index,
            rhs_ty: Some(BirType::I32),
            ret_ty: BirType::I32,
            rust_fn: "ndarray::int_index",
            lhs_mode: BorrowMode::SharedRef,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
    ];

    // ---- Module-level free constructors (`std.ndarray.*`) ----
    let functions = vec![
        fn_spec(
            "zeros",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            nd_ty.clone(),
        ),
        fn_spec(
            "ones",
            vec![StdParamSpec::shared("shape", list_i32.clone())],
            nd_ty.clone(),
        ),
        fn_spec(
            "full",
            vec![
                StdParamSpec::shared("shape", list_i32),
                StdParamSpec::owned("val", BirType::F64),
            ],
            nd_ty.clone(),
        ),
        fn_spec(
            "arange",
            vec![
                StdParamSpec::owned("start", BirType::F64),
                StdParamSpec::owned("stop", BirType::F64),
                StdParamSpec::owned("step", BirType::F64),
            ],
            nd_ty.clone(),
        ),
        fn_spec(
            "linspace",
            vec![
                StdParamSpec::owned("start", BirType::F64),
                StdParamSpec::owned("stop", BirType::F64),
                StdParamSpec::owned("n", BirType::I32),
            ],
            nd_ty.clone(),
        ),
        fn_spec(
            "eye",
            vec![StdParamSpec::owned("n", BirType::I32)],
            nd_ty.clone(),
        ),
        fn_spec(
            "from_list",
            vec![StdParamSpec::shared("xs", list_f64)],
            nd_ty.clone(),
        ),
        fn_spec(
            "from_2d",
            vec![StdParamSpec::shared("rows", list_2d_f64)],
            nd_ty,
        ),
    ];

    StdModuleSpec {
        name: "ndarray".to_owned(),
        rust_module: "bag_std::ndarray".to_owned(),
        types: vec![nd_spec, int_spec],
        functions,
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bag_bir::{BirType, BorrowMode};

    use crate::{canonical_op_rust_path, ty_named, StdOpKind, StdRegistry};

    #[test]
    fn registers_ndarray_and_int_array_with_unique_op_paths() {
        let reg = StdRegistry::global();
        assert!(reg.get_module("ndarray").is_some());

        for f in [
            "zeros",
            "ones",
            "full",
            "arange",
            "linspace",
            "eye",
            "from_list",
            "from_2d",
        ] {
            assert!(
                reg.find_fn("ndarray", f).is_some(),
                "missing std.ndarray.{f}"
            );
            assert!(
                reg.find_static_method("NdArray", f).is_some(),
                "missing NdArray.{f}"
            );
        }

        let nd_ty = ty_named("NdArray", vec![]);
        let int_ty = ty_named("IntArray", vec![]);

        // Verify all NdArray operators and unique rust_fn paths
        let nd_spec = reg.find_type("NdArray").expect("NdArray registered");
        let int_spec = reg.find_type("IntArray").expect("IntArray registered");

        let mut seen_paths = HashSet::new();
        for op in nd_spec.ops.iter().chain(int_spec.ops.iter()) {
            let canon = canonical_op_rust_path(op.rust_fn);
            assert!(
                seen_paths.insert(canon.clone()),
                "duplicate StdOpSpec rust_fn path: {canon}"
            );
            assert!(
                reg.find_op_by_rust_path(&canon).is_some(),
                "op_by_rust_path missing {canon}"
            );
        }

        // Check reverse scalar borrow modes explicitly
        let rmul = reg
            .find_binary_op(StdOpKind::Mul, &BirType::F64, &nd_ty)
            .expect("f64 * NdArray");
        assert!(rmul.reverse);
        assert_eq!(rmul.lhs_mode, BorrowMode::Owned);
        assert_eq!(rmul.rhs_mode, BorrowMode::SharedRef);
        assert_eq!(rmul.rust_fn, "ndarray::nd_rmul_scalar");

        let int_rmul = reg
            .find_binary_op(StdOpKind::Mul, &BirType::I32, &int_ty)
            .expect("i32 * IntArray");
        assert!(int_rmul.reverse);
        assert_eq!(int_rmul.lhs_mode, BorrowMode::Owned);
        assert_eq!(int_rmul.rhs_mode, BorrowMode::SharedRef);

        assert_eq!(
            reg.find_index_op(&nd_ty, &BirType::I32).unwrap().ret_ty,
            BirType::F64
        );
        assert_eq!(
            reg.find_index_op(&int_ty, &BirType::I32).unwrap().ret_ty,
            BirType::I32
        );
        assert!(reg.find_unary_op(StdOpKind::Neg, &nd_ty).is_some());
        assert!(reg.find_unary_op(StdOpKind::Neg, &int_ty).is_some());
    }
}
