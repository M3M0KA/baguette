//! Lane 1 (`stdlib-os-fs`) domain registry: `std.path`, `std.fs` extensions, `std.os`,
//! `std.env`, `std.process`, `std.time`.

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_named, StdFieldSpec, StdFnSpec, StdMethodSpec, StdModuleSpec, StdOpKind, StdOpSpec,
    StdParamSpec, StdTypeSpec,
};

/// Returns domain module specifications owned by Lane 1 (`stdlib-os-fs`).
pub fn register() -> Vec<StdModuleSpec> {
    vec![
        register_path(),
        register_fs_ext(),
        register_env(),
        register_os(),
        register_process(),
        register_time(),
    ]
}

fn fn_spec(
    name: &str,
    rust_path: &str,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdFnSpec {
    StdFnSpec {
        name: name.to_owned(),
        rust_path: rust_path.to_owned(),
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty,
    }
}

fn method_spec(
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

fn static_method_spec(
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

fn register_path() -> StdModuleSpec {
    let path_ty = ty_named("Path", vec![]);
    let mut path_spec = StdTypeSpec::new("Path", "bag_std::os_fs::BagPath");
    path_spec.static_methods = vec![static_method_spec(
        "new",
        vec![StdParamSpec::shared("s", BirType::Str)],
        path_ty.clone(),
        None,
    )];
    path_spec.methods = vec![
        method_spec(
            "join",
            vec![StdParamSpec::shared("part", BirType::Str)],
            path_ty.clone(),
            None,
        ),
        method_spec("parent", vec![], BirType::option(path_ty.clone()), None),
        method_spec(
            "file_name",
            vec![],
            BirType::option(BirType::Str),
            None,
        ),
        method_spec("stem", vec![], BirType::option(BirType::Str), None),
        method_spec(
            "extension",
            vec![],
            BirType::option(BirType::Str),
            None,
        ),
        method_spec("exists", vec![], BirType::Bool, None),
        method_spec("is_file", vec![], BirType::Bool, None),
        method_spec("is_dir", vec![], BirType::Bool, None),
        method_spec("as_str", vec![], BirType::Str, None),
        method_spec(
            "with_extension",
            vec![StdParamSpec::shared("ext", BirType::Str)],
            path_ty.clone(),
            None,
        ),
    ];
    path_spec.ops = vec![StdOpSpec {
        op: StdOpKind::Div,
        rhs_ty: Some(BirType::Str),
        ret_ty: path_ty,
        rust_fn: "os_fs::path_join_op",
        lhs_mode: BorrowMode::SharedRef,
        rhs_mode: BorrowMode::SharedRef,
        reverse: false,
    }];

    StdModuleSpec {
        name: "path".to_owned(),
        rust_module: "bag_std::os_fs".to_owned(),
        types: vec![path_spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}

fn register_fs_ext() -> StdModuleSpec {
    let io_err = Some(ty_named("IoError", vec![]));
    let list_str = BirType::list(BirType::Str);

    StdModuleSpec {
        name: "fs".to_owned(),
        rust_module: "bag_std::os_fs::fs".to_owned(),
        types: Vec::new(),
        functions: vec![
            fn_spec(
                "append",
                "bag_std::os_fs::fs::append",
                vec![
                    StdParamSpec::shared("path", BirType::Str),
                    StdParamSpec::shared("contents", BirType::Str),
                ],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "read_lines",
                "bag_std::os_fs::fs::read_lines",
                vec![StdParamSpec::shared("path", BirType::Str)],
                list_str.clone(),
                io_err.clone(),
            ),
            fn_spec(
                "create_dir",
                "bag_std::os_fs::fs::create_dir",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "create_dir_all",
                "bag_std::os_fs::fs::create_dir_all",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "remove_file",
                "bag_std::os_fs::fs::remove_file",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "remove_dir_all",
                "bag_std::os_fs::fs::remove_dir_all",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "copy",
                "bag_std::os_fs::fs::copy",
                vec![
                    StdParamSpec::shared("src", BirType::Str),
                    StdParamSpec::shared("dst", BirType::Str),
                ],
                BirType::I64,
                io_err.clone(),
            ),
            fn_spec(
                "rename",
                "bag_std::os_fs::fs::rename",
                vec![
                    StdParamSpec::shared("src", BirType::Str),
                    StdParamSpec::shared("dst", BirType::Str),
                ],
                BirType::Unit,
                io_err.clone(),
            ),
            fn_spec(
                "read_dir",
                "bag_std::os_fs::fs::read_dir",
                vec![StdParamSpec::shared("path", BirType::Str)],
                list_str.clone(),
                io_err.clone(),
            ),
            fn_spec(
                "walk",
                "bag_std::os_fs::fs::walk",
                vec![StdParamSpec::shared("path", BirType::Str)],
                list_str,
                io_err.clone(),
            ),
            fn_spec(
                "is_file",
                "bag_std::os_fs::fs::is_file",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Bool,
                None,
            ),
            fn_spec(
                "is_dir",
                "bag_std::os_fs::fs::is_dir",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::Bool,
                None,
            ),
            fn_spec(
                "file_size",
                "bag_std::os_fs::fs::file_size",
                vec![StdParamSpec::shared("path", BirType::Str)],
                BirType::I64,
                io_err,
            ),
            fn_spec(
                "temp_dir",
                "bag_std::os_fs::fs::temp_dir",
                vec![],
                BirType::Str,
                None,
            ),
            fn_spec(
                "eprint",
                "bag_std::os_fs::fs::eprint",
                vec![StdParamSpec::shared("msg", BirType::Str)],
                BirType::Unit,
                None,
            ),
        ],
        consts: Vec::new(),
    }
}

fn register_env() -> StdModuleSpec {
    let io_err = Some(ty_named("IoError", vec![]));

    StdModuleSpec {
        name: "env".to_owned(),
        rust_module: "bag_std::os_fs::env".to_owned(),
        types: Vec::new(),
        functions: vec![
            fn_spec(
                "args",
                "bag_std::os_fs::env::args",
                vec![],
                BirType::list(BirType::Str),
                None,
            ),
            fn_spec(
                "var",
                "bag_std::os_fs::env::var",
                vec![StdParamSpec::shared("key", BirType::Str)],
                BirType::option(BirType::Str),
                None,
            ),
            fn_spec(
                "set_var",
                "bag_std::os_fs::env::set_var",
                vec![
                    StdParamSpec::shared("key", BirType::Str),
                    StdParamSpec::shared("val", BirType::Str),
                ],
                BirType::Unit,
                None,
            ),
            fn_spec(
                "remove_var",
                "bag_std::os_fs::env::remove_var",
                vec![StdParamSpec::shared("key", BirType::Str)],
                BirType::Unit,
                None,
            ),
            fn_spec(
                "vars",
                "bag_std::os_fs::env::vars",
                vec![],
                BirType::dict(BirType::Str, BirType::Str),
                None,
            ),
            fn_spec(
                "current_dir",
                "bag_std::os_fs::env::current_dir",
                vec![],
                BirType::Str,
                io_err,
            ),
            fn_spec(
                "home_dir",
                "bag_std::os_fs::env::home_dir",
                vec![],
                BirType::option(BirType::Str),
                None,
            ),
        ],
        consts: Vec::new(),
    }
}

fn register_os() -> StdModuleSpec {
    StdModuleSpec {
        name: "os".to_owned(),
        rust_module: "bag_std::os_fs::os".to_owned(),
        types: Vec::new(),
        functions: vec![
            fn_spec(
                "platform",
                "bag_std::os_fs::os::platform",
                vec![],
                BirType::Str,
                None,
            ),
            fn_spec(
                "arch",
                "bag_std::os_fs::os::arch",
                vec![],
                BirType::Str,
                None,
            ),
            fn_spec(
                "pid",
                "bag_std::os_fs::os::pid",
                vec![],
                BirType::I32,
                None,
            ),
            fn_spec(
                "exit",
                "bag_std::os_fs::os::exit",
                vec![StdParamSpec::owned("code", BirType::I32)],
                BirType::Unit,
                None,
            ),
            fn_spec(
                "cpus",
                "bag_std::os_fs::os::cpus",
                vec![],
                BirType::I32,
                None,
            ),
        ],
        consts: Vec::new(),
    }
}

fn register_process() -> StdModuleSpec {
    let proc_err = Some(ty_named("ProcessError", vec![]));
    let out_ty = ty_named("ProcessOutput", vec![]);

    let mut out_spec = StdTypeSpec::new("ProcessOutput", "bag_std::os_fs::process::BagProcessOutput");
    out_spec.fields = vec![
        StdFieldSpec::new("status", BirType::I32),
        StdFieldSpec::new("success", BirType::Bool),
        StdFieldSpec::new("stdout", BirType::Str),
        StdFieldSpec::new("stderr", BirType::Str),
    ];
    out_spec.methods = vec![
        method_spec("status", vec![], BirType::I32, None),
        method_spec("success", vec![], BirType::Bool, None),
        method_spec("stdout", vec![], BirType::Str, None),
        method_spec("stderr", vec![], BirType::Str, None),
    ];

    StdModuleSpec {
        name: "process".to_owned(),
        rust_module: "bag_std::os_fs::process".to_owned(),
        types: vec![out_spec],
        functions: vec![
            fn_spec(
                "run",
                "bag_std::os_fs::process::run",
                vec![
                    StdParamSpec::shared("program", BirType::Str),
                    StdParamSpec::shared("args", BirType::list(BirType::Str)),
                ],
                out_ty.clone(),
                proc_err.clone(),
            ),
            fn_spec(
                "shell",
                "bag_std::os_fs::process::shell",
                vec![StdParamSpec::shared("cmd", BirType::Str)],
                out_ty,
                proc_err,
            ),
        ],
        consts: Vec::new(),
    }
}

fn register_time() -> StdModuleSpec {
    let duration_ty = ty_named("Duration", vec![]);
    let instant_ty = ty_named("Instant", vec![]);

    let mut duration_spec = StdTypeSpec::new("Duration", "bag_std::os_fs::time::BagDuration");
    duration_spec.is_copy = true;
    duration_spec.static_methods = vec![
        static_method_spec(
            "from_millis",
            vec![StdParamSpec::owned("ms", BirType::I64)],
            duration_ty.clone(),
            None,
        ),
        static_method_spec(
            "from_secs",
            vec![StdParamSpec::owned("s", BirType::I64)],
            duration_ty.clone(),
            None,
        ),
    ];
    duration_spec.methods = vec![
        method_spec("as_millis", vec![], BirType::I64, None),
        method_spec("as_secs_f64", vec![], BirType::F64, None),
    ];
    duration_spec.ops = vec![
        StdOpSpec {
            op: StdOpKind::Add,
            rhs_ty: Some(duration_ty.clone()),
            ret_ty: duration_ty.clone(),
            rust_fn: "os_fs::time::duration_add",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Sub,
            rhs_ty: Some(duration_ty.clone()),
            ret_ty: duration_ty.clone(),
            rust_fn: "os_fs::time::duration_sub",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::I32),
            ret_ty: duration_ty.clone(),
            rust_fn: "os_fs::time::duration_mul",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
        StdOpSpec {
            op: StdOpKind::Mul,
            rhs_ty: Some(BirType::I32),
            ret_ty: duration_ty.clone(),
            rust_fn: "os_fs::time::duration_rmul",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::Owned,
            reverse: true,
        },
        StdOpSpec {
            op: StdOpKind::Div,
            rhs_ty: Some(BirType::I32),
            ret_ty: duration_ty.clone(),
            rust_fn: "os_fs::time::duration_div",
            lhs_mode: BorrowMode::Owned,
            rhs_mode: BorrowMode::Owned,
            reverse: false,
        },
    ];

    let mut instant_spec = StdTypeSpec::new("Instant", "bag_std::os_fs::time::BagInstant");
    instant_spec.is_copy = true;
    instant_spec.static_methods = vec![static_method_spec(
        "now",
        vec![],
        instant_ty,
        None,
    )];
    instant_spec.methods = vec![
        method_spec("elapsed_ms", vec![], BirType::I64, None),
        method_spec("elapsed", vec![], duration_ty.clone(), None),
    ];

    StdModuleSpec {
        name: "time".to_owned(),
        rust_module: "bag_std::os_fs::time".to_owned(),
        types: vec![duration_spec, instant_spec],
        functions: vec![
            fn_spec(
                "sleep_ms",
                "bag_std::os_fs::time::sleep_ms",
                vec![StdParamSpec::owned("ms", BirType::I64)],
                BirType::Unit,
                None,
            ),
            fn_spec(
                "sleep",
                "bag_std::os_fs::time::sleep",
                vec![StdParamSpec::owned("d", duration_ty)],
                BirType::Unit,
                None,
            ),
            fn_spec(
                "unix_timestamp_secs",
                "bag_std::os_fs::time::unix_timestamp_secs",
                vec![],
                BirType::I64,
                None,
            ),
            fn_spec(
                "unix_timestamp_ms",
                "bag_std::os_fs::time::unix_timestamp_ms",
                vec![],
                BirType::I64,
                None,
            ),
        ],
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::StdRegistry;

    #[test]
    fn registers_os_fs_modules_and_merges_fs_with_core() {
        let reg = StdRegistry::global();

        for name in [
            "read",
            "write",
            "exists",
            "append",
            "read_lines",
            "create_dir",
            "create_dir_all",
            "remove_file",
            "remove_dir_all",
            "copy",
            "rename",
            "read_dir",
            "walk",
            "is_file",
            "is_dir",
            "file_size",
            "temp_dir",
            "eprint",
        ] {
            assert!(reg.find_fn("fs", name).is_some(), "missing std.fs.{name}");
        }

        assert!(reg.find_static_method("Path", "new").is_some());
        for m in [
            "join",
            "parent",
            "file_name",
            "stem",
            "extension",
            "exists",
            "is_file",
            "is_dir",
            "as_str",
            "with_extension",
        ] {
            assert!(reg.find_method("Path", m).is_some(), "missing Path.{m}");
        }

        for f in [
            "args",
            "var",
            "set_var",
            "remove_var",
            "vars",
            "current_dir",
            "home_dir",
        ] {
            assert!(reg.find_fn("env", f).is_some(), "missing std.env.{f}");
        }
        for f in ["platform", "arch", "pid", "exit", "cpus"] {
            assert!(reg.find_fn("os", f).is_some(), "missing std.os.{f}");
        }

        assert!(reg.find_fn("process", "run").is_some());
        assert!(reg.find_fn("process", "shell").is_some());
        for field in ["status", "success", "stdout", "stderr"] {
            assert!(
                reg.find_field("ProcessOutput", field).is_some(),
                "missing ProcessOutput.{field}"
            );
            assert!(
                reg.find_method("ProcessOutput", field).is_some(),
                "missing ProcessOutput.{field}()"
            );
        }

        assert!(reg.find_static_method("Duration", "from_millis").is_some());
        assert!(reg.find_static_method("Duration", "from_secs").is_some());
        assert!(reg.find_method("Duration", "as_millis").is_some());
        assert!(reg.find_method("Duration", "as_secs_f64").is_some());
        assert!(reg.find_static_method("Instant", "now").is_some());
        assert!(reg.find_method("Instant", "elapsed_ms").is_some());
        assert!(reg.find_method("Instant", "elapsed").is_some());
        for f in [
            "sleep_ms",
            "sleep",
            "unix_timestamp_secs",
            "unix_timestamp_ms",
        ] {
            assert!(reg.find_fn("time", f).is_some(), "missing std.time.{f}");
        }
    }
}
