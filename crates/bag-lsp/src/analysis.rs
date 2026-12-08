//! Document store and live Baguette compiler frontend analysis pipeline.

use bag_ast::{AstArena, Module};
use bag_bir::BirModule;
use bag_diag::{Diagnostic, DiagnosticBag, LabelStyle, Severity};
use bag_ownership::OwnershipConfig;
use bag_resolve::ResolvedModule;
use bag_span::{FileId, SourceFile};
use bag_types::TypedModule;

use crate::json::JsonValue;
use crate::position::{span_to_range, LspRange};

/// Cached frontend analysis state for a single open document.
#[derive(Clone, Debug)]
pub struct AnalyzedDocument {
    pub uri: String,
    pub version: Option<i64>,
    pub file: SourceFile,
    pub arena: AstArena,
    pub module: Module,
    pub resolved: ResolvedModule,
    pub typed: TypedModule,
    pub bir: Option<BirModule>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Runs the full Baguette frontend pipeline on `text`:
/// `lex` -> `parse` -> `resolve` -> `typecheck` -> `lower` -> `ownership::analyze`.
pub fn analyze_document(uri: String, version: Option<i64>, text: String) -> AnalyzedDocument {
    let filename = filename_from_uri(&uri);
    let module_name = module_name_from_filename(&filename);
    let file_id = FileId(0);
    let file = SourceFile::new(file_id, filename, text);

    let mut diags = DiagnosticBag::new();
    let lex_out = bag_lexer::lex(file_id, file.source(), &mut diags);
    let parse_out = bag_parser::parse(file_id, file.source(), &lex_out.tokens, &mut diags);
    let resolved = bag_resolve::resolve(&parse_out.arena, &parse_out.module, &mut diags);
    let typed = bag_types::typecheck(&parse_out.arena, &parse_out.module, &resolved, &mut diags);

    let bir = if !diags.has_errors() {
        let mut module_bir = bag_lower::lower(
            &module_name,
            &parse_out.arena,
            &parse_out.module,
            &resolved,
            &typed,
            &mut diags,
        );
        if !diags.has_errors() {
            bag_ownership::analyze(&mut module_bir, &OwnershipConfig::default(), &mut diags);
        }
        Some(module_bir)
    } else {
        None
    };

    AnalyzedDocument {
        uri,
        version,
        file,
        arena: parse_out.arena,
        module: parse_out.module,
        resolved,
        typed,
        bir,
        diagnostics: diags.into_diagnostics(),
    }
}

/// Converts all diagnostics on `doc` into LSP `Diagnostic` JSON objects.
pub fn diagnostics_to_lsp(doc: &AnalyzedDocument) -> Vec<JsonValue> {
    doc.diagnostics
        .iter()
        .map(|diag| diagnostic_to_lsp(doc, diag))
        .collect()
}

fn diagnostic_to_lsp(doc: &AnalyzedDocument, diag: &Diagnostic) -> JsonValue {
    let primary_span = diag
        .labels
        .iter()
        .find(|l| l.style == LabelStyle::Primary && !l.span.is_dummy())
        .or_else(|| diag.labels.iter().find(|l| !l.span.is_dummy()))
        .map(|l| l.span);

    let range = primary_span
        .map(|sp| span_to_range(&doc.file, sp))
        .unwrap_or(LspRange::ZERO);

    let severity: u32 = match diag.severity {
        Severity::Error => 1,
        Severity::Warning | Severity::Lint => 2,
        Severity::Note => 3,
    };

    let mut message = diag.message.clone();
    if let Some(help) = &diag.help {
        message.push_str("\nhelp: ");
        message.push_str(help);
    }

    let mut entries: Vec<(&str, JsonValue)> = vec![
        ("range", range.to_json()),
        ("severity", JsonValue::from(severity)),
        ("source", JsonValue::from("baguette")),
        ("message", JsonValue::from(message)),
    ];

    if let Some(code) = diag.code {
        entries.push(("code", JsonValue::from(code.as_str())));
    }

    let related: Vec<JsonValue> = diag
        .labels
        .iter()
        .filter(|l| l.style == LabelStyle::Secondary && !l.span.is_dummy())
        .map(|l| {
            JsonValue::object([
                (
                    "location",
                    JsonValue::object([
                        ("uri", JsonValue::from(doc.uri.as_str())),
                        ("range", span_to_range(&doc.file, l.span).to_json()),
                    ]),
                ),
                ("message", JsonValue::from(l.message.as_str())),
            ])
        })
        .collect();

    if !related.is_empty() {
        entries.push(("relatedInformation", JsonValue::Array(related)));
    }

    JsonValue::object(entries)
}

fn filename_from_uri(uri: &str) -> String {
    let stripped = uri
        .strip_prefix("file:///")
        .or_else(|| uri.strip_prefix("file://"))
        .unwrap_or(uri);
    stripped
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("untitled.bag")
        .to_owned()
}

fn module_name_from_filename(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".bag")
        .unwrap_or(filename);
    let cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "main".to_owned()
    } else {
        cleaned
    }
}
