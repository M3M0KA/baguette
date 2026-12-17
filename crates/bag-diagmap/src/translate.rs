//! Translates `rustc` error codes and messages into Baguette-phrased [`Diagnostic`]s.

use bag_diag::{codes, DiagCode, Diagnostic, Severity};

/// Translated Baguette diagnostic header and guidance produced from a `rustc` message.
pub(crate) struct TranslatedMessage {
    pub code: DiagCode,
    pub message: String,
    pub help: Option<String>,
    pub rustc_note: Option<String>,
}

/// Translates a `rustc` diagnostic code and raw message into clear Baguette phrasing.
pub(crate) fn translate_rustc_error(
    rustc_code: Option<&str>,
    raw_message: &str,
    severity: Severity,
) -> TranslatedMessage {
    let Some(code) = rustc_code else {
        return TranslatedMessage {
            code: codes::E0501,
            message: raw_message.to_owned(),
            help: None,
            rustc_note: None,
        };
    };

    if severity != Severity::Error {
        return TranslatedMessage {
            code: codes::E0501,
            message: raw_message.to_owned(),
            help: None,
            rustc_note: Some(format!("reported by rustc [{code}]")),
        };
    }

    match code {
        "E0382" => {
            let subject = extract_backtick_ident(raw_message);
            let message = match subject {
                Some(name) => format!("value `{name}` used after being moved"),
                None => "value used after being moved".to_owned(),
            };
            TranslatedMessage {
                code: codes::E0501,
                message,
                help: Some(
                    "clone the value before moving it, or pass a borrow instead of moving"
                        .to_owned(),
                ),
                rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
            }
        }
        "E0502" => TranslatedMessage {
            code: codes::E0501,
            message: "cannot mutably borrow value while a shared borrow is still active".to_owned(),
            help: Some(
                "finish using the shared borrow before mutating, or split the borrow".to_owned(),
            ),
            rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
        },
        "E0499" => TranslatedMessage {
            code: codes::E0501,
            message: "cannot mutably borrow value more than once at the same time".to_owned(),
            help: Some(
                "ensure the previous mutable borrow is no longer used before borrowing mutably again"
                    .to_owned(),
            ),
            rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
        },
        "E0277" => {
            if is_send_sync_error(raw_message) {
                TranslatedMessage {
                    code: codes::E0403,
                    message: "value is not thread-safe (`Send`/`Sync`) and cannot be shared across `spawn`"
                        .to_owned(),
                    help: Some(
                        "use `shared[T]` or thread-safe types (`Arc`/`Mutex`) when sharing values across `spawn`"
                            .to_owned(),
                    ),
                    rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
                }
            } else {
                let message = translate_trait_message(raw_message);
                TranslatedMessage {
                    code: codes::E0501,
                    message,
                    help: Some(
                        "check that the type implements the required protocol or trait bound"
                            .to_owned(),
                    ),
                    rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
                }
            }
        }
        "E0308" => {
            let message = translate_type_mismatch(raw_message);
            TranslatedMessage {
                code: codes::E0501,
                message,
                help: Some("ensure both sides have matching Baguette types".to_owned()),
                rustc_note: Some(format!("rustc [{code}]: {raw_message}")),
            }
        }
        _ => TranslatedMessage {
            code: codes::E0501,
            message: format!("backend compilation error: {raw_message}"),
            help: None,
            rustc_note: Some(format!("rustc [{code}]")),
        },
    }
}

/// Translates common `rustc` span label messages into Baguette-friendly wording.
pub(crate) fn translate_span_label(raw_label: &str) -> String {
    match raw_label {
        "value borrowed here after move" => "value used here after move".to_owned(),
        "immutable borrow occurs here" => "shared borrow occurs here".to_owned(),
        "immutable borrow later used here" => "shared borrow still in use here".to_owned(),
        _ => raw_label.to_owned(),
    }
}

/// Builds a [`Diagnostic`] with the right severity and optional translated code.
pub(crate) fn build_base_diagnostic(
    severity: Severity,
    rustc_code: Option<&str>,
    raw_message: &str,
) -> (Diagnostic, Option<String>) {
    let translated = translate_rustc_error(rustc_code, raw_message, severity);
    let mut diag = match severity {
        Severity::Error => Diagnostic::error(translated.code, translated.message),
        Severity::Warning => Diagnostic::warning(translated.message),
        Severity::Lint => Diagnostic::warning(translated.message),
        Severity::Note => Diagnostic::note(translated.message),
    };
    if let Some(note) = translated.rustc_note {
        diag = diag.with_note(note);
    }
    (diag, translated.help)
}

fn is_send_sync_error(msg: &str) -> bool {
    msg.contains("`Send`")
        || msg.contains("`Sync`")
        || msg.contains("Send` is not implemented")
        || msg.contains("Sync` is not implemented")
        || msg.contains("cannot be sent between threads")
        || msg.contains("cannot be shared between threads")
}

fn translate_trait_message(raw: &str) -> String {
    if raw.contains("the trait bound") {
        let cleaned = normalize_rust_types(raw);
        format!("protocol or trait requirement not satisfied: {cleaned}")
    } else {
        format!(
            "protocol or trait requirement not satisfied: {}",
            normalize_rust_types(raw)
        )
    }
}

fn translate_type_mismatch(raw: &str) -> String {
    let cleaned = normalize_rust_types(raw);
    if cleaned.starts_with("mismatched types") {
        format!("type mismatch ({cleaned})")
    } else {
        format!("type mismatch: {cleaned}")
    }
}

fn normalize_rust_types(s: &str) -> String {
    s.replace("`i32`", "`int`")
        .replace("`String`", "`str`")
        .replace("`&str`", "`str`")
}

fn extract_backtick_ident(msg: &str) -> Option<&str> {
    let start = msg.find('`')?;
    let rest = &msg[start + 1..];
    let end = rest.find('`')?;
    Some(&rest[..end])
}
