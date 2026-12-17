//! Runtime implementation of `std.async_rt`: domain registry: `std.async` runtime, timers, channels & async TCP.
//!
//! Registers `std.async` functions (`block_on`, `spawn_task`, `sleep_ms`, `yield_now`, `join_all`,
//! `timeout_ms`, `worker_threads`, `async_channel`) and types (`Task[T]` with
//! `future_output: Some(T)`, `AsyncSender[T]`, `AsyncReceiver[T]`, `AsyncTcpListener`,
//! `AsyncTcpStream`).

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_named, ty_param, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec, StdTypeSpec,
};

/// Returns domain module specifications owned by `async_rt` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![register_async()]
}

fn register_async() -> StdModuleSpec {
    let t = ty_param(0, "T");
    let io_err = ty_named("IoError", vec![]);
    let net_err = ty_named("NetError", vec![]);

    let task_t = ty_named("Task", vec![t.clone()]);
    let sender_t = ty_named("AsyncSender", vec![t.clone()]);
    let receiver_t = ty_named("AsyncReceiver", vec![t.clone()]);
    let listener_ty = ty_named("AsyncTcpListener", vec![]);
    let stream_ty = ty_named("AsyncTcpStream", vec![]);

    // Task[T] — awaitable handle returned by `spawn_task`
    let mut task_spec = StdTypeSpec::new("Task", "bag_std::async_rt::Task");
    task_spec.type_params = vec!["T".to_owned()];
    task_spec.is_copy = false;
    task_spec.is_clone = false;
    task_spec.is_debug = true;
    task_spec.is_send = true;
    task_spec.future_output = Some(t.clone());
    task_spec.methods = vec![StdMethodSpec {
        name: "is_finished".to_owned(),
        rust_name: "is_finished".to_owned(),
        receiver_mode: BorrowMode::SharedRef,
        type_params: Vec::new(),
        params: Vec::new(),
        ret_ty: BirType::Bool,
        err_ty: None,
    }];

    // AsyncSender[T] — Clone + Debug + Send
    let mut sender_spec = StdTypeSpec::new("AsyncSender", "bag_std::async_rt::AsyncSender");
    sender_spec.type_params = vec!["T".to_owned()];
    sender_spec.is_copy = false;
    sender_spec.is_clone = true;
    sender_spec.is_debug = true;
    sender_spec.is_send = true;
    sender_spec.methods = vec![
        StdMethodSpec {
            name: "send".to_owned(),
            rust_name: "send".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("val", t.clone())],
            ret_ty: BirType::future(BirType::Unit),
            err_ty: Some(io_err.clone()),
        },
        StdMethodSpec {
            name: "try_send".to_owned(),
            rust_name: "try_send".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("val", t.clone())],
            ret_ty: BirType::Unit,
            err_ty: Some(io_err.clone()),
        },
        StdMethodSpec {
            name: "clone_sender".to_owned(),
            rust_name: "clone_sender".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: sender_t.clone(),
            err_ty: None,
        },
        StdMethodSpec {
            name: "close".to_owned(),
            rust_name: "close".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Unit,
            err_ty: None,
        },
    ];

    // AsyncReceiver[T] — Debug + Send, non-Clone
    let mut receiver_spec = StdTypeSpec::new("AsyncReceiver", "bag_std::async_rt::AsyncReceiver");
    receiver_spec.type_params = vec!["T".to_owned()];
    receiver_spec.is_copy = false;
    receiver_spec.is_clone = false;
    receiver_spec.is_debug = true;
    receiver_spec.is_send = true;
    receiver_spec.methods = vec![
        StdMethodSpec {
            name: "recv".to_owned(),
            rust_name: "recv".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::future(t.clone()),
            err_ty: Some(io_err.clone()),
        },
        StdMethodSpec {
            name: "try_recv".to_owned(),
            rust_name: "try_recv".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Option(Box::new(t.clone())),
            err_ty: None,
        },
    ];

    // AsyncTcpListener — Debug + Send, non-Clone
    let mut listener_spec =
        StdTypeSpec::new("AsyncTcpListener", "bag_std::async_rt::AsyncTcpListener");
    listener_spec.is_copy = false;
    listener_spec.is_clone = false;
    listener_spec.is_debug = true;
    listener_spec.is_send = true;
    listener_spec.static_methods = vec![StdMethodSpec {
        name: "bind".to_owned(),
        rust_name: "bind".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("addr", BirType::Str)],
        ret_ty: BirType::future(listener_ty),
        err_ty: Some(net_err.clone()),
    }];
    listener_spec.methods = vec![
        StdMethodSpec {
            name: "local_addr".to_owned(),
            rust_name: "local_addr".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "accept".to_owned(),
            rust_name: "accept".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::future(stream_ty.clone()),
            err_ty: Some(net_err.clone()),
        },
    ];

    // AsyncTcpStream — Debug + Send, non-Clone
    let mut stream_spec = StdTypeSpec::new("AsyncTcpStream", "bag_std::async_rt::AsyncTcpStream");
    stream_spec.is_copy = false;
    stream_spec.is_clone = false;
    stream_spec.is_debug = true;
    stream_spec.is_send = true;
    stream_spec.static_methods = vec![StdMethodSpec {
        name: "connect".to_owned(),
        rust_name: "connect".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("addr", BirType::Str)],
        ret_ty: BirType::future(stream_ty),
        err_ty: Some(net_err.clone()),
    }];
    stream_spec.methods = vec![
        StdMethodSpec {
            name: "write_str".to_owned(),
            rust_name: "write_str".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("data", BirType::Str)],
            ret_ty: BirType::future(BirType::I32),
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "read_to_string".to_owned(),
            rust_name: "read_to_string".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::future(BirType::Str),
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "shutdown_write".to_owned(),
            rust_name: "shutdown_write".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Unit,
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "peer_addr".to_owned(),
            rust_name: "peer_addr".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: Some(net_err),
        },
    ];

    StdModuleSpec {
        name: "async".to_owned(),
        rust_module: "bag_std::async_rt".to_owned(),
        types: vec![
            task_spec,
            sender_spec,
            receiver_spec,
            listener_spec,
            stream_spec,
        ],
        functions: vec![
            StdFnSpec {
                name: "block_on".to_owned(),
                rust_path: "bag_std::async_rt::block_on".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![StdParamSpec::owned("fut", BirType::future(t.clone()))],
                ret_ty: t.clone(),
                err_ty: None,
            },
            StdFnSpec {
                name: "spawn_task".to_owned(),
                rust_path: "bag_std::async_rt::spawn_task".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![StdParamSpec::owned("fut", BirType::future(t.clone()))],
                ret_ty: task_t.clone(),
                err_ty: None,
            },
            StdFnSpec {
                name: "sleep_ms".to_owned(),
                rust_path: "bag_std::async_rt::sleep_ms".to_owned(),
                type_params: Vec::new(),
                params: vec![StdParamSpec::owned("ms", BirType::I64)],
                ret_ty: BirType::future(BirType::Unit),
                err_ty: None,
            },
            StdFnSpec {
                name: "yield_now".to_owned(),
                rust_path: "bag_std::async_rt::yield_now".to_owned(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret_ty: BirType::future(BirType::Unit),
                err_ty: None,
            },
            StdFnSpec {
                name: "join_all".to_owned(),
                rust_path: "bag_std::async_rt::join_all".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![StdParamSpec::owned(
                    "tasks",
                    BirType::List(Box::new(task_t)),
                )],
                ret_ty: BirType::future(BirType::List(Box::new(t.clone()))),
                err_ty: None,
            },
            StdFnSpec {
                name: "timeout_ms".to_owned(),
                rust_path: "bag_std::async_rt::timeout_ms".to_owned(),
                type_params: vec!["T".to_owned()],
                params: vec![
                    StdParamSpec::owned("ms", BirType::I64),
                    StdParamSpec::owned("fut", BirType::future(t.clone())),
                ],
                ret_ty: BirType::future(t),
                err_ty: Some(io_err),
            },
            StdFnSpec {
                name: "worker_threads".to_owned(),
                rust_path: "bag_std::async_rt::worker_threads".to_owned(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret_ty: BirType::I32,
                err_ty: None,
            },
            StdFnSpec {
                name: "async_channel".to_owned(),
                rust_path: "bag_std::async_rt::async_channel".to_owned(),
                type_params: vec!["T".to_owned()],
                params: Vec::new(),
                ret_ty: BirType::Tuple(vec![sender_t, receiver_t]),
                err_ty: None,
            },
        ],
        consts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::StdRegistry;
    use bag_bir::BirType;

    #[test]
    fn async_module_is_registered_with_expected_api() {
        let reg = StdRegistry::global();
        let m = reg.get_module("async").expect("std.async registered");
        assert_eq!(m.rust_module, "bag_std::async_rt");

        for fn_name in [
            "block_on",
            "spawn_task",
            "sleep_ms",
            "yield_now",
            "join_all",
            "timeout_ms",
            "worker_threads",
            "async_channel",
        ] {
            assert!(
                reg.find_fn("async", fn_name).is_some(),
                "missing std.async.{fn_name}"
            );
        }

        let task = reg.find_type("Task").expect("Task registered");
        assert!(!task.is_clone);
        assert!(task.is_send);
        assert!(task.future_output.is_some());

        let sender = reg.find_type("AsyncSender").expect("AsyncSender");
        assert!(sender.is_clone);
        assert!(sender.is_send);
        assert!(reg.find_method("AsyncSender", "send").is_some());

        let receiver = reg.find_type("AsyncReceiver").expect("AsyncReceiver");
        assert!(!receiver.is_clone);
        assert!(receiver.is_send);
        assert!(reg.find_method("AsyncReceiver", "recv").is_some());

        let listener = reg.find_type("AsyncTcpListener").expect("AsyncTcpListener");
        assert!(!listener.is_clone);
        assert!(reg.find_static_method("AsyncTcpListener", "bind").is_some());
        assert!(reg.find_method("AsyncTcpListener", "local_addr").is_some());
        assert!(reg.find_method("AsyncTcpListener", "accept").is_some());

        let stream = reg.find_type("AsyncTcpStream").expect("AsyncTcpStream");
        assert!(!stream.is_clone);
        assert!(reg
            .find_static_method("AsyncTcpStream", "connect")
            .is_some());
        assert!(reg.find_method("AsyncTcpStream", "write_str").is_some());
        assert!(reg
            .find_method("AsyncTcpStream", "read_to_string")
            .is_some());
        assert!(reg
            .find_method("AsyncTcpStream", "shutdown_write")
            .is_some());

        let wt = reg.find_fn("async", "worker_threads").unwrap();
        assert_eq!(wt.ret_ty, BirType::I32);
    }
}
