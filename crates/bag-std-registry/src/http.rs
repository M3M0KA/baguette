//! Runtime implementation of `std.http`: domain registry: `std.http` (HTTP/1.1 client & threaded server).

use bag_bir::{BirType, BorrowMode};

use crate::{
    ty_fn, ty_named, StdFieldSpec, StdFnSpec, StdMethodSpec, StdModuleSpec, StdParamSpec,
    StdTypeSpec,
};

fn method_spec(
    name: &str,
    receiver_mode: BorrowMode,
    params: Vec<StdParamSpec>,
    ret_ty: BirType,
    err_ty: Option<BirType>,
) -> StdMethodSpec {
    StdMethodSpec {
        name: name.to_owned(),
        rust_name: name.to_owned(),
        receiver_mode,
        type_params: Vec::new(),
        params,
        ret_ty,
        err_ty,
    }
}

/// Returns domain module specifications owned by `http` module.
pub fn register() -> Vec<StdModuleSpec> {
    let str_dict = BirType::dict(BirType::Str, BirType::Str);
    let req_ty = ty_named("Request", vec![]);
    let resp_ty = ty_named("Response", vec![]);
    let server_ty = ty_named("Server", vec![]);
    let http_err = ty_named("HttpError", vec![]);

    let request_spec = StdTypeSpec {
        fields: vec![
            StdFieldSpec::new("method", BirType::Str),
            StdFieldSpec::new("path", BirType::Str),
            StdFieldSpec::new("query", BirType::Str),
            StdFieldSpec::new("body", BirType::Str),
            StdFieldSpec::new("headers", str_dict.clone()),
        ],
        methods: vec![
            method_spec(
                "header",
                BorrowMode::SharedRef,
                vec![StdParamSpec::shared("name", BirType::Str)],
                BirType::option(BirType::Str),
                None,
            ),
            method_spec(
                "query_param",
                BorrowMode::SharedRef,
                vec![StdParamSpec::shared("name", BirType::Str)],
                BirType::option(BirType::Str),
                None,
            ),
        ],
        ..StdTypeSpec::new("Request", "bag_std::http::Request")
    };

    let response_spec = StdTypeSpec {
        fields: vec![
            StdFieldSpec::new("status", BirType::I32),
            StdFieldSpec::new("body", BirType::Str),
            StdFieldSpec::new("headers", str_dict.clone()),
        ],
        static_methods: vec![
            method_spec(
                "ok",
                BorrowMode::Owned,
                vec![StdParamSpec::shared("body", BirType::Str)],
                resp_ty.clone(),
                None,
            ),
            method_spec(
                "json",
                BorrowMode::Owned,
                vec![StdParamSpec::shared("body", BirType::Str)],
                resp_ty.clone(),
                None,
            ),
            method_spec(
                "text",
                BorrowMode::Owned,
                vec![
                    StdParamSpec::owned("status", BirType::I32),
                    StdParamSpec::shared("body", BirType::Str),
                ],
                resp_ty.clone(),
                None,
            ),
            method_spec(
                "not_found",
                BorrowMode::Owned,
                vec![StdParamSpec::shared("body", BirType::Str)],
                resp_ty.clone(),
                None,
            ),
        ],
        methods: vec![
            method_spec(
                "with_header",
                BorrowMode::SharedRef,
                vec![
                    StdParamSpec::shared("key", BirType::Str),
                    StdParamSpec::shared("value", BirType::Str),
                ],
                resp_ty.clone(),
                None,
            ),
            method_spec(
                "header",
                BorrowMode::SharedRef,
                vec![StdParamSpec::shared("key", BirType::Str)],
                BirType::option(BirType::Str),
                None,
            ),
            method_spec(
                "is_ok",
                BorrowMode::SharedRef,
                Vec::new(),
                BirType::Bool,
                None,
            ),
        ],
        ..StdTypeSpec::new("Response", "bag_std::http::Response")
    };

    let handler_ty = ty_fn(vec![req_ty], resp_ty.clone());
    let server_spec = StdTypeSpec {
        static_methods: vec![method_spec(
            "bind",
            BorrowMode::Owned,
            vec![StdParamSpec::shared("addr", BirType::Str)],
            server_ty,
            Some(http_err.clone()),
        )],
        methods: vec![
            method_spec(
                "local_addr",
                BorrowMode::SharedRef,
                Vec::new(),
                BirType::Str,
                None,
            ),
            method_spec(
                "get",
                BorrowMode::SharedRef,
                vec![
                    StdParamSpec::shared("path", BirType::Str),
                    StdParamSpec::static_fn("handler", handler_ty.clone()),
                ],
                BirType::Unit,
                None,
            ),
            method_spec(
                "post",
                BorrowMode::SharedRef,
                vec![
                    StdParamSpec::shared("path", BirType::Str),
                    StdParamSpec::static_fn("handler", handler_ty.clone()),
                ],
                BirType::Unit,
                None,
            ),
            method_spec(
                "route",
                BorrowMode::SharedRef,
                vec![
                    StdParamSpec::shared("method", BirType::Str),
                    StdParamSpec::shared("path", BirType::Str),
                    StdParamSpec::static_fn("handler", handler_ty),
                ],
                BirType::Unit,
                None,
            ),
            method_spec(
                "serve_one",
                BorrowMode::SharedRef,
                Vec::new(),
                BirType::Unit,
                Some(http_err.clone()),
            ),
            method_spec(
                "serve_n",
                BorrowMode::SharedRef,
                vec![StdParamSpec::owned("count", BirType::I32)],
                BirType::Unit,
                Some(http_err.clone()),
            ),
            method_spec(
                "serve",
                BorrowMode::SharedRef,
                Vec::new(),
                BirType::Unit,
                Some(http_err.clone()),
            ),
        ],
        ..StdTypeSpec::new("Server", "bag_std::http::Server")
    };

    let functions = vec![
        StdFnSpec {
            name: "get".to_owned(),
            rust_path: "bag_std::http::get".to_owned(),
            type_params: Vec::new(),
            params: vec![StdParamSpec::shared("url", BirType::Str)],
            ret_ty: resp_ty.clone(),
            err_ty: Some(http_err.clone()),
        },
        StdFnSpec {
            name: "post".to_owned(),
            rust_path: "bag_std::http::post".to_owned(),
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("url", BirType::Str),
                StdParamSpec::shared("body", BirType::Str),
            ],
            ret_ty: resp_ty.clone(),
            err_ty: Some(http_err.clone()),
        },
        StdFnSpec {
            name: "post_json".to_owned(),
            rust_path: "bag_std::http::post_json".to_owned(),
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("url", BirType::Str),
                StdParamSpec::shared("json_body", BirType::Str),
            ],
            ret_ty: resp_ty.clone(),
            err_ty: Some(http_err.clone()),
        },
        StdFnSpec {
            name: "request".to_owned(),
            rust_path: "bag_std::http::request".to_owned(),
            type_params: Vec::new(),
            params: vec![
                StdParamSpec::shared("method", BirType::Str),
                StdParamSpec::shared("url", BirType::Str),
                StdParamSpec::shared("body", BirType::Str),
                StdParamSpec::shared("headers", str_dict),
            ],
            ret_ty: resp_ty,
            err_ty: Some(http_err),
        },
    ];

    vec![StdModuleSpec {
        name: "http".to_owned(),
        rust_module: "bag_std::http".to_owned(),
        types: vec![request_spec, response_spec, server_spec],
        functions,
        consts: Vec::new(),
    }]
}

#[cfg(test)]
mod tests {
    use crate::StdRegistry;

    #[test]
    fn registers_http_module_types_and_static_handlers() {
        let reg = StdRegistry::global();
        let http = reg.get_module("http").expect("std.http registered");
        assert!(http.functions.iter().any(|f| f.name == "get"));
        assert!(http.functions.iter().any(|f| f.name == "post"));
        assert!(http.functions.iter().any(|f| f.name == "post_json"));
        assert!(http.functions.iter().any(|f| f.name == "request"));

        let req = reg.find_type("Request").expect("Request registered");
        assert!(req.is_clone && req.is_debug && req.is_send);
        assert!(reg.find_method("Request", "header").is_some());
        assert!(reg.find_method("Request", "query_param").is_some());

        let resp = reg.find_type("Response").expect("Response registered");
        assert!(resp.is_clone && resp.is_debug && resp.is_send);
        assert!(reg.find_static_method("Response", "ok").is_some());
        assert!(reg.find_static_method("Response", "json").is_some());
        assert!(reg.find_static_method("Response", "text").is_some());
        assert!(reg.find_static_method("Response", "not_found").is_some());
        assert!(reg.find_method("Response", "with_header").is_some());
        assert!(reg.find_method("Response", "header").is_some());
        assert!(reg.find_method("Response", "is_ok").is_some());

        let srv = reg.find_type("Server").expect("Server registered");
        assert!(srv.is_clone && srv.is_debug && srv.is_send);
        assert!(reg.find_static_method("Server", "bind").is_some());
        let get_route = reg.find_method("Server", "get").expect("Server.get");
        assert!(get_route.params[1].is_static_closure);
        let post_route = reg.find_method("Server", "post").expect("Server.post");
        assert!(post_route.params[1].is_static_closure);
        let custom_route = reg.find_method("Server", "route").expect("Server.route");
        assert!(custom_route.params[2].is_static_closure);
        assert!(reg.find_method("Server", "serve_one").is_some());
        assert!(reg.find_method("Server", "serve_n").is_some());
        assert!(reg.find_method("Server", "serve").is_some());
    }
}
