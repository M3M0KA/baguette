//! Multi-file `.bag` project discovery, topological compilation, cross-module BIR lowering
//! adaptation, `.bagi` interface emission, and multi-module Rust codegen (`modules`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use bag_ast::{
    AstArena, Block, CompClause, ExprId, ExprKind, FStringSegment, FnDecl, ImportKind, ItemId,
    ItemKind, Module, StmtId, StmtKind, VariantFields,
};
use bag_bir::{
    BagiInterface, BirCallee, BirConst, BirEnum, BirExpr, BirExprKind, BirFn, BirFormatPart,
    BirModule, BirPattern, BirPlace, BirStmt, BirStmtKind, BirStruct, BirType, BorrowMode, EnumId,
    FnId, LocalId, StructId,
};
use bag_codegen_rust::multi_module::{emit_multi_module, ModuleCodegenUnit};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_diagmap::{SpanMapTable, SpanMapping};
use bag_ownership::OwnershipConfig;
use bag_resolve::modules::{
    extract_module_exports, is_local_import_path, resolve_with_external_modules,
    ExternalModuleTable,
};
use bag_resolve::ResolvedModule;
use bag_span::{FileId, SourceMap, Span};
use bag_std_registry::StdRegistry;
use bag_token::BlockStyle;
use bag_types::modules::{
    extract_external_extras, typecheck_with_external_modules, ExternalModuleInterfaces,
};

use crate::{CompileOptions, CompileResult};

const EXTERNAL_TYPE_ID_TAG: u32 = 0x8000_0000;

/// Full multi-module compilation output including extracted `.bagi` interfaces for every library
/// submodule in topological order.
#[derive(Clone, Debug)]
pub struct ProjectCompileOutput {
    pub compile: CompileResult,
    pub module_interfaces: Vec<(Vec<String>, BagiInterface)>,
}

/// Returns `true` if `module` declares at least one local `.bag` module import (i.e. neither
/// `std.*`, `rust.*`, `bag_std`, nor a known single-segment `StdRegistry` module like `fs`).
pub fn has_local_imports(arena: &AstArena, module: &Module) -> bool {
    let reg = StdRegistry::global();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            let path = match &decl.kind {
                ImportKind::Module { path, .. } | ImportKind::From { path, .. } => path,
            };
            if path.is_empty() {
                continue;
            }
            let first = arena.resolve(path[0]);
            if matches!(first, "std" | "rust" | "bag_std") {
                continue;
            }
            if path.len() == 1 && reg.get_module(first).is_some() {
                continue;
            }
            return true;
        }
    }
    false
}

/// Writes `.bagi` interface files for all compiled local library modules into `output_dir`.
pub fn emit_project_bagi_files(
    output_dir: &Path,
    interfaces: &[(Vec<String>, BagiInterface)],
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(output_dir).map_err(|e| {
        format!(
            "failed to create `.bagi` output dir `{}`: {e}",
            output_dir.display()
        )
    })?;
    let mut written = Vec::with_capacity(interfaces.len());
    for (mod_path, iface) in interfaces {
        let mut rel = PathBuf::new();
        for (i, seg) in mod_path.iter().enumerate() {
            if i + 1 == mod_path.len() {
                rel.push(format!("{seg}.bagi"));
            } else {
                rel.push(seg);
            }
        }
        let dest = output_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `.bagi` dir `{}`: {e}", parent.display()))?;
        }
        fs::write(&dest, iface.to_string())
            .map_err(|e| format!("failed to write `{}`: {e}", dest.display()))?;
        written.push(dest);
    }
    Ok(written)
}

/// Compiles a Baguette file or multi-file project rooted at `entry_path`.
///
/// When `entry_source` has no local `.bag` imports, the already lexed/parsed entry AST is reused
/// via [`crate::compile_from_parsed`] instead of re-parsing.
pub fn compile_project(
    entry_path: &Path,
    entry_source: &str,
    project_root: &Path,
    opts: &CompileOptions,
) -> Result<CompileResult, String> {
    Ok(compile_project_detailed(entry_path, entry_source, project_root, opts)?.compile)
}

/// Lexed and parsed entry file plus the diagnostics gathered so far.
struct EntryParse {
    sources: SourceMap,
    file_id: FileId,
    lex: bag_lexer::LexOutput,
    parse: bag_parser::ParseOutput,
    diagnostics: DiagnosticBag,
}

/// Compiles a Baguette file or multi-file project and also returns `.bagi` interfaces for all
/// compiled local dependency modules.
pub fn compile_project_detailed(
    entry_path: &Path,
    entry_source: &str,
    project_root: &Path,
    opts: &CompileOptions,
) -> Result<ProjectCompileOutput, String> {
    let display_name = entry_path.to_string_lossy().replace('\\', "/");

    // Lex and parse the entry once; the AST is reused by `compile_from_parsed` on the
    // single-file fast path (no local `.bag` imports) and seeds module discovery otherwise.
    let entry = lex_parse_entry(&display_name, entry_source, opts);

    if !has_local_imports(&entry.parse.arena, &entry.parse.module) {
        let module_name = crate::module_name_from_path_str(&display_name);
        let compile = crate::compile_from_parsed(
            entry.sources,
            entry.file_id,
            module_name,
            entry.lex,
            entry.parse,
            entry.diagnostics,
            opts,
        );
        return Ok(ProjectCompileOutput {
            compile,
            module_interfaces: Vec::new(),
        });
    }

    let entry_name = module_stem_from_path(entry_path);
    let entry_file_id = entry.file_id;
    let entry_style = entry.lex.style;
    let discovery = discover_modules(entry_path, project_root, &entry_name, entry, opts)?;

    let ModuleDiscovery {
        sources,
        mut diagnostics,
        mut parsed,
        topo_order,
        ..
    } = discovery;

    if diagnostics.has_errors() {
        return Ok(error_result(
            sources,
            entry_style,
            entry_name,
            entry_file_id,
            diagnostics,
            Vec::new(),
        ));
    }

    let compiled = compile_modules_topo(&mut parsed, topo_order, opts, &mut diagnostics);
    Ok(assemble_entry_output(
        sources,
        entry_name,
        entry_file_id,
        entry_style,
        compiled,
        diagnostics,
        opts,
    ))
}

/// Builds an early-return `CompileResult` with an empty BIR for `entry_name` and no codegen.
fn error_result(
    sources: SourceMap,
    style: BlockStyle,
    entry_name: String,
    entry_file_id: FileId,
    diagnostics: DiagnosticBag,
    module_interfaces: Vec<(Vec<String>, BagiInterface)>,
) -> ProjectCompileOutput {
    let bir = BirModule::new(entry_name, entry_file_id);
    let interface = BagiInterface::from_module(&bir);
    finish_with_errors(
        sources,
        style,
        bir,
        interface,
        diagnostics,
        module_interfaces,
    )
}

/// Wraps already-lowered BIR and diagnostics into a codegen-less `ProjectCompileOutput`.
fn finish_with_errors(
    sources: SourceMap,
    style: BlockStyle,
    bir: BirModule,
    interface: BagiInterface,
    diagnostics: DiagnosticBag,
    module_interfaces: Vec<(Vec<String>, BagiInterface)>,
) -> ProjectCompileOutput {
    ProjectCompileOutput {
        compile: CompileResult {
            sources,
            style,
            bir,
            interface,
            codegen: bag_codegen_rust::CodegenOutput::default(),
            span_table: SpanMapTable::default(),
            diagnostics,
        },
        module_interfaces,
    }
}

/// Lexes, style-checks, and parses the entry file.
fn lex_parse_entry(display_name: &str, entry_source: &str, opts: &CompileOptions) -> EntryParse {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(display_name, entry_source);
    let mut diagnostics = DiagnosticBag::with_strict(opts.strict);

    let lex = bag_lexer::lex(file_id, entry_source, &mut diagnostics);
    crate::check_project_style(file_id, &lex, opts.project_style, &mut diagnostics);
    let parse = bag_parser::parse(file_id, entry_source, &lex.tokens, &mut diagnostics);
    EntryParse {
        sources,
        file_id,
        lex,
        parse,
        diagnostics,
    }
}

/// Seeds a [`ModuleDiscovery`] with the parsed entry module and walks its local imports.
fn discover_modules(
    entry_path: &Path,
    project_root: &Path,
    entry_name: &str,
    entry: EntryParse,
    opts: &CompileOptions,
) -> Result<ModuleDiscovery, String> {
    let entry_dir = entry_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let mut discovery = ModuleDiscovery {
        entry_dir,
        project_root: project_root.to_path_buf(),
        entry_name: entry_name.to_owned(),
        project_style: opts.project_style,
        sources: entry.sources,
        diagnostics: entry.diagnostics,
        parsed: HashMap::new(),
        path_to_key: HashMap::new(),
        visiting: Vec::new(),
        visited: HashSet::new(),
        topo_order: Vec::new(),
    };

    let entry_key: Vec<String> = Vec::new();
    if let Ok(canon) = fs::canonicalize(entry_path) {
        discovery.path_to_key.insert(canon, entry_key.clone());
    }
    discovery.parsed.insert(
        entry_key.clone(),
        ParsedMod {
            file_path: entry_path.to_path_buf(),
            mod_name: entry_name.to_owned(),
            style: entry.lex.style,
            arena: entry.parse.arena,
            module: entry.parse.module,
        },
    );

    discovery.dfs_visit(entry_key)?;
    Ok(discovery)
}

/// Result of compiling every discovered module in topological order.
struct CompiledModules {
    entry_bir: Option<BirModule>,
    entry_interface: Option<BagiInterface>,
    entry_style: Option<BlockStyle>,
    compiled_submodules: Vec<(Vec<String>, BirModule)>,
    module_interfaces: Vec<(Vec<String>, BagiInterface)>,
}

/// Resolves, type-checks, lowers, and ownership-analyzes each module, leaves first and the entry
/// last, threading cross-module exports/interfaces/BIR through the dependency tables.
fn compile_modules_topo(
    parsed: &mut HashMap<Vec<String>, ParsedMod>,
    topo_order: Vec<Vec<String>>,
    opts: &CompileOptions,
    diagnostics: &mut DiagnosticBag,
) -> CompiledModules {
    let mut external_resolve = ExternalModuleTable::new();
    let mut external_types = ExternalModuleInterfaces::new();
    let mut dep_birs: HashMap<Vec<String>, BirModule> = HashMap::new();
    let mut out = CompiledModules {
        entry_bir: None,
        entry_interface: None,
        entry_style: None,
        compiled_submodules: Vec::new(),
        module_interfaces: Vec::new(),
    };

    for mod_key in topo_order {
        let Some(pm) = parsed.remove(&mod_key) else {
            continue;
        };
        let is_entry = mod_key.is_empty();

        let resolved =
            resolve_with_external_modules(&pm.arena, &pm.module, &external_resolve, diagnostics);
        let typed = typecheck_with_external_modules(
            &pm.arena,
            &pm.module,
            &resolved,
            &external_types,
            diagnostics,
        );

        let exports = extract_module_exports(&pm.arena, &pm.module, &resolved);
        let extras = extract_external_extras(&pm.arena, &pm.module, &resolved, &typed);

        if diagnostics.has_errors() {
            if !is_entry {
                external_resolve.insert_module(mod_key.clone(), exports);
                if let Some(iface) = typed.interface.clone() {
                    external_types.insert_with_extras(mod_key, iface, extras);
                }
            }
            continue;
        }

        let mut bir = bag_lower::lower(
            &pm.mod_name,
            &pm.arena,
            &pm.module,
            &resolved,
            &typed,
            diagnostics,
        );

        let mut orig_type_lens = None;
        if !dep_birs.is_empty() {
            let (stub_structs, stub_enums) =
                rewrite_bir_before_ownership(&mut bir, &pm.arena, &pm.module, &resolved, &dep_birs);
            orig_type_lens = Some((bir.structs.len(), bir.enums.len()));
            bir.structs.extend(stub_structs);
            bir.enums.extend(stub_enums);
        }

        bag_ownership::analyze(
            &mut bir,
            &OwnershipConfig {
                strict: opts.strict,
            },
            diagnostics,
        );

        if let Some((orig_s, orig_e)) = orig_type_lens {
            bir.structs.truncate(orig_s);
            bir.enums.truncate(orig_e);
        }

        if !dep_birs.is_empty() {
            adapt_cross_module_borrows(&mut bir, &dep_birs);
        }

        let mut interface = BagiInterface::from_module(&bir);
        if !is_entry {
            interface.module_name = mod_key.join(".");
        }

        if is_entry {
            out.entry_style = Some(pm.style);
            out.entry_bir = Some(bir);
            out.entry_interface = Some(interface);
        } else {
            external_resolve.insert_module(mod_key.clone(), exports);
            external_types.insert_with_extras(mod_key.clone(), interface.clone(), extras);
            dep_birs.insert(mod_key.clone(), bir.clone());
            out.compiled_submodules.push((mod_key.clone(), bir));
            out.module_interfaces.push((mod_key, interface));
        }
    }
    out
}

/// Emits multi-module Rust codegen (when error-free) and packages the final project output.
fn assemble_entry_output(
    sources: SourceMap,
    entry_name: String,
    entry_file_id: FileId,
    parsed_entry_style: BlockStyle,
    compiled: CompiledModules,
    mut diagnostics: DiagnosticBag,
    opts: &CompileOptions,
) -> ProjectCompileOutput {
    let CompiledModules {
        entry_bir,
        entry_interface,
        entry_style,
        compiled_submodules,
        module_interfaces,
    } = compiled;
    let entry_style = entry_style.unwrap_or(parsed_entry_style);

    let final_bir = entry_bir.unwrap_or_else(|| BirModule::new(entry_name, entry_file_id));
    let final_interface = entry_interface.unwrap_or_else(|| BagiInterface::from_module(&final_bir));

    if diagnostics.has_errors() {
        return finish_with_errors(
            sources,
            entry_style,
            final_bir,
            final_interface,
            diagnostics,
            module_interfaces,
        );
    }

    let units: Vec<ModuleCodegenUnit<'_>> = compiled_submodules
        .iter()
        .map(|(path, module)| ModuleCodegenUnit {
            path: path.clone(),
            module,
        })
        .collect();

    let codegen = emit_multi_module(&final_bir, &units, &opts.codegen, &mut diagnostics);
    let mappings = codegen
        .span_map
        .iter()
        .map(|g| SpanMapping {
            rs_line: g.rs_line,
            rs_col: g.rs_col,
            bag_span: g.bag_span,
        })
        .collect();
    let span_table = SpanMapTable::new(mappings);

    ProjectCompileOutput {
        compile: CompileResult {
            sources,
            style: entry_style,
            bir: final_bir,
            interface: final_interface,
            codegen,
            span_table,
            diagnostics,
        },
        module_interfaces,
    }
}

// Module Discovery & Dependency Graph (DFS + Cycle Detection + Topo Sort)

struct ParsedMod {
    file_path: PathBuf,
    mod_name: String,
    style: BlockStyle,
    arena: AstArena,
    module: Module,
}

struct ModuleDiscovery {
    entry_dir: PathBuf,
    project_root: PathBuf,
    entry_name: String,
    project_style: Option<BlockStyle>,
    sources: SourceMap,
    diagnostics: DiagnosticBag,
    parsed: HashMap<Vec<String>, ParsedMod>,
    path_to_key: HashMap<PathBuf, Vec<String>>,
    visiting: Vec<Vec<String>>,
    visited: HashSet<Vec<String>>,
    topo_order: Vec<Vec<String>>,
}

impl ModuleDiscovery {
    fn display_key(&self, key: &[String]) -> String {
        if key.is_empty() {
            self.entry_name.clone()
        } else {
            key.join(".")
        }
    }

    fn dfs_visit(&mut self, key: Vec<String>) -> Result<(), String> {
        self.visiting.push(key.clone());

        let (file_path, local_imports) = {
            let pm = &self.parsed[&key];
            let mut imps = Vec::new();
            for &item_id in &pm.module.items {
                if let ItemKind::Import(decl) = &pm.arena.item(item_id).kind {
                    let path_syms = match &decl.kind {
                        ImportKind::Module { path, .. } | ImportKind::From { path, .. } => path,
                    };
                    let segs: Vec<String> = path_syms
                        .iter()
                        .map(|&s| pm.arena.resolve(s).to_owned())
                        .collect();
                    if is_local_import_path(&segs) {
                        imps.push((segs, decl.span));
                    }
                }
            }
            (pm.file_path.clone(), imps)
        };

        for (segs, span) in local_imports {
            let Some(dep_file) = self.locate_local_module(&file_path, &segs, span) else {
                continue;
            };

            let canon_dep = fs::canonicalize(&dep_file).unwrap_or_else(|_| dep_file.clone());
            let target_key = self
                .path_to_key
                .get(&canon_dep)
                .cloned()
                .unwrap_or_else(|| segs.clone());

            // Check active DFS recursion stack for circular imports.
            if let Some(cycle_start) = self.visiting.iter().position(|k| k == &target_key) {
                let mut chain: Vec<String> = self.visiting[cycle_start..]
                    .iter()
                    .map(|k| self.display_key(k))
                    .collect();
                chain.push(self.display_key(&target_key));
                let cycle_str = chain.join(" -> ");
                self.diagnostics.emit(
                    Diagnostic::error(
                        codes::E0203,
                        format!("circular import detected: {cycle_str}"),
                    )
                    .with_primary_label(
                        span,
                        format!("importing `{}` creates an import cycle", segs.join(".")),
                    )
                    .with_help(
                        "break the dependency cycle by extracting shared definitions into a third module",
                    ),
                );
                continue;
            }

            if self.visited.contains(&target_key) {
                continue;
            }

            let dep_source = fs::read_to_string(&dep_file)
                .map_err(|e| format!("failed to read module `{}`: {e}", dep_file.display()))?;
            let dep_display = dep_file.to_string_lossy().replace('\\', "/");
            let dep_fid = self.sources.add_file(&dep_display, &dep_source);
            let dep_lex = bag_lexer::lex(dep_fid, &dep_source, &mut self.diagnostics);
            crate::check_project_style(
                dep_fid,
                &dep_lex,
                self.project_style,
                &mut self.diagnostics,
            );
            let dep_parse =
                bag_parser::parse(dep_fid, &dep_source, &dep_lex.tokens, &mut self.diagnostics);

            self.path_to_key.insert(canon_dep, target_key.clone());
            self.parsed.insert(
                target_key.clone(),
                ParsedMod {
                    file_path: dep_file,
                    mod_name: target_key
                        .last()
                        .cloned()
                        .unwrap_or_else(|| self.entry_name.clone()),
                    style: dep_lex.style,
                    arena: dep_parse.arena,
                    module: dep_parse.module,
                },
            );

            self.dfs_visit(target_key)?;
        }

        self.visiting.pop();
        self.visited.insert(key.clone());
        self.topo_order.push(key);
        Ok(())
    }

    fn locate_local_module(
        &mut self,
        importer_file: &Path,
        segs: &[String],
        import_span: Span,
    ) -> Option<PathBuf> {
        let mut search_roots: Vec<PathBuf> = Vec::new();
        if let Some(dir) = importer_file.parent().filter(|p| !p.as_os_str().is_empty()) {
            search_roots.push(dir.to_path_buf());
        }
        if !search_roots.contains(&self.entry_dir) {
            search_roots.push(self.entry_dir.clone());
        }
        let src_dir = self.project_root.join("src");
        if !search_roots.contains(&src_dir) {
            search_roots.push(src_dir);
        }
        if !search_roots.contains(&self.project_root) {
            search_roots.push(self.project_root.clone());
        }

        let mut searched: Vec<PathBuf> = Vec::new();
        for root in &search_roots {
            let mut file_cand = root.clone();
            let mut mod_cand = root.clone();
            for (i, seg) in segs.iter().enumerate() {
                mod_cand.push(seg);
                if i + 1 == segs.len() {
                    file_cand.push(format!("{seg}.bag"));
                } else {
                    file_cand.push(seg);
                }
            }
            mod_cand.push("mod.bag");

            if file_cand.is_file() {
                return Some(file_cand);
            }
            if !searched.contains(&file_cand) {
                searched.push(file_cand);
            }

            if mod_cand.is_file() {
                return Some(mod_cand);
            }
            if !searched.contains(&mod_cand) {
                searched.push(mod_cand);
            }
        }

        let mod_str = segs.join(".");
        let searched_str = searched
            .iter()
            .map(|p| format!("`{}`", p.to_string_lossy().replace('\\', "/")))
            .collect::<Vec<_>>()
            .join(", ");
        self.diagnostics.emit(
            Diagnostic::error(codes::E0202, format!("cannot find module `{mod_str}`"))
                .with_primary_label(import_span, format!("unresolved local module `{mod_str}`"))
                .with_note(format!("searched paths: {searched_str}")),
        );
        None
    }
}

fn module_stem_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_owned()
}

// Pre-Ownership Cross-Module BIR Canonicalization & Struct/Enum Init Lowering

struct ExternalBirIndex<'a> {
    local_roots: HashSet<String>,
    /// `local_bound_name -> canonical segments` (without leading `"crate"`), e.g.
    /// `"u" -> ["utils"]`, `"mu" -> ["models", "user"]`, `"User" -> ["models", "user", "User"]`.
    alias_map: HashMap<String, Vec<String>>,
    /// `"crate::models::user::User" -> (assigned_external_sid, &BirStruct)`
    structs: HashMap<String, (StructId, &'a BirStruct)>,
    /// `"crate::models::color::Color" -> (assigned_external_eid, &BirEnum)`
    enums: HashMap<String, (EnumId, &'a BirEnum)>,
    /// `"crate::utils::add" -> &BirFn`, `"crate::models::user::User::new" -> &BirFn`
    fns: HashMap<String, &'a BirFn>,
    /// `"crate::utils::MAX" -> &BirConst`
    consts: HashMap<String, &'a BirConst>,
    /// `("crate::models::user::User", "greet") -> &BirFn`
    methods: HashMap<(String, String), &'a BirFn>,
}

impl<'a> ExternalBirIndex<'a> {
    fn build(
        arena: &AstArena,
        module: &Module,
        dep_birs: &'a HashMap<Vec<String>, BirModule>,
    ) -> Self {
        let mut local_roots = HashSet::new();
        let mut structs = HashMap::new();
        let mut enums = HashMap::new();
        let mut fns = HashMap::new();
        let mut consts = HashMap::new();
        let mut methods = HashMap::new();

        let mut next_ext_sid = 0u32;
        let mut next_ext_eid = 0u32;
        let mut mod_keys: Vec<&Vec<String>> = dep_birs.keys().collect();
        mod_keys.sort();

        for mod_path in mod_keys {
            let bir = &dep_birs[mod_path];
            if let Some(r) = mod_path.first() {
                local_roots.insert(r.clone());
            }
            let prefix = format!("crate::{}", mod_path.join("::"));
            let mut method_ids: HashSet<FnId> = HashSet::new();

            for s in &bir.structs {
                let s_canon = format!("{prefix}::{}", s.name);
                for &mid in &s.methods {
                    method_ids.insert(mid);
                    if let Some(mfn) = bir.function(mid) {
                        if mfn.params.first().is_some_and(|p| p.is_self) {
                            methods.insert((s_canon.clone(), mfn.name.clone()), mfn);
                        } else {
                            fns.insert(format!("{s_canon}::{}", mfn.name), mfn);
                        }
                    }
                }
                let ext_sid = StructId(EXTERNAL_TYPE_ID_TAG | next_ext_sid);
                next_ext_sid += 1;
                structs.insert(s_canon, (ext_sid, s));
            }

            for e in &bir.enums {
                let e_canon = format!("{prefix}::{}", e.name);
                for &mid in &e.methods {
                    method_ids.insert(mid);
                    if let Some(mfn) = bir.function(mid) {
                        if mfn.params.first().is_some_and(|p| p.is_self) {
                            methods.insert((e_canon.clone(), mfn.name.clone()), mfn);
                        } else {
                            fns.insert(format!("{e_canon}::{}", mfn.name), mfn);
                        }
                    }
                }
                let ext_eid = EnumId(EXTERNAL_TYPE_ID_TAG | next_ext_eid);
                next_ext_eid += 1;
                enums.insert(e_canon, (ext_eid, e));
            }

            for imp in &bir.impls {
                if imp.protocol.is_none() {
                    let owner_canon = match &imp.target_ty {
                        BirType::Struct { name, .. } | BirType::Enum { name, .. } => {
                            if name.starts_with("crate::") {
                                Some(name.clone())
                            } else {
                                Some(format!("{prefix}::{name}"))
                            }
                        }
                        _ => None,
                    };
                    for &mid in &imp.methods {
                        method_ids.insert(mid);
                        if let (Some(ref oc), Some(mfn)) = (&owner_canon, bir.function(mid)) {
                            if mfn.params.first().is_some_and(|p| p.is_self) {
                                methods.insert((oc.clone(), mfn.name.clone()), mfn);
                            } else {
                                fns.insert(format!("{oc}::{}", mfn.name), mfn);
                            }
                        }
                    }
                }
            }

            for f in &bir.functions {
                if !method_ids.contains(&f.id) {
                    fns.insert(format!("{prefix}::{}", f.name), f);
                }
            }

            for c in &bir.consts {
                consts.insert(format!("{prefix}::{}", c.name), c);
            }
        }

        // Build local binding alias map from the importing module's AST imports.
        let mut alias_map = HashMap::new();
        for &item_id in &module.items {
            if let ItemKind::Import(decl) = &arena.item(item_id).kind {
                match &decl.kind {
                    ImportKind::Module { path, alias } => {
                        let segs: Vec<String> =
                            path.iter().map(|&s| arena.resolve(s).to_owned()).collect();
                        if !is_local_import_path(&segs) {
                            continue;
                        }
                        if let Some(a) = alias {
                            alias_map.insert(arena.resolve(*a).to_owned(), segs);
                        }
                    }
                    ImportKind::From {
                        path,
                        items,
                        wildcard,
                    } => {
                        let segs: Vec<String> =
                            path.iter().map(|&s| arena.resolve(s).to_owned()).collect();
                        if !is_local_import_path(&segs) {
                            continue;
                        }
                        if *wildcard {
                            if let Some(dep_bir) = dep_birs.get(&segs) {
                                for s in &dep_bir.structs {
                                    if s.is_pub {
                                        let mut p = segs.clone();
                                        p.push(s.name.clone());
                                        alias_map.entry(s.name.clone()).or_insert(p);
                                    }
                                }
                                for e in &dep_bir.enums {
                                    if e.is_pub {
                                        let mut p = segs.clone();
                                        p.push(e.name.clone());
                                        alias_map.entry(e.name.clone()).or_insert(p);
                                    }
                                }
                                for f in &dep_bir.functions {
                                    if f.is_pub && !f.params.first().is_some_and(|p| p.is_self) {
                                        let mut p = segs.clone();
                                        p.push(f.name.clone());
                                        alias_map.entry(f.name.clone()).or_insert(p);
                                    }
                                }
                                for c in &dep_bir.consts {
                                    if c.is_pub {
                                        let mut p = segs.clone();
                                        p.push(c.name.clone());
                                        alias_map.entry(c.name.clone()).or_insert(p);
                                    }
                                }
                            }
                        }
                        for it in items {
                            let bound = arena.resolve(it.alias.unwrap_or(it.name)).to_owned();
                            let orig = arena.resolve(it.name).to_owned();
                            let mut p = segs.clone();
                            p.push(orig);
                            alias_map.insert(bound, p);
                        }
                    }
                }
            }
        }

        Self {
            local_roots,
            alias_map,
            structs,
            enums,
            fns,
            consts,
            methods,
        }
    }

    /// Resolves a raw `::`-separated path (e.g. `"u::add"`, `"User"`, `"models::user::User"`,
    /// `"mu::User::new"`) into a canonical `"crate::..."` path if it targets a local dependency.
    fn canonicalize_path(&self, raw: &str) -> Option<String> {
        if raw.starts_with("crate::") {
            return Some(raw.to_owned());
        }
        let parts: Vec<&str> = raw.split("::").collect();
        if parts.is_empty() {
            return None;
        }
        if let Some(mapped) = self.alias_map.get(parts[0]) {
            let mut full = mapped.clone();
            for &seg in &parts[1..] {
                full.push(seg.to_owned());
            }
            return Some(format!("crate::{}", full.join("::")));
        }
        if self.local_roots.contains(parts[0]) {
            return Some(format!("crate::{raw}"));
        }
        None
    }
}

fn rewrite_bir_before_ownership(
    bir: &mut BirModule,
    arena: &AstArena,
    module: &Module,
    _resolved: &ResolvedModule,
    dep_birs: &HashMap<Vec<String>, BirModule>,
) -> (Vec<BirStruct>, Vec<BirEnum>) {
    let idx = ExternalBirIndex::build(arena, module, dep_birs);
    let call_arg_names = collect_call_arg_names(arena, module);

    for c in &mut bir.consts {
        rewrite_bir_type(&mut c.ty, &idx);
        let empty_locals: Vec<bag_bir::BirLocal> = Vec::new();
        let empty_defined: HashSet<LocalId> = HashSet::new();
        rewrite_bir_expr(
            &mut c.value,
            &empty_locals,
            &empty_defined,
            &idx,
            &call_arg_names,
        );
    }

    for s in &mut bir.structs {
        for f in &mut s.fields {
            rewrite_bir_type(&mut f.ty, &idx);
        }
    }
    for e in &mut bir.enums {
        for v in &mut e.variants {
            for f in &mut v.fields {
                rewrite_bir_type(&mut f.ty, &idx);
            }
        }
    }

    for func in &mut bir.functions {
        for p in &mut func.params {
            rewrite_bir_type(&mut p.ty, &idx);
        }
        rewrite_bir_type(&mut func.ret_ty, &idx);
        if let Some(ref mut e) = func.err_ty {
            rewrite_bir_type(e, &idx);
        }
        for l in &mut func.locals {
            rewrite_bir_type(&mut l.ty, &idx);
        }

        let defined_locals = collect_defined_locals(func);
        let locals_snapshot = func.locals.clone();
        for stmt in &mut func.body {
            rewrite_bir_stmt(
                stmt,
                &locals_snapshot,
                &defined_locals,
                &idx,
                &call_arg_names,
            );
        }
    }

    // Build temporary stub BirStructs and BirEnums so `bag-ownership` sees accurate `Clone`,
    // `Copy`, and `Send`/`Sync` properties for imported external types without spurious `Rc`.
    let mut stub_structs = Vec::with_capacity(idx.structs.len());
    for (canon, &(ext_sid, s)) in &idx.structs {
        let mut cloned = s.clone();
        cloned.id = ext_sid;
        cloned.name = canon.clone();
        cloned.methods.clear();
        for f in &mut cloned.fields {
            rewrite_bir_type(&mut f.ty, &idx);
        }
        stub_structs.push(cloned);
    }
    let mut stub_enums = Vec::with_capacity(idx.enums.len());
    for (canon, &(ext_eid, e)) in &idx.enums {
        let mut cloned = e.clone();
        cloned.id = ext_eid;
        cloned.name = canon.clone();
        cloned.methods.clear();
        for v in &mut cloned.variants {
            for f in &mut v.fields {
                rewrite_bir_type(&mut f.ty, &idx);
            }
        }
        stub_enums.push(cloned);
    }
    (stub_structs, stub_enums)
}

fn rewrite_bir_type(ty: &mut BirType, idx: &ExternalBirIndex<'_>) {
    match ty {
        BirType::Opaque(raw) => {
            if let Some(canon) = idx.canonicalize_path(raw) {
                if let Some(&(ext_sid, _)) = idx.structs.get(&canon) {
                    *ty = BirType::Struct {
                        id: ext_sid,
                        name: canon,
                        type_args: Vec::new(),
                    };
                } else if let Some(&(ext_eid, _)) = idx.enums.get(&canon) {
                    *ty = BirType::Enum {
                        id: ext_eid,
                        name: canon,
                        type_args: Vec::new(),
                    };
                }
            }
        }
        BirType::Struct {
            id,
            name,
            type_args,
        } => {
            if let Some(&(ext_sid, _)) = idx.structs.get(name.as_str()) {
                *id = ext_sid;
            }
            for a in type_args {
                rewrite_bir_type(a, idx);
            }
        }
        BirType::Enum {
            id,
            name,
            type_args,
        } => {
            if let Some(&(ext_eid, _)) = idx.enums.get(name.as_str()) {
                *id = ext_eid;
            }
            for a in type_args {
                rewrite_bir_type(a, idx);
            }
        }
        BirType::Option(inner)
        | BirType::List(inner)
        | BirType::Future(inner)
        | BirType::SmartPtr { inner, .. }
        | BirType::Ref { inner, .. } => rewrite_bir_type(inner, idx),
        BirType::Result { ok, err } => {
            rewrite_bir_type(ok, idx);
            rewrite_bir_type(err, idx);
        }
        BirType::Dict { key, value } => {
            rewrite_bir_type(key, idx);
            rewrite_bir_type(value, idx);
        }
        BirType::Tuple(elems) => {
            for e in elems {
                rewrite_bir_type(e, idx);
            }
        }
        BirType::Named { type_args, .. } => {
            for a in type_args {
                rewrite_bir_type(a, idx);
            }
        }
        BirType::FnPtr { params, ret } => {
            for p in params {
                rewrite_bir_type(p, idx);
            }
            rewrite_bir_type(ret, idx);
        }
        _ => {}
    }
}

fn collect_defined_locals(func: &BirFn) -> HashSet<LocalId> {
    let mut defined = HashSet::new();
    for p in &func.params {
        defined.insert(p.local);
    }
    collect_defined_in_stmts(&func.body, &mut defined);
    defined
}

fn collect_defined_in_stmts(stmts: &[BirStmt], out: &mut HashSet<LocalId>) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { local, value } => {
                out.insert(*local);
                collect_defined_in_expr(value, out);
            }
            BirStmtKind::Assign { value, .. }
            | BirStmtKind::AugAssign { value, .. }
            | BirStmtKind::Expr(value)
            | BirStmtKind::Raise(value) => collect_defined_in_expr(value, out),
            BirStmtKind::Return(Some(e)) => collect_defined_in_expr(e, out),
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_defined_in_expr(cond, out);
                collect_defined_in_stmts(then_body, out);
                collect_defined_in_stmts(else_body, out);
            }
            BirStmtKind::While { cond, body } => {
                collect_defined_in_expr(cond, out);
                collect_defined_in_stmts(body, out);
            }
            BirStmtKind::For {
                binding,
                iter,
                body,
                ..
            } => {
                out.insert(*binding);
                collect_defined_in_expr(iter, out);
                collect_defined_in_stmts(body, out);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                collect_defined_in_expr(scrutinee, out);
                for arm in arms {
                    collect_defined_in_pattern(&arm.pattern, out);
                    if let Some(g) = &arm.guard {
                        collect_defined_in_expr(g, out);
                    }
                    collect_defined_in_stmts(&arm.body, out);
                }
            }
            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                if let Some(b) = binding {
                    out.insert(*b);
                }
                collect_defined_in_expr(resource, out);
                collect_defined_in_stmts(body, out);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                collect_defined_in_stmts(body, out);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn collect_defined_in_pattern(pat: &BirPattern, out: &mut HashSet<LocalId>) {
    match pat {
        BirPattern::Bind { local, .. } => {
            out.insert(*local);
        }
        BirPattern::Tuple(ps) | BirPattern::Or(ps) => {
            for p in ps {
                collect_defined_in_pattern(p, out);
            }
        }
        BirPattern::Variant { fields, .. } => {
            for (_, p) in fields {
                collect_defined_in_pattern(p, out);
            }
        }
        BirPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_defined_in_pattern(p, out);
            }
        }
        BirPattern::Wildcard | BirPattern::Literal(_) => {}
    }
}

fn collect_defined_in_expr(expr: &BirExpr, out: &mut HashSet<LocalId>) {
    match &expr.kind {
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            collect_defined_in_stmts(stmts, out);
            if let Some(t) = tail {
                collect_defined_in_expr(t, out);
            }
        }
        BirExprKind::Spawn { body, .. } => collect_defined_in_stmts(body, out),
        BirExprKind::Closure { params, body, .. } => {
            for (lid, _, _) in params {
                out.insert(*lid);
            }
            collect_defined_in_expr(body, out);
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_defined_in_expr(cond, out);
            collect_defined_in_expr(then_expr, out);
            collect_defined_in_expr(else_expr, out);
        }
        BirExprKind::Call { callee, args, .. } => {
            if let BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) = callee {
                collect_defined_in_expr(receiver, out);
            }
            for a in args {
                collect_defined_in_expr(a, out);
            }
        }
        BirExprKind::Binary { lhs, rhs, .. } => {
            collect_defined_in_expr(lhs, out);
            collect_defined_in_expr(rhs, out);
        }
        BirExprKind::Unary { operand, .. }
        | BirExprKind::Cast { expr: operand, .. }
        | BirExprKind::Field { base: operand, .. }
        | BirExprKind::Some(operand)
        | BirExprKind::Ok(operand)
        | BirExprKind::Err(operand)
        | BirExprKind::TryPropagate(operand)
        | BirExprKind::Await { inner: operand }
        | BirExprKind::Raise(operand)
        | BirExprKind::Move(operand)
        | BirExprKind::Copy(operand)
        | BirExprKind::Borrow(operand)
        | BirExprKind::MutBorrow(operand)
        | BirExprKind::Clone { expr: operand, .. }
        | BirExprKind::WrapPtr { expr: operand, .. }
        | BirExprKind::UnwrapPtr { expr: operand, .. } => collect_defined_in_expr(operand, out),
        BirExprKind::Index { base, index } => {
            collect_defined_in_expr(base, out);
            collect_defined_in_expr(index, out);
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                collect_defined_in_expr(e, out);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_defined_in_expr(k, out);
                collect_defined_in_expr(v, out);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_defined_in_expr(v, out);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, v) in fields {
                collect_defined_in_expr(v, out);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr, .. } = p {
                    collect_defined_in_expr(expr, out);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_defined_in_expr(s, out);
            }
            if let Some(e) = end {
                collect_defined_in_expr(e, out);
            }
        }
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}

fn rewrite_bir_stmt(
    stmt: &mut BirStmt,
    locals: &[bag_bir::BirLocal],
    defined: &HashSet<LocalId>,
    idx: &ExternalBirIndex<'_>,
    call_arg_names: &HashMap<Span, Vec<Option<String>>>,
) {
    match &mut stmt.kind {
        BirStmtKind::Let { value, .. } | BirStmtKind::Expr(value) | BirStmtKind::Raise(value) => {
            rewrite_bir_expr(value, locals, defined, idx, call_arg_names)
        }
        BirStmtKind::Assign { target, value } | BirStmtKind::AugAssign { target, value, .. } => {
            rewrite_bir_place(target, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(value, locals, defined, idx, call_arg_names);
        }
        BirStmtKind::Return(Some(e)) => rewrite_bir_expr(e, locals, defined, idx, call_arg_names),
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            rewrite_bir_expr(cond, locals, defined, idx, call_arg_names);
            for s in then_body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
            for s in else_body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirStmtKind::While { cond, body } => {
            rewrite_bir_expr(cond, locals, defined, idx, call_arg_names);
            for s in body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            rewrite_bir_expr(iter, locals, defined, idx, call_arg_names);
            for s in body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            rewrite_bir_expr(scrutinee, locals, defined, idx, call_arg_names);
            for arm in arms {
                rewrite_bir_pattern(&mut arm.pattern, idx);
                if let Some(ref mut g) = arm.guard {
                    rewrite_bir_expr(g, locals, defined, idx, call_arg_names);
                }
                for s in &mut arm.body {
                    rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            rewrite_bir_expr(resource, locals, defined, idx, call_arg_names);
            for s in body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
    }
}

fn rewrite_bir_place(
    place: &mut BirPlace,
    locals: &[bag_bir::BirLocal],
    defined: &HashSet<LocalId>,
    idx: &ExternalBirIndex<'_>,
    call_arg_names: &HashMap<Span, Vec<Option<String>>>,
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            rewrite_bir_place(base, locals, defined, idx, call_arg_names);
        }
        BirPlace::Index { base, index } => {
            rewrite_bir_place(base, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(index, locals, defined, idx, call_arg_names);
        }
    }
}

fn rewrite_bir_pattern(pat: &mut BirPattern, idx: &ExternalBirIndex<'_>) {
    match pat {
        BirPattern::Variant {
            enum_name, fields, ..
        } => {
            if let Some(canon) = idx.canonicalize_path(enum_name) {
                if idx.enums.contains_key(&canon) {
                    *enum_name = canon;
                }
            }
            for (_, p) in fields {
                rewrite_bir_pattern(p, idx);
            }
        }
        BirPattern::Struct {
            struct_name,
            fields,
        } => {
            if let Some(canon) = idx.canonicalize_path(struct_name) {
                if idx.structs.contains_key(&canon) {
                    *struct_name = canon;
                }
            }
            for (_, p) in fields {
                rewrite_bir_pattern(p, idx);
            }
        }
        BirPattern::Tuple(ps) | BirPattern::Or(ps) => {
            for p in ps {
                rewrite_bir_pattern(p, idx);
            }
        }
        BirPattern::Wildcard | BirPattern::Bind { .. } | BirPattern::Literal(_) => {}
    }
}

fn rewrite_bir_expr(
    expr: &mut BirExpr,
    locals: &[bag_bir::BirLocal],
    defined: &HashSet<LocalId>,
    idx: &ExternalBirIndex<'_>,
    call_arg_names: &HashMap<Span, Vec<Option<String>>>,
) {
    rewrite_bir_type(&mut expr.ty, idx);
    let span = expr.span;

    match &mut expr.kind {
        BirExprKind::Local(lid) => {
            if !defined.contains(lid) {
                if let Some(local) = locals.iter().find(|l| l.id == *lid) {
                    if let Some(canon) = idx.canonicalize_path(&local.name) {
                        if let Some(c) = idx.consts.get(&canon) {
                            if c.ty == BirType::Str {
                                expr.kind = BirExprKind::Call {
                                    callee: BirCallee::Method {
                                        receiver: Box::new(BirExpr::new(
                                            BirExprKind::ExternalPath(canon),
                                            BirType::Str,
                                            span,
                                        )),
                                        name: "to_string".to_owned(),
                                    },
                                    type_args: Vec::new(),
                                    args: Vec::new(),
                                };
                            } else {
                                expr.kind = BirExprKind::ExternalPath(canon);
                            }
                        } else if idx.fns.contains_key(&canon) {
                            expr.kind = BirExprKind::ExternalPath(canon);
                        }
                    }
                }
            }
        }
        BirExprKind::ExternalPath(path) => {
            if let Some(canon) = idx.canonicalize_path(path) {
                if let Some(c) = idx.consts.get(&canon) {
                    if c.ty == BirType::Str {
                        expr.kind = BirExprKind::Call {
                            callee: BirCallee::Method {
                                receiver: Box::new(BirExpr::new(
                                    BirExprKind::ExternalPath(canon),
                                    BirType::Str,
                                    span,
                                )),
                                name: "to_string".to_owned(),
                            },
                            type_args: Vec::new(),
                            args: Vec::new(),
                        };
                        return;
                    }
                }
                *path = canon;
            }
        }
        BirExprKind::Call {
            callee,
            type_args,
            args,
        } => {
            for t in type_args.iter_mut() {
                rewrite_bir_type(t, idx);
            }
            for a in args.iter_mut() {
                rewrite_bir_expr(a, locals, defined, idx, call_arg_names);
            }
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    rewrite_bir_expr(receiver, locals, defined, idx, call_arg_names);
                }
                BirCallee::External(raw_path) => {
                    let Some(canon) = idx.canonicalize_path(raw_path) else {
                        return;
                    };
                    // 1. Imported Struct constructor (`User("Alice", 30)` / `models.user.User(...)`)
                    if let Some(&(ext_sid, ext_struct)) = idx.structs.get(&canon) {
                        let moved_args = std::mem::take(args);
                        let moved_targs = std::mem::take(type_args);
                        let arg_names = call_arg_names.get(&span);
                        let fields = order_struct_init_fields(ext_struct, moved_args, arg_names);
                        expr.kind = BirExprKind::StructInit {
                            struct_id: ext_sid,
                            name: canon,
                            type_args: moved_targs,
                            fields,
                        };
                        return;
                    }
                    // 2. Imported Enum variant constructor (`Color.Rgb(1, 2, 3)`)
                    if let Some((enum_canon, var_name)) = canon.rsplit_once("::") {
                        if let Some(&(ext_eid, ext_enum)) = idx.enums.get(enum_canon) {
                            if let Some(v) = ext_enum.variants.iter().find(|v| v.name == var_name) {
                                let moved_args = std::mem::take(args);
                                let moved_targs = std::mem::take(type_args);
                                let is_tuple = v.fields.iter().all(|f| {
                                    f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit())
                                });
                                let vfields = if is_tuple {
                                    moved_args.into_iter().map(|a| (None, a)).collect()
                                } else {
                                    let arg_names = call_arg_names.get(&span);
                                    order_named_fields(&v.fields, moved_args, arg_names)
                                        .into_iter()
                                        .map(|(n, e)| (Some(n), e))
                                        .collect()
                                };
                                expr.kind = BirExprKind::EnumInit {
                                    enum_id: ext_eid,
                                    enum_name: enum_canon.to_owned(),
                                    variant: var_name.to_owned(),
                                    type_args: moved_targs,
                                    fields: vfields,
                                };
                                return;
                            }
                        }
                    }
                    // 3. Imported Function or Static Method (`utils::add`, `User::new`)
                    if let Some(ext_fn) = idx.fns.get(&canon) {
                        if let Some(arg_names) = call_arg_names.get(&span) {
                            if arg_names.iter().any(Option::is_some) {
                                let moved_args = std::mem::take(args);
                                *args = reorder_fn_call_args(ext_fn, moved_args, arg_names);
                            }
                        }
                    }
                    *raw_path = canon;
                }
                BirCallee::Fn(_, _) | BirCallee::Builtin(_) => {}
            }
        }
        BirExprKind::Binary { lhs, rhs, .. } => {
            rewrite_bir_expr(lhs, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(rhs, locals, defined, idx, call_arg_names);
        }
        BirExprKind::Unary { operand, .. }
        | BirExprKind::Cast { expr: operand, .. }
        | BirExprKind::Field { base: operand, .. }
        | BirExprKind::Some(operand)
        | BirExprKind::Ok(operand)
        | BirExprKind::Err(operand)
        | BirExprKind::TryPropagate(operand)
        | BirExprKind::Await { inner: operand }
        | BirExprKind::Raise(operand)
        | BirExprKind::Move(operand)
        | BirExprKind::Copy(operand)
        | BirExprKind::Borrow(operand)
        | BirExprKind::MutBorrow(operand)
        | BirExprKind::Clone { expr: operand, .. }
        | BirExprKind::WrapPtr { expr: operand, .. }
        | BirExprKind::UnwrapPtr { expr: operand, .. } => {
            rewrite_bir_expr(operand, locals, defined, idx, call_arg_names);
        }
        BirExprKind::Index { base, index } => {
            rewrite_bir_expr(base, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(index, locals, defined, idx, call_arg_names);
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                rewrite_bir_expr(e, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                rewrite_bir_expr(k, locals, defined, idx, call_arg_names);
                rewrite_bir_expr(v, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::StructInit {
            fields, type_args, ..
        } => {
            for t in type_args {
                rewrite_bir_type(t, idx);
            }
            for (_, v) in fields {
                rewrite_bir_expr(v, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::EnumInit {
            fields, type_args, ..
        } => {
            for t in type_args {
                rewrite_bir_type(t, idx);
            }
            for (_, v) in fields {
                rewrite_bir_expr(v, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr, .. } = p {
                    rewrite_bir_expr(expr, locals, defined, idx, call_arg_names);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rewrite_bir_expr(s, locals, defined, idx, call_arg_names);
            }
            if let Some(e) = end {
                rewrite_bir_expr(e, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            rewrite_bir_expr(cond, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(then_expr, locals, defined, idx, call_arg_names);
            rewrite_bir_expr(else_expr, locals, defined, idx, call_arg_names);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
            if let Some(t) = tail {
                rewrite_bir_expr(t, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            for s in body {
                rewrite_bir_stmt(s, locals, defined, idx, call_arg_names);
            }
        }
        BirExprKind::Closure {
            params,
            ret_ty,
            body,
            ..
        } => {
            for (_, _, pty) in params {
                rewrite_bir_type(pty, idx);
            }
            rewrite_bir_type(ret_ty, idx);
            rewrite_bir_expr(body, locals, defined, idx, call_arg_names);
        }
        BirExprKind::Lit(_) | BirExprKind::InlineRust { .. } => {}
    }
}

fn order_struct_init_fields(
    ext_struct: &BirStruct,
    args: Vec<BirExpr>,
    arg_names: Option<&Vec<Option<String>>>,
) -> Vec<(String, BirExpr)> {
    order_named_fields(&ext_struct.fields, args, arg_names)
}

fn order_named_fields(
    fields: &[bag_bir::BirField],
    args: Vec<BirExpr>,
    arg_names: Option<&Vec<Option<String>>>,
) -> Vec<(String, BirExpr)> {
    let mut slots: Vec<Option<BirExpr>> = (0..fields.len()).map(|_| None).collect();
    let mut pos = 0usize;
    for (i, arg) in args.into_iter().enumerate() {
        let named = arg_names
            .and_then(|ns| ns.get(i))
            .and_then(Option::as_deref);
        if let Some(fname) = named {
            if let Some(fidx) = fields.iter().position(|f| f.name == fname) {
                slots[fidx] = Some(arg);
                continue;
            }
        }
        while pos < slots.len() && slots[pos].is_some() {
            pos += 1;
        }
        if pos < slots.len() {
            slots[pos] = Some(arg);
            pos += 1;
        }
    }
    let mut out = Vec::with_capacity(fields.len());
    for (f, slot) in fields.iter().zip(slots) {
        if let Some(val) = slot {
            out.push((f.name.clone(), val));
        }
    }
    out
}

fn reorder_fn_call_args(
    ext_fn: &BirFn,
    args: Vec<BirExpr>,
    arg_names: &[Option<String>],
) -> Vec<BirExpr> {
    let params: Vec<&bag_bir::BirParam> = ext_fn.params.iter().filter(|p| !p.is_self).collect();
    let mut slots: Vec<Option<BirExpr>> = (0..params.len()).map(|_| None).collect();
    let mut pos = 0usize;
    for (i, arg) in args.into_iter().enumerate() {
        if let Some(pname) = arg_names.get(i).and_then(Option::as_deref) {
            if let Some(pidx) = params.iter().position(|p| p.name == pname) {
                slots[pidx] = Some(arg);
                continue;
            }
        }
        while pos < slots.len() && slots[pos].is_some() {
            pos += 1;
        }
        if pos < slots.len() {
            slots[pos] = Some(arg);
            pos += 1;
        }
    }
    slots.into_iter().flatten().collect()
}

fn collect_call_arg_names(arena: &AstArena, module: &Module) -> HashMap<Span, Vec<Option<String>>> {
    let mut out = HashMap::new();
    for &item_id in &module.items {
        collect_call_arg_names_item(arena, item_id, &mut out);
    }
    out
}

fn collect_call_arg_names_item(
    arena: &AstArena,
    item_id: ItemId,
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    match &arena.item(item_id).kind {
        ItemKind::Fn(f) => collect_call_arg_names_fn(arena, f, out),
        ItemKind::Struct(s) => {
            for f in &s.fields {
                if let Some(d) = f.default {
                    collect_call_arg_names_expr(arena, d, out);
                }
            }
            for m in &s.methods {
                collect_call_arg_names_fn(arena, m, out);
            }
        }
        ItemKind::Enum(e) => {
            for v in &e.variants {
                if let VariantFields::Struct(fs) = &v.fields {
                    for f in fs {
                        if let Some(d) = f.default {
                            collect_call_arg_names_expr(arena, d, out);
                        }
                    }
                }
            }
            for m in &e.methods {
                collect_call_arg_names_fn(arena, m, out);
            }
        }
        ItemKind::Protocol(p) => {
            for m in &p.methods {
                collect_call_arg_names_fn(arena, m, out);
            }
        }
        ItemKind::Impl(im) => {
            for m in &im.methods {
                collect_call_arg_names_fn(arena, m, out);
            }
        }
        ItemKind::Const(c) => collect_call_arg_names_expr(arena, c.value, out),
        ItemKind::TypeAlias(_)
        | ItemKind::Import(_)
        | ItemKind::InlineRust { .. }
        | ItemKind::Error => {}
    }
}

fn collect_call_arg_names_fn(
    arena: &AstArena,
    f: &FnDecl,
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    for p in &f.params {
        if let Some(d) = p.default {
            collect_call_arg_names_expr(arena, d, out);
        }
    }
    if let Some(b) = &f.body {
        collect_call_arg_names_block(arena, b, out);
    }
}

fn collect_call_arg_names_block(
    arena: &AstArena,
    b: &Block,
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    for &s in &b.stmts {
        collect_call_arg_names_stmt(arena, s, out);
    }
    if let Some(t) = b.tail {
        collect_call_arg_names_expr(arena, t, out);
    }
}

fn collect_call_arg_names_stmt(
    arena: &AstArena,
    stmt_id: StmtId,
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    match &arena.stmt(stmt_id).kind {
        StmtKind::Let { value, .. } | StmtKind::Expr(value) | StmtKind::Raise(value) => {
            collect_call_arg_names_expr(arena, *value, out);
        }
        StmtKind::Assign { target, value, .. } | StmtKind::AugAssign { target, value, .. } => {
            collect_call_arg_names_expr(arena, *target, out);
            collect_call_arg_names_expr(arena, *value, out);
        }
        StmtKind::Return(Some(e)) | StmtKind::Break(Some(e)) => {
            collect_call_arg_names_expr(arena, *e, out);
        }
        StmtKind::If {
            cond,
            then_block,
            elifs,
            else_block,
        } => {
            collect_call_arg_names_expr(arena, *cond, out);
            collect_call_arg_names_block(arena, then_block, out);
            for (c, b) in elifs {
                collect_call_arg_names_expr(arena, *c, out);
                collect_call_arg_names_block(arena, b, out);
            }
            if let Some(eb) = else_block {
                collect_call_arg_names_block(arena, eb, out);
            }
        }
        StmtKind::While { cond, body } => {
            collect_call_arg_names_expr(arena, *cond, out);
            collect_call_arg_names_block(arena, body, out);
        }
        StmtKind::For { iter, body, .. } => {
            collect_call_arg_names_expr(arena, *iter, out);
            collect_call_arg_names_block(arena, body, out);
        }
        StmtKind::Match { scrutinee, arms } => {
            collect_call_arg_names_expr(arena, *scrutinee, out);
            for arm in arms {
                if let Some(g) = arm.guard {
                    collect_call_arg_names_expr(arena, g, out);
                }
                collect_call_arg_names_block(arena, &arm.body, out);
            }
        }
        StmtKind::Try {
            body,
            excepts,
            finally,
        } => {
            collect_call_arg_names_block(arena, body, out);
            for ex in excepts {
                collect_call_arg_names_block(arena, &ex.body, out);
            }
            if let Some(fb) = finally {
                collect_call_arg_names_block(arena, fb, out);
            }
        }
        StmtKind::With { items, body } => {
            for it in items {
                collect_call_arg_names_expr(arena, it.expr, out);
            }
            collect_call_arg_names_block(arena, body, out);
        }
        StmtKind::Spawn { body } | StmtKind::Unsafe { body } => {
            collect_call_arg_names_block(arena, body, out);
        }
        StmtKind::Item(id) => collect_call_arg_names_item(arena, *id, out),
        _ => {}
    }
}

fn collect_call_arg_names_expr(
    arena: &AstArena,
    expr_id: ExprId,
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    let expr = arena.expr(expr_id);
    match &expr.kind {
        ExprKind::Call { callee, args, .. } => {
            let names: Vec<Option<String>> = args
                .iter()
                .map(|a| a.name.map(|s| arena.resolve(s).to_owned()))
                .collect();
            out.insert(expr.span, names);
            collect_call_arg_names_expr(arena, *callee, out);
            for a in args {
                collect_call_arg_names_expr(arena, a.value, out);
            }
        }
        ExprKind::Field { object, .. }
        | ExprKind::Unary {
            operand: object, ..
        }
        | ExprKind::TryPropagate(object)
        | ExprKind::Cast { expr: object, .. } => {
            collect_call_arg_names_expr(arena, *object, out);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_call_arg_names_expr(arena, *lhs, out);
            collect_call_arg_names_expr(arena, *rhs, out);
        }
        ExprKind::Index { object, index } => {
            collect_call_arg_names_expr(arena, *object, out);
            collect_call_arg_names_expr(arena, *index, out);
        }
        ExprKind::Slice {
            object,
            start,
            end,
            step,
        } => {
            collect_call_arg_names_expr(arena, *object, out);
            if let Some(s) = *start {
                collect_call_arg_names_expr(arena, s, out);
            }
            if let Some(e) = *end {
                collect_call_arg_names_expr(arena, e, out);
            }
            if let Some(st) = *step {
                collect_call_arg_names_expr(arena, st, out);
            }
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = *start {
                collect_call_arg_names_expr(arena, s, out);
            }
            if let Some(e) = *end {
                collect_call_arg_names_expr(arena, e, out);
            }
        }
        ExprKind::Tuple(es) | ExprKind::List(es) => {
            for &e in es {
                collect_call_arg_names_expr(arena, e, out);
            }
        }
        ExprKind::Dict(entries) => {
            for &(k, v) in entries {
                collect_call_arg_names_expr(arena, k, out);
                collect_call_arg_names_expr(arena, v, out);
            }
        }
        ExprKind::ListComp { element, clauses } => {
            collect_call_arg_names_comp(arena, clauses, out);
            collect_call_arg_names_expr(arena, *element, out);
        }
        ExprKind::DictComp {
            key,
            value,
            clauses,
        } => {
            collect_call_arg_names_comp(arena, clauses, out);
            collect_call_arg_names_expr(arena, *key, out);
            collect_call_arg_names_expr(arena, *value, out);
        }
        ExprKind::FString(segs) => {
            for s in segs {
                if let FStringSegment::Expr { expr, .. } = s {
                    collect_call_arg_names_expr(arena, *expr, out);
                }
            }
        }
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_call_arg_names_expr(arena, *cond, out);
            collect_call_arg_names_expr(arena, *then_expr, out);
            collect_call_arg_names_expr(arena, *else_expr, out);
        }
        ExprKind::MatchExpr { scrutinee, arms } => {
            collect_call_arg_names_expr(arena, *scrutinee, out);
            for arm in arms {
                if let Some(g) = arm.guard {
                    collect_call_arg_names_expr(arena, g, out);
                }
                collect_call_arg_names_block(arena, &arm.body, out);
            }
        }
        ExprKind::Lambda { body, .. } => collect_call_arg_names_expr(arena, *body, out),
        ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => {
            collect_call_arg_names_block(arena, b, out);
        }
        _ => {}
    }
}

fn collect_call_arg_names_comp(
    arena: &AstArena,
    clauses: &[CompClause],
    out: &mut HashMap<Span, Vec<Option<String>>>,
) {
    for c in clauses {
        collect_call_arg_names_expr(arena, c.iter, out);
        if let Some(cond) = c.cond {
            collect_call_arg_names_expr(arena, cond, out);
        }
    }
}

// Post-Ownership Cross-Module Borrow Mode Adaptation

fn adapt_cross_module_borrows(bir: &mut BirModule, dep_birs: &HashMap<Vec<String>, BirModule>) {
    let empty_arena = AstArena::new();
    let empty_mod = Module {
        file: FileId::DUMMY,
        items: Vec::new(),
        span: Span::dummy(),
    };
    let idx = ExternalBirIndex::build(&empty_arena, &empty_mod, dep_birs);

    for func in &mut bir.functions {
        let param_borrows: HashMap<LocalId, BorrowMode> =
            func.params.iter().map(|p| (p.local, p.borrow)).collect();
        let mut mut_locals_needed: HashSet<LocalId> = HashSet::new();
        for stmt in &mut func.body {
            adapt_stmt_borrows(stmt, &idx, &param_borrows, &mut mut_locals_needed);
        }
        for lid in mut_locals_needed {
            if param_borrows.get(&lid) == Some(&BorrowMode::SharedRef) {
                continue;
            }
            if let Some(local) = func.locals.iter_mut().find(|l| l.id == lid) {
                local.is_mut = true;
            }
        }
    }
}

fn adapt_stmt_borrows(
    stmt: &mut BirStmt,
    idx: &ExternalBirIndex<'_>,
    param_borrows: &HashMap<LocalId, BorrowMode>,
    mut_locals: &mut HashSet<LocalId>,
) {
    match &mut stmt.kind {
        BirStmtKind::Let { value, .. }
        | BirStmtKind::Assign { value, .. }
        | BirStmtKind::AugAssign { value, .. }
        | BirStmtKind::Expr(value)
        | BirStmtKind::Raise(value) => {
            adapt_expr_borrows(value, idx, param_borrows, mut_locals);
        }
        BirStmtKind::Return(Some(e)) => adapt_expr_borrows(e, idx, param_borrows, mut_locals),
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            adapt_expr_borrows(cond, idx, param_borrows, mut_locals);
            for s in then_body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
            for s in else_body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirStmtKind::While { cond, body } => {
            adapt_expr_borrows(cond, idx, param_borrows, mut_locals);
            for s in body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            adapt_expr_borrows(iter, idx, param_borrows, mut_locals);
            for s in body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            adapt_expr_borrows(scrutinee, idx, param_borrows, mut_locals);
            for arm in arms {
                if let Some(ref mut g) = arm.guard {
                    adapt_expr_borrows(g, idx, param_borrows, mut_locals);
                }
                for s in &mut arm.body {
                    adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            adapt_expr_borrows(resource, idx, param_borrows, mut_locals);
            for s in body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
    }
}

fn adapt_expr_borrows(
    expr: &mut BirExpr,
    idx: &ExternalBirIndex<'_>,
    param_borrows: &HashMap<LocalId, BorrowMode>,
    mut_locals: &mut HashSet<LocalId>,
) {
    match &mut expr.kind {
        BirExprKind::Call { callee, args, .. } => {
            for a in args.iter_mut() {
                adapt_expr_borrows(a, idx, param_borrows, mut_locals);
            }
            match callee {
                BirCallee::External(path) => {
                    if let Some(target_fn) = idx.fns.get(path.as_str()) {
                        let expected: Vec<BorrowMode> = target_fn
                            .params
                            .iter()
                            .filter(|p| !p.is_self)
                            .map(|p| p.borrow)
                            .collect();
                        for (arg, mode) in args.iter_mut().zip(expected) {
                            adapt_arg_to_mode(arg, mode, param_borrows, mut_locals);
                        }
                    }
                }
                BirCallee::Method { receiver, name } => {
                    adapt_expr_borrows(receiver, idx, param_borrows, mut_locals);
                    if let Some(owner_name) = external_type_name(&receiver.ty) {
                        if let Some(target_method) =
                            idx.methods.get(&(owner_name.to_owned(), name.clone()))
                        {
                            if target_method
                                .params
                                .first()
                                .is_some_and(|p| p.is_self && p.borrow == BorrowMode::MutRef)
                            {
                                if let Some(root) = root_local_of_expr(receiver) {
                                    mut_locals.insert(root);
                                }
                            }
                            let expected: Vec<BorrowMode> = target_method
                                .params
                                .iter()
                                .filter(|p| !p.is_self)
                                .map(|p| p.borrow)
                                .collect();
                            for (arg, mode) in args.iter_mut().zip(expected) {
                                adapt_arg_to_mode(arg, mode, param_borrows, mut_locals);
                            }
                        }
                    }
                }
                BirCallee::Value(recv) => adapt_expr_borrows(recv, idx, param_borrows, mut_locals),
                BirCallee::Fn(_, _) | BirCallee::Builtin(_) => {}
            }
        }
        BirExprKind::Binary { lhs, rhs, .. } => {
            adapt_expr_borrows(lhs, idx, param_borrows, mut_locals);
            adapt_expr_borrows(rhs, idx, param_borrows, mut_locals);
        }
        BirExprKind::Unary { operand, .. }
        | BirExprKind::Cast { expr: operand, .. }
        | BirExprKind::Field { base: operand, .. }
        | BirExprKind::Some(operand)
        | BirExprKind::Ok(operand)
        | BirExprKind::Err(operand)
        | BirExprKind::TryPropagate(operand)
        | BirExprKind::Await { inner: operand }
        | BirExprKind::Raise(operand)
        | BirExprKind::Move(operand)
        | BirExprKind::Copy(operand)
        | BirExprKind::Borrow(operand)
        | BirExprKind::MutBorrow(operand)
        | BirExprKind::Clone { expr: operand, .. }
        | BirExprKind::WrapPtr { expr: operand, .. }
        | BirExprKind::UnwrapPtr { expr: operand, .. } => {
            adapt_expr_borrows(operand, idx, param_borrows, mut_locals);
        }
        BirExprKind::Index { base, index } => {
            adapt_expr_borrows(base, idx, param_borrows, mut_locals);
            adapt_expr_borrows(index, idx, param_borrows, mut_locals);
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                adapt_expr_borrows(e, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                adapt_expr_borrows(k, idx, param_borrows, mut_locals);
                adapt_expr_borrows(v, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                adapt_expr_borrows(v, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, v) in fields {
                adapt_expr_borrows(v, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr, .. } = p {
                    adapt_expr_borrows(expr, idx, param_borrows, mut_locals);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                adapt_expr_borrows(s, idx, param_borrows, mut_locals);
            }
            if let Some(e) = end {
                adapt_expr_borrows(e, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            adapt_expr_borrows(cond, idx, param_borrows, mut_locals);
            adapt_expr_borrows(then_expr, idx, param_borrows, mut_locals);
            adapt_expr_borrows(else_expr, idx, param_borrows, mut_locals);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
            if let Some(t) = tail {
                adapt_expr_borrows(t, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            for s in body {
                adapt_stmt_borrows(s, idx, param_borrows, mut_locals);
            }
        }
        BirExprKind::Closure { body, .. } => {
            adapt_expr_borrows(body, idx, param_borrows, mut_locals);
        }
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}

fn external_type_name(ty: &BirType) -> Option<&str> {
    match ty {
        BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => external_type_name(inner),
        BirType::Struct { name, .. } | BirType::Enum { name, .. }
            if name.starts_with("crate::") =>
        {
            Some(name.as_str())
        }
        _ => None,
    }
}

fn root_local_of_expr(expr: &BirExpr) -> Option<LocalId> {
    match &expr.kind {
        BirExprKind::Local(id) => Some(*id),
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Index { base: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. } => root_local_of_expr(e),
        _ => None,
    }
}

fn peel_move_copy_implicit_clone(expr: BirExpr) -> BirExpr {
    match expr.kind {
        BirExprKind::Move(inner)
        | BirExprKind::Copy(inner)
        | BirExprKind::Clone {
            expr: inner,
            implicit: true,
        } => peel_move_copy_implicit_clone(*inner),
        _ => expr,
    }
}

fn adapt_arg_to_mode(
    arg: &mut BirExpr,
    expected: BorrowMode,
    param_borrows: &HashMap<LocalId, BorrowMode>,
    mut_locals: &mut HashSet<LocalId>,
) {
    let span = arg.span;
    let placeholder = BirExpr::new(BirExprKind::Lit(bag_bir::BirLit::Unit), BirType::Unit, span);
    let owned = std::mem::replace(arg, placeholder);

    match expected {
        BorrowMode::SharedRef => {
            if matches!(
                owned.kind,
                BirExprKind::Borrow(_) | BirExprKind::MutBorrow(_)
            ) {
                *arg = owned;
                return;
            }
            let peeled = peel_move_copy_implicit_clone(owned);
            if let BirExprKind::Local(lid) = peeled.kind {
                if matches!(
                    param_borrows.get(&lid),
                    Some(BorrowMode::SharedRef | BorrowMode::MutRef)
                ) {
                    *arg = peeled;
                    return;
                }
            }
            let ref_ty = BirType::borrowed(BorrowMode::SharedRef, peeled.ty.clone());
            *arg = BirExpr::new(BirExprKind::Borrow(Box::new(peeled)), ref_ty, span);
        }
        BorrowMode::MutRef => {
            if matches!(owned.kind, BirExprKind::MutBorrow(_)) {
                if let Some(root) = root_local_of_expr(&owned) {
                    mut_locals.insert(root);
                }
                *arg = owned;
                return;
            }
            let inner = match owned.kind {
                BirExprKind::Borrow(b) => peel_move_copy_implicit_clone(*b),
                _ => peel_move_copy_implicit_clone(owned),
            };
            if let BirExprKind::Local(lid) = inner.kind {
                if param_borrows.get(&lid) == Some(&BorrowMode::MutRef) {
                    *arg = inner;
                    return;
                }
            }
            if let Some(root) = root_local_of_expr(&inner) {
                mut_locals.insert(root);
            }
            let ref_ty = BirType::borrowed(BorrowMode::MutRef, inner.ty.clone());
            *arg = BirExpr::new(BirExprKind::MutBorrow(Box::new(inner)), ref_ty, span);
        }
        BorrowMode::Owned => {
            if let BirExprKind::Borrow(inner) = owned.kind {
                *arg = *inner;
            } else {
                *arg = owned;
            }
        }
    }
}

// Comprehensive Multi-File Project Unit & E2E Integration Tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_file, check_file, run_file, BuildOptions, CompileOptions};

    fn write_project_file(root: &Path, rel: &str, content: &str) -> PathBuf {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, content).expect("write fixture file");
        path
    }

    #[test]
    fn e2e_multi_file_imports_aliases_and_from_import_run_cleanly() {
        let guard = crate::test_util::TempDirGuard::new("basic_utils");
        let root = &guard.path;
        write_project_file(
            root,
            "src/utils.bag",
            r#"pub def add(a, b):
    return a + b

pub def helper(x: int) -> int:
    return x * 10

pub def greet_name(name: str) -> str:
    return f"hi {name}"
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import utils
import utils as u
from utils import helper, greet_name as say_hi

def main():
    a = utils.add(2, 3)
    b = u.add(10, 20)
    c = helper(4)
    println(a)
    println(b)
    println(c)
    println(say_hi("baguette"))
"#,
        );

        let run = run_file(&main, &BuildOptions::default(), &[]).expect("run multi-file project");
        assert!(
            run.build.ok(),
            "build failed:\n{}\nrust:\n{}",
            run.build.rendered_diagnostics,
            run.build.compile.codegen.rust_source
        );
        assert_eq!(run.exit_code, Some(0));
        let lines: Vec<&str> = run.stdout.lines().collect();
        assert_eq!(lines, vec!["5", "30", "40", "hi baguette"]);
    }

    #[test]
    fn e2e_nested_submodule_struct_methods_and_cross_module_functions() {
        let guard = crate::test_util::TempDirGuard::new("nested_models");
        let root = &guard.path;
        write_project_file(
            root,
            "src/models/user.bag",
            r#"pub struct User:
    pub name: str
    pub age: int

    pub def greet(self) -> str:
        return f"Hello, {self.name} ({self.age})!"

    pub def birthday(self):
        self.age += 1

pub def greet(u: User) -> str:
    return u.greet()
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import models.user
import models.user as mu
from models.user import User, greet

def main():
    u1 = User("Alice", 30)
    u1.birthday()
    println(u1.name)
    println(u1.greet())
    println(greet(u1))
    u2 = models.user.User(age=25, name="Bob")
    println(mu.greet(u2))
"#,
        );

        let run =
            run_file(&main, &BuildOptions::default(), &[]).expect("run nested module project");
        assert!(
            run.build.ok(),
            "build failed:\n{}\nrust:\n{}",
            run.build.rendered_diagnostics,
            run.build.compile.codegen.rust_source
        );
        assert_eq!(run.exit_code, Some(0));
        let lines: Vec<&str> = run.stdout.lines().collect();
        assert_eq!(
            lines,
            vec![
                "Alice",
                "Hello, Alice (31)!",
                "Hello, Alice (31)!",
                "Hello, Bob (25)!"
            ]
        );
    }

    #[test]
    fn static_typecheck_catches_bad_call_to_unannotated_pub_def_in_other_module() {
        let guard = crate::test_util::TempDirGuard::new("unannotated_check");
        let root = &guard.path;
        write_project_file(
            root,
            "src/utils.bag",
            r#"pub def double(x):
    return x * 2

pub def add(a, b):
    return a + b
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import utils

def main():
    x = utils.double("not_an_int")
    y = utils.add(true, false)
    println(x)
    println(y)
"#,
        );

        let check = check_file(&main, &CompileOptions::default()).expect("check project");
        assert!(
            !check.ok(),
            "expected type errors on invalid cross-module calls"
        );
        let codes_found: Vec<_> = check
            .diagnostics
            .diagnostics()
            .iter()
            .filter_map(|d| d.code)
            .collect();
        assert!(
            codes_found.contains(&codes::E0300),
            "expected E0300 for `utils.double(\"not_an_int\")`, got: {codes_found:?}"
        );
        assert!(
            codes_found.contains(&codes::E0302),
            "expected E0302 for `utils.add(true, false)`, got: {codes_found:?}"
        );
    }

    #[test]
    fn privacy_error_on_non_pub_function_in_other_module() {
        let guard = crate::test_util::TempDirGuard::new("privacy_err");
        let root = &guard.path;
        write_project_file(
            root,
            "src/utils.bag",
            r#"pub def open_fn(x: int) -> int:
    return x + 1

def secret_fn(x: int) -> int:
    return x - 1
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import utils
from utils import secret_fn

def main():
    a = utils.secret_fn(5)
    b = secret_fn(5)
    println(a + b)
"#,
        );

        let check = check_file(&main, &CompileOptions::default()).expect("check project");
        assert!(!check.ok(), "expected privacy error E0203");
        let e0203_count = check
            .diagnostics
            .diagnostics()
            .iter()
            .filter(|d| d.code == Some(codes::E0203))
            .count();
        assert!(
            e0203_count >= 2,
            "expected E0203 for both `from utils import secret_fn` and `utils.secret_fn`, got: {:?}",
            check.diagnostics.diagnostics()
        );
    }

    #[test]
    fn circular_import_emits_crisp_cycle_diagnostic() {
        let guard = crate::test_util::TempDirGuard::new("cycle_err");
        let root = &guard.path;
        write_project_file(
            root,
            "src/a.bag",
            r#"import b

pub def fa() -> int:
    return b.fb()
"#,
        );
        write_project_file(
            root,
            "src/b.bag",
            r#"import a

pub def fb() -> int:
    return a.fa()
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import a

def main():
    println(a.fa())
"#,
        );

        let check = check_file(&main, &CompileOptions::default()).expect("check cyclic project");
        assert!(!check.ok(), "expected cycle error");
        let rendered = check.diagnostics.render_all(&check.sources);
        assert!(
            rendered.contains("E0203") && rendered.contains("a -> b -> a"),
            "expected crisp cycle path `a -> b -> a` with E0203, got:\n{rendered}"
        );
    }

    #[test]
    fn missing_module_emits_e0202_with_searched_paths() {
        let guard = crate::test_util::TempDirGuard::new("missing_mod");
        let root = &guard.path;
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import nonexistent.helper

def main():
    println(nonexistent.helper.run())
"#,
        );

        let check = check_file(&main, &CompileOptions::default()).expect("check missing module");
        assert!(!check.ok(), "expected E0202 for missing module");
        let rendered = check.diagnostics.render_all(&check.sources);
        assert!(
            rendered.contains("E0202") && rendered.contains("nonexistent/helper.bag"),
            "expected E0202 with searched paths, got:\n{rendered}"
        );
    }

    #[test]
    fn emits_bagi_interfaces_for_library_submodules() {
        let guard = crate::test_util::TempDirGuard::new("bagi_emit");
        let root = &guard.path;
        write_project_file(
            root,
            "src/math_ext.bag",
            r#"pub def add(a, b):
    return a + b

pub def triple(x: int) -> int:
    return x * 3
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import math_ext

def main():
    println(math_ext.add(1, math_ext.triple(2)))
"#,
        );
        let main_src = fs::read_to_string(&main).unwrap();
        let detailed = compile_project_detailed(&main, &main_src, root, &CompileOptions::default())
            .expect("compile detailed");
        assert!(detailed.compile.ok());
        assert_eq!(detailed.module_interfaces.len(), 1);
        let (path, iface) = &detailed.module_interfaces[0];
        assert_eq!(path, &vec!["math_ext".to_owned()]);
        let text = iface.to_string();
        assert!(
            text.contains("pub def add[T: Add](a: T, b: T) -> T"),
            "got:\n{text}"
        );
        assert!(
            text.contains("pub def triple(x: i32) -> i32"),
            "got:\n{text}"
        );

        let bagi_dir = root.join("target").join("bagi");
        let written = emit_project_bagi_files(&bagi_dir, &detailed.module_interfaces)
            .expect("emit bagi files");
        assert_eq!(written.len(), 1);
        assert!(written[0].is_file());

        let build = build_file(&main, &BuildOptions::default()).expect("build project");
        assert!(build.ok(), "build failed:\n{}", build.rendered_diagnostics);
    }

    #[test]
    fn e2e_mod_bag_directory_module_and_transitive_imports() {
        let guard = crate::test_util::TempDirGuard::new("mod_bag_transitive");
        let root = &guard.path;
        write_project_file(
            root,
            "src/core/mod.bag",
            r#"pub const FACTOR: int = 3

pub def scale(x: int) -> int:
    return x * FACTOR
"#,
        );
        write_project_file(
            root,
            "src/service.bag",
            r#"import core

pub def compute(v: int) -> int:
    return core.scale(v) + core.FACTOR
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"from service import compute

def main():
    println(compute(4))
"#,
        );

        let run = run_file(&main, &BuildOptions::default(), &[]).expect("run transitive project");
        assert!(
            run.build.ok(),
            "build failed:\n{}\nrust:\n{}",
            run.build.rendered_diagnostics,
            run.build.compile.codegen.rust_source
        );
        assert_eq!(run.exit_code, Some(0));
        assert_eq!(run.stdout.trim(), "15");
    }

    #[test]
    fn e2e_cross_module_raises_enum_match_shared_prefix_and_wildcard() {
        let guard = crate::test_util::TempDirGuard::new("advanced_cross_mod");
        let root = &guard.path;
        write_project_file(
            root,
            "src/models/user.bag",
            r#"pub struct User:
    name: str
    age: int

    def label(self) -> str:
        return f"{self.name}:{self.age}"
"#,
        );
        write_project_file(
            root,
            "src/models/post.bag",
            r#"from models.user import User

pub struct Post:
    title: str
    author: User

    def summary(self) -> str:
        return f"{self.title} by {self.author.label()}"
"#,
        );
        write_project_file(
            root,
            "src/ops.bag",
            r#"pub enum Status:
    Done
    Code(int)

pub def check_positive(n: int) -> int raises ParseError:
    if n <= 0:
        raise ParseError.new("must be positive")
    return n * 2

pub def make_status(n: int) -> Status:
    if n == 0:
        return Status.Done
    return Status.Code(n)
"#,
        );
        let main = write_project_file(
            root,
            "src/main.bag",
            r#"import models.user
import models.post
from ops import *

def main():
    u = models.user.User("Ada", 36)
    p = models.post.Post("Notes", u)
    println(p.summary())

    try:
        v = check_positive(5)
        println(v)
        bad = check_positive(-1)
        println(bad)
    except ParseError as e:
        println(e.message)

    st = make_status(42)
    match st:
        Status.Done:
            println("done")
        Status.Code(c):
            println(c)
"#,
        );

        let run = run_file(&main, &BuildOptions::default(), &[]).expect("run advanced project");
        assert!(
            run.build.ok(),
            "build failed:\n{}\nrust:\n{}",
            run.build.rendered_diagnostics,
            run.build.compile.codegen.rust_source
        );
        assert_eq!(run.exit_code, Some(0));
        let lines: Vec<&str> = run.stdout.lines().collect();
        assert_eq!(
            lines,
            vec!["Notes by Ada:36", "10", "must be positive", "42"]
        );

        // Also verify unhandled `raises` across module boundary emits E0304.
        let unhandled = write_project_file(
            root,
            "src/unhandled.bag",
            r#"from ops import check_positive

def main():
    x = check_positive(5)
    println(x)
"#,
        );
        let check = check_file(&unhandled, &CompileOptions::default()).expect("check unhandled");
        assert!(
            check
                .diagnostics
                .diagnostics()
                .iter()
                .any(|d| d.code == Some(codes::E0304)),
            "expected E0304 for unhandled cross-module `raises`, got: {:?}",
            check.diagnostics.diagnostics()
        );
    }
}
