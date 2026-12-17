//! Runtime implementation of `std.sync_net`: domain registry: `std.sync` (`channel`, `Sender`, `Receiver`,
//! `AtomicInt`, `AtomicBool`, `Barrier`) and `std.net` (`TcpListener`, `TcpStream`, `UdpSocket`).

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_named, ty_param, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec, StdTypeSpec,
};

/// Returns domain module specifications owned by `sync_net` module.
pub fn register() -> Vec<StdModuleSpec> {
    vec![register_sync(), register_net()]
}

fn register_sync() -> StdModuleSpec {
    let t = ty_param(0, "T");
    let io_err = ty_named("IoError", vec![]);
    let sender_t = ty_named("Sender", vec![t.clone()]);
    let receiver_t = ty_named("Receiver", vec![t.clone()]);

    // Sender[T]
    let mut sender_spec = StdTypeSpec::new("Sender", "bag_std::sync_net::BagSender");
    sender_spec.type_params = vec!["T".to_owned()];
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
    ];

    // Receiver[T]
    let mut receiver_spec = StdTypeSpec::new("Receiver", "bag_std::sync_net::BagReceiver");
    receiver_spec.type_params = vec!["T".to_owned()];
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
            ret_ty: t.clone(),
            err_ty: Some(io_err),
        },
        StdMethodSpec {
            name: "try_recv".to_owned(),
            rust_name: "try_recv".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Option(Box::new(t)),
            err_ty: None,
        },
    ];

    // AtomicInt
    let atomic_int_ty = ty_named("AtomicInt", vec![]);
    let mut atomic_int_spec = StdTypeSpec::new("AtomicInt", "bag_std::sync_net::BagAtomicInt");
    atomic_int_spec.static_methods = vec![StdMethodSpec {
        name: "new".to_owned(),
        rust_name: "new".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::owned("v", BirType::I32)],
        ret_ty: atomic_int_ty,
        err_ty: None,
    }];
    atomic_int_spec.methods = vec![
        StdMethodSpec {
            name: "load".to_owned(),
            rust_name: "load".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "store".to_owned(),
            rust_name: "store".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("v", BirType::I32)],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
        StdMethodSpec {
            name: "fetch_add".to_owned(),
            rust_name: "fetch_add".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("delta", BirType::I32)],
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "fetch_sub".to_owned(),
            rust_name: "fetch_sub".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("delta", BirType::I32)],
            ret_ty: BirType::I32,
            err_ty: None,
        },
        StdMethodSpec {
            name: "swap".to_owned(),
            rust_name: "swap".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("v", BirType::I32)],
            ret_ty: BirType::I32,
            err_ty: None,
        },
    ];

    // AtomicBool
    let atomic_bool_ty = ty_named("AtomicBool", vec![]);
    let mut atomic_bool_spec = StdTypeSpec::new("AtomicBool", "bag_std::sync_net::BagAtomicBool");
    atomic_bool_spec.static_methods = vec![StdMethodSpec {
        name: "new".to_owned(),
        rust_name: "new".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::owned("v", BirType::Bool)],
        ret_ty: atomic_bool_ty,
        err_ty: None,
    }];
    atomic_bool_spec.methods = vec![
        StdMethodSpec {
            name: "load".to_owned(),
            rust_name: "load".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Bool,
            err_ty: None,
        },
        StdMethodSpec {
            name: "store".to_owned(),
            rust_name: "store".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("v", BirType::Bool)],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
        StdMethodSpec {
            name: "swap".to_owned(),
            rust_name: "swap".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("v", BirType::Bool)],
            ret_ty: BirType::Bool,
            err_ty: None,
        },
    ];

    // Barrier
    let barrier_ty = ty_named("Barrier", vec![]);
    let mut barrier_spec = StdTypeSpec::new("Barrier", "bag_std::sync_net::BagBarrier");
    barrier_spec.static_methods = vec![StdMethodSpec {
        name: "new".to_owned(),
        rust_name: "new".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::owned("n", BirType::I32)],
        ret_ty: barrier_ty,
        err_ty: None,
    }];
    barrier_spec.methods = vec![StdMethodSpec {
        name: "wait".to_owned(),
        rust_name: "wait".to_owned(),
        receiver_mode: BorrowMode::SharedRef,
        type_params: Vec::new(),
        params: Vec::new(),
        ret_ty: BirType::Bool,
        err_ty: None,
    }];

    StdModuleSpec {
        name: "sync".to_owned(),
        rust_module: "bag_std::sync_net".to_owned(),
        types: vec![
            sender_spec,
            receiver_spec,
            atomic_int_spec,
            atomic_bool_spec,
            barrier_spec,
        ],
        functions: vec![StdFnSpec {
            name: "channel".to_owned(),
            rust_path: "bag_std::sync_net::channel".to_owned(),
            type_params: vec!["T".to_owned()],
            params: Vec::new(),
            ret_ty: BirType::Tuple(vec![sender_t, receiver_t]),
            err_ty: None,
        }],
        consts: Vec::new(),
    }
}

fn register_net() -> StdModuleSpec {
    let net_err = ty_named("NetError", vec![]);
    let listener_ty = ty_named("TcpListener", vec![]);
    let stream_ty = ty_named("TcpStream", vec![]);
    let udp_ty = ty_named("UdpSocket", vec![]);

    // TcpListener
    let mut listener_spec = StdTypeSpec::new("TcpListener", "bag_std::sync_net::BagTcpListener");
    listener_spec.is_clone = false;
    listener_spec.static_methods = vec![StdMethodSpec {
        name: "bind".to_owned(),
        rust_name: "bind".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("addr", BirType::Str)],
        ret_ty: listener_ty,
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
            ret_ty: stream_ty.clone(),
            err_ty: Some(net_err.clone()),
        },
    ];

    // TcpStream
    let mut stream_spec = StdTypeSpec::new("TcpStream", "bag_std::sync_net::BagTcpStream");
    stream_spec.is_clone = false;
    stream_spec.static_methods = vec![StdMethodSpec {
        name: "connect".to_owned(),
        rust_name: "connect".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("addr", BirType::Str)],
        ret_ty: stream_ty,
        err_ty: Some(net_err.clone()),
    }];
    stream_spec.methods = vec![
        StdMethodSpec {
            name: "write_str".to_owned(),
            rust_name: "write_str".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("data", BirType::Str)],
            ret_ty: BirType::I32,
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "read_to_string".to_owned(),
            rust_name: "read_to_string".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "read_line".to_owned(),
            rust_name: "read_line".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Str,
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
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "set_read_timeout_ms".to_owned(),
            rust_name: "set_read_timeout_ms".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("ms", BirType::I64)],
            ret_ty: BirType::Unit,
            err_ty: Some(net_err.clone()),
        },
    ];

    // UdpSocket
    let mut udp_spec = StdTypeSpec::new("UdpSocket", "bag_std::sync_net::BagUdpSocket");
    udp_spec.is_clone = false;
    udp_spec.static_methods = vec![StdMethodSpec {
        name: "bind".to_owned(),
        rust_name: "bind".to_owned(),
        receiver_mode: BorrowMode::Owned,
        type_params: Vec::new(),
        params: vec![StdParamSpec::shared("addr", BirType::Str)],
        ret_ty: udp_ty,
        err_ty: Some(net_err.clone()),
    }];
    udp_spec.methods = vec![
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
            name: "send_to".to_owned(),
            rust_name: "send_to".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("data", BirType::Str),
                StdParamSpec::shared("addr", BirType::Str),
            ],
            ret_ty: BirType::I32,
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "recv_from_str".to_owned(),
            rust_name: "recv_from_str".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: BirType::Tuple(vec![BirType::Str, BirType::Str]),
            err_ty: Some(net_err.clone()),
        },
        StdMethodSpec {
            name: "set_read_timeout_ms".to_owned(),
            rust_name: "set_read_timeout_ms".to_owned(),
            receiver_mode: BorrowMode::SharedRef,
            type_params: Vec::new(),
            params: vec![StdParamSpec::owned("ms", BirType::I64)],
            ret_ty: BirType::Unit,
            err_ty: Some(net_err),
        },
    ];

    StdModuleSpec {
        name: "net".to_owned(),
        rust_module: "bag_std::sync_net".to_owned(),
        types: vec![listener_spec, stream_spec, udp_spec],
        functions: Vec::new(),
        consts: Vec::new(),
    }
}
