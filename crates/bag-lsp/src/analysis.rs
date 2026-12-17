//! Document store and live Baguette compiler frontend analysis pipeline,
//! including multi-file local `.bag` module discovery and cross-module resolution.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use bag_ast::{AstArena, ImportKind, ItemKind, Module};
use bag_bir::BirModule;
use bag_diag::{Diagnostic, DiagnosticBag, LabelStyle, Severity};
use bag_ownership::OwnershipConfig;
use bag_resolve::modules::{
    extract_module_exports, is_local_import_path, resolve_with_external_modules,
    ExternalModuleTable,
};
use bag_resolve::ResolvedModule;
use bag_span::{FileId, SourceFile};
use bag_types::modules::{
    extract_external_extras, typecheck_with_external_modules, ExternalModuleInterfaces,
};
use bag_types::TypedModule;

use crate::json::JsonValue;
use crate::position::{span_to_range, LspRange};

/// Analyzed local dependency `.bag` module used for cross-module go-to-definition, hover,
/// and multi-file diagnostics.
#[derive(Clone, Debug)]
pub struct ExternalModuleDoc {
    pub uri: String,
    pub file: SourceFile,
    pub resolved: ResolvedModule,
    pub typed: TypedModule,
}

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
    /// Resolved local dependency modules keyed by module path segments (e.g. `["utils"]`, `["models", "user"]`).
    pub external_modules: HashMap<Vec<String>, ExternalModuleDoc>,
}

/// Runs the full Baguette frontend pipeline on `text` without external open-document overlays.
#[allow(dead_code)]
pub fn analyze_document(uri: String, version: Option<i64>, text: String) -> AnalyzedDocument {
    analyze_document_with_workspace(uri, version, text, &HashMap::new())
}

/// Runs the full Baguette frontend pipeline on `text`, resolving local `.bag` module imports
/// against open in-memory documents first and falling back to `<dir>/<mod>.bag` or
/// `<dir>/<mod>/mod.bag` on disk.
pub fn analyze_document_with_workspace(
    uri: String,
    version: Option<i64>,
    text: String,
    open_docs: &HashMap<String, String>,
) -> AnalyzedDocument {
    let filename = filename_from_uri(&uri);
    let module_name = module_name_from_filename(&filename);
    let file_id = FileId(0);
    let file = SourceFile::new(file_id, filename, text);

    let mut diags = DiagnosticBag::new();
    let lex_out = bag_lexer::lex(file_id, file.source(), &mut diags);
    let parse_out = bag_parser::parse(file_id, file.source(), &lex_out.tokens, &mut diags);

    // Discover and analyze any imported local `.bag` modules relative to this document's directory.
    let mut external_modules: HashMap<Vec<String>, ExternalModuleDoc> = HashMap::new();
    let mut ext_table = ExternalModuleTable::new();
    let mut ext_ifaces = ExternalModuleInterfaces::new();

    if let Some(base_dir) = uri_to_path(&uri).and_then(|p| p.parent().map(Path::to_path_buf)) {
        let mut visited: HashSet<Vec<String>> = HashSet::new();
        load_local_imports_for_module(
            &base_dir,
            &parse_out.arena,
            &parse_out.module,
            open_docs,
            &mut visited,
            &mut external_modules,
            &mut ext_table,
            &mut ext_ifaces,
        );
    }

    let resolved = if ext_table.modules.is_empty() {
        bag_resolve::resolve(&parse_out.arena, &parse_out.module, &mut diags)
    } else {
        resolve_with_external_modules(&parse_out.arena, &parse_out.module, &ext_table, &mut diags)
    };

    let typed = if ext_ifaces.interfaces.is_empty() {
        bag_types::typecheck(&parse_out.arena, &parse_out.module, &resolved, &mut diags)
    } else {
        typecheck_with_external_modules(
            &parse_out.arena,
            &parse_out.module,
            &resolved,
            &ext_ifaces,
            &mut diags,
        )
    };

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
        external_modules,
    }
}

#[allow(clippy::too_many_arguments)]
fn load_local_imports_for_module(
    base_dir: &Path,
    arena: &AstArena,
    module: &Module,
    open_docs: &HashMap<String, String>,
    visited: &mut HashSet<Vec<String>>,
    external_modules: &mut HashMap<Vec<String>, ExternalModuleDoc>,
    ext_table: &mut ExternalModuleTable,
    ext_ifaces: &mut ExternalModuleInterfaces,
) {
    let import_paths = collect_local_import_paths(arena, module);
    for mod_path in import_paths {
        if !visited.insert(mod_path.clone()) {
            continue;
        }
        let Some((dep_uri, dep_filename, dep_source)) =
            resolve_local_module_source(base_dir, &mod_path, open_docs)
        else {
            continue;
        };

        let dep_file_id = FileId(0);
        let dep_file = SourceFile::new(dep_file_id, dep_filename, dep_source);
        let mut dep_diags = DiagnosticBag::new();
        let dep_lex = bag_lexer::lex(dep_file_id, dep_file.source(), &mut dep_diags);
        let dep_parse = bag_parser::parse(
            dep_file_id,
            dep_file.source(),
            &dep_lex.tokens,
            &mut dep_diags,
        );

        // Recursively load transitive local imports so dependency modules resolve cleanly too.
        load_local_imports_for_module(
            base_dir,
            &dep_parse.arena,
            &dep_parse.module,
            open_docs,
            visited,
            external_modules,
            ext_table,
            ext_ifaces,
        );

        let dep_resolved = if ext_table.modules.is_empty() {
            bag_resolve::resolve(&dep_parse.arena, &dep_parse.module, &mut dep_diags)
        } else {
            resolve_with_external_modules(
                &dep_parse.arena,
                &dep_parse.module,
                ext_table,
                &mut dep_diags,
            )
        };

        let dep_typed = if ext_ifaces.interfaces.is_empty() {
            bag_types::typecheck(
                &dep_parse.arena,
                &dep_parse.module,
                &dep_resolved,
                &mut dep_diags,
            )
        } else {
            typecheck_with_external_modules(
                &dep_parse.arena,
                &dep_parse.module,
                &dep_resolved,
                ext_ifaces,
                &mut dep_diags,
            )
        };

        let exports = extract_module_exports(&dep_parse.arena, &dep_parse.module, &dep_resolved);
        ext_table.insert_module(mod_path.clone(), exports);

        if let Some(iface) = dep_typed.interface.clone() {
            let extras = extract_external_extras(
                &dep_parse.arena,
                &dep_parse.module,
                &dep_resolved,
                &dep_typed,
            );
            ext_ifaces.insert_with_extras(mod_path.clone(), iface, extras);
        }

        external_modules.insert(
            mod_path,
            ExternalModuleDoc {
                uri: dep_uri,
                file: dep_file,
                resolved: dep_resolved,
                typed: dep_typed,
            },
        );
    }
}

fn collect_local_import_paths(arena: &AstArena, module: &Module) -> Vec<Vec<String>> {
    let mut paths = Vec::new();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            let segs: Vec<String> = match &decl.kind {
                ImportKind::Module { path, .. } | ImportKind::From { path, .. } => {
                    path.iter().map(|&s| arena.resolve(s).to_owned()).collect()
                }
            };
            if is_local_import_path(&segs) && !paths.contains(&segs) {
                paths.push(segs);
            }
        }
    }
    paths
}

fn resolve_local_module_source(
    base_dir: &Path,
    mod_path: &[String],
    open_docs: &HashMap<String, String>,
) -> Option<(String, String, String)> {
    let mut rel = PathBuf::new();
    for seg in mod_path {
        rel.push(seg);
    }
    let file_candidate = base_dir.join(&rel).with_extension("bag");
    let mod_candidate = base_dir.join(&rel).join("mod.bag");

    for candidate in [file_candidate, mod_candidate] {
        // 1. Check open in-memory documents first (matching normalized path).
        if let Some((open_uri, open_text)) = find_open_doc_by_path(open_docs, &candidate) {
            let filename = candidate
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("module.bag")
                .to_owned();
            return Some((open_uri, filename, open_text));
        }

        // 2. Fall back to reading from disk.
        if candidate.is_file() {
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                let uri = path_to_uri(&candidate);
                let filename = candidate
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("module.bag")
                    .to_owned();
                return Some((uri, filename, text));
            }
        }
    }
    None
}

fn find_open_doc_by_path(
    open_docs: &HashMap<String, String>,
    target: &Path,
) -> Option<(String, String)> {
    let target_norm = normalize_path_key(target);
    for (uri, text) in open_docs {
        if let Some(p) = uri_to_path(uri) {
            if normalize_path_key(&p) == target_norm {
                return Some((uri.clone(), text.clone()));
            }
        }
    }
    None
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = resolved.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = stripped.to_owned();
    }
    if cfg!(windows) {
        s.make_ascii_lowercase();
    }
    s
}

/// Converts a `file://` URI into a local filesystem [`PathBuf`].
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file:///")
        .or_else(|| uri.strip_prefix("file://localhost/"));
    let raw = match rest {
        Some(path_part) => {
            let decoded = percent_decode(path_part);
            // Windows drive letter path: `file:///C:/foo/bar.bag` -> `C:/foo/bar.bag`
            let bytes = decoded.as_bytes();
            let is_win_drive = bytes.len() >= 2
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes.len() == 2 || matches!(bytes[2], b'/' | b'\\'));
            if is_win_drive {
                decoded
            } else {
                format!("/{decoded}")
            }
        }
        None => uri.strip_prefix("file://").map(percent_decode)?,
    };

    if raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(raw))
    }
}

/// Converts a local filesystem [`Path`] into a canonical `file://` URI.
pub fn path_to_uri(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = stripped.to_owned();
    }
    let encoded = s.replace(' ', "%20");
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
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
    let stem = filename.strip_suffix(".bag").unwrap_or(filename);
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "main".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_to_path_and_path_to_uri_support_linux_and_windows() {
        // Linux paths
        assert_eq!(
            uri_to_path("file:///home/user/proj/main.bag"),
            Some(PathBuf::from("/home/user/proj/main.bag"))
        );
        assert_eq!(
            uri_to_path("file:///home/user/my%20proj/main.bag"),
            Some(PathBuf::from("/home/user/my proj/main.bag"))
        );
        assert_eq!(
            uri_to_path("file://localhost/home/user/proj/main.bag"),
            Some(PathBuf::from("/home/user/proj/main.bag"))
        );
        assert_eq!(
            path_to_uri(Path::new("/home/user/proj/main.bag")),
            "file:///home/user/proj/main.bag"
        );
        assert_eq!(
            path_to_uri(Path::new("/home/user/my proj/main.bag")),
            "file:///home/user/my%20proj/main.bag"
        );

        // Windows paths
        assert_eq!(
            uri_to_path("file:///C:/dev/proj/main.bag"),
            Some(PathBuf::from("C:/dev/proj/main.bag"))
        );
        assert_eq!(
            uri_to_path("file:///c%3A/dev/my%20proj/main.bag"),
            Some(PathBuf::from("c:/dev/my proj/main.bag"))
        );
        assert_eq!(
            uri_to_path("file://localhost/C:/dev/proj/main.bag"),
            Some(PathBuf::from("C:/dev/proj/main.bag"))
        );
        assert_eq!(
            path_to_uri(Path::new("C:/dev/proj/main.bag")),
            "file:///C:/dev/proj/main.bag"
        );
        assert_eq!(
            path_to_uri(Path::new(r"C:\dev\proj\main.bag")),
            "file:///C:/dev/proj/main.bag"
        );

        // Non-file / empty URIs
        assert_eq!(uri_to_path("file://"), None);
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
    }
}
