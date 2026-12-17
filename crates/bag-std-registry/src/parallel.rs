//! Runtime implementation of `std.parallel`: domain registry: `std.parallel` scoped thread-pool data parallelism.
//!
//! Registers `num_threads`, `par_map`, `par_filter`, `par_reduce`, `par_map_reduce`,
//! `par_for_each`, `par_sort`, `par_sum_int`, `par_sum_f64`, `par_any`, `par_all`,
//! Runtime implementation of `std.parallel`: and `par_range_sum`.

use bag_bir::BirType;

use crate::{ty_fn, ty_param, StdFnSpec, StdModuleSpec, StdParamSpec};

fn fn_spec(
    name: &str,
    rust_fn: &str,
    type_params: Vec<&str>,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
) -> StdFnSpec {
    StdFnSpec {
        name: name.to_owned(),
        rust_path: format!("bag_std::parallel::{rust_fn}"),
        type_params: type_params.into_iter().map(str::to_owned).collect(),
        params,
        ret_ty,
        err_ty: None,
    }
}

/// Returns domain module specifications owned by `parallel` module.
pub fn register() -> Vec<StdModuleSpec> {
    let t = ty_param(0, "T");
    let u = ty_param(1, "U");
    let acc = ty_param(1, "Acc");

    let list_t = BirType::List(Box::new(t.clone()));
    let list_u = BirType::List(Box::new(u.clone()));
    let pred_t = ty_fn(vec![t.clone()], BirType::Bool);

    vec![StdModuleSpec {
        name: "parallel".to_owned(),
        rust_module: "bag_std::parallel".to_owned(),
        types: Vec::new(),
        functions: vec![
            fn_spec(
                "num_threads",
                "num_threads",
                Vec::new(),
                Vec::new(),
                BirType::I32,
            ),
            fn_spec(
                "par_map",
                "par_map",
                vec!["T", "U"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::static_fn("f", ty_fn(vec![t.clone()], u)),
                ],
                list_u,
            ),
            fn_spec(
                "par_filter",
                "par_filter",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::static_fn("pred", pred_t.clone()),
                ],
                list_t.clone(),
            ),
            fn_spec(
                "par_reduce",
                "par_reduce",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("init", t.clone()),
                    StdParamSpec::static_fn(
                        "combine",
                        ty_fn(vec![t.clone(), t.clone()], t.clone()),
                    ),
                ],
                t.clone(),
            ),
            fn_spec(
                "par_map_reduce",
                "par_map_reduce",
                vec!["T", "Acc"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::owned("init", acc.clone()),
                    StdParamSpec::static_fn("map_fn", ty_fn(vec![t.clone()], acc.clone())),
                    StdParamSpec::static_fn(
                        "combine",
                        ty_fn(vec![acc.clone(), acc.clone()], acc.clone()),
                    ),
                ],
                acc,
            ),
            fn_spec(
                "par_for_each",
                "par_for_each",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::static_fn("f", ty_fn(vec![t], BirType::Unit)),
                ],
                BirType::Unit,
            ),
            fn_spec(
                "par_sort",
                "par_sort",
                vec!["T"],
                vec![StdParamSpec::shared("xs", list_t.clone())],
                list_t.clone(),
            ),
            fn_spec(
                "par_sum_int",
                "par_sum_int",
                Vec::new(),
                vec![StdParamSpec::shared(
                    "xs",
                    BirType::List(Box::new(BirType::I32)),
                )],
                BirType::I64,
            ),
            fn_spec(
                "par_sum_f64",
                "par_sum_f64",
                Vec::new(),
                vec![StdParamSpec::shared(
                    "xs",
                    BirType::List(Box::new(BirType::F64)),
                )],
                BirType::F64,
            ),
            fn_spec(
                "par_any",
                "par_any",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t.clone()),
                    StdParamSpec::static_fn("pred", pred_t.clone()),
                ],
                BirType::Bool,
            ),
            fn_spec(
                "par_all",
                "par_all",
                vec!["T"],
                vec![
                    StdParamSpec::shared("xs", list_t),
                    StdParamSpec::static_fn("pred", pred_t),
                ],
                BirType::Bool,
            ),
            fn_spec(
                "par_range_sum",
                "par_range_sum",
                Vec::new(),
                vec![
                    StdParamSpec::owned("start", BirType::I64),
                    StdParamSpec::owned("end", BirType::I64),
                    StdParamSpec::static_fn("f", ty_fn(vec![BirType::I64], BirType::I64)),
                ],
                BirType::I64,
            ),
        ],
        consts: Vec::new(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StdRegistry;
    use bag_bir::BorrowMode;

    #[test]
    fn parallel_module_and_all_functions_registered() {
        let reg = StdRegistry::global();
        let module = reg.get_module("parallel").expect("std.parallel registered");
        assert_eq!(module.rust_module, "bag_std::parallel");

        let expected = [
            "num_threads",
            "par_map",
            "par_filter",
            "par_reduce",
            "par_map_reduce",
            "par_for_each",
            "par_sort",
            "par_sum_int",
            "par_sum_f64",
            "par_any",
            "par_all",
            "par_range_sum",
        ];
        for name in expected {
            let spec = reg.find_fn("parallel", name).expect(name);
            assert_eq!(spec.rust_path, format!("bag_std::parallel::{name}"));
            assert!(spec.err_ty.is_none(), "{name}");
            assert!(
                reg.find_fn_by_rust_path(&spec.rust_path).is_some(),
                "rust path lookup for {name}"
            );
        }

        // Every closure parameter uses `static_fn` (`is_static_closure = true`).
        assert!(reg.find_fn("parallel", "par_map").unwrap().params[1].is_static_closure);
        assert!(reg.find_fn("parallel", "par_filter").unwrap().params[1].is_static_closure);
        assert!(reg.find_fn("parallel", "par_reduce").unwrap().params[2].is_static_closure);
        let map_reduce = reg.find_fn("parallel", "par_map_reduce").unwrap();
        assert!(map_reduce.params[2].is_static_closure);
        assert!(map_reduce.params[3].is_static_closure);
        assert!(reg.find_fn("parallel", "par_for_each").unwrap().params[1].is_static_closure);
        assert!(reg.find_fn("parallel", "par_any").unwrap().params[1].is_static_closure);
        assert!(reg.find_fn("parallel", "par_all").unwrap().params[1].is_static_closure);
        assert!(reg.find_fn("parallel", "par_range_sum").unwrap().params[2].is_static_closure);

        assert_eq!(
            reg.find_fn("parallel", "num_threads").unwrap().ret_ty,
            BirType::I32
        );
        assert_eq!(
            reg.find_fn("parallel", "par_sum_int").unwrap().ret_ty,
            BirType::I64
        );
        assert_eq!(
            reg.find_fn("parallel", "par_sum_f64").unwrap().ret_ty,
            BirType::F64
        );
        assert_eq!(
            reg.find_fn("parallel", "par_range_sum").unwrap().ret_ty,
            BirType::I64
        );
        assert_eq!(
            reg.find_fn("parallel", "par_map").unwrap().params[0].mode,
            BorrowMode::SharedRef
        );
    }
}
