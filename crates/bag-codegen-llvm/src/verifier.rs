//! Built-in structural verifier for emitted textual LLVM 18+ IR.

use std::collections::{HashMap, HashSet};

/// Validates generated LLVM IR text for real LLVM structural invariants:
/// - Balanced `{ ... }` function bodies and brackets/parens on every line.
/// - Non-empty basic blocks, each ending with a valid terminator (`ret`, `br`, `switch`, `unreachable`, ...).
/// - No instructions appearing after a block terminator.
/// - Every `br` / `switch` / `phi` target label exists in the enclosing function.
/// - No duplicate SSA register definitions (`%reg = ...`) or parameter collisions in a function.
/// - No duplicate basic block labels, global definitions, or function definitions.
/// - Every referenced `@symbol` is defined (`define`), declared (`declare`), or a module global.
/// - Every referenced named `%type` in type positions is defined via `%type = type ...`.
pub fn verify_llvm_ir(ir: &str) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();

    let mut defined_types: HashSet<String> = HashSet::new();
    let mut defined_globals: HashSet<String> = HashSet::new();
    let mut defined_funcs: HashSet<String> = HashSet::new();
    let mut declared_funcs: HashSet<String> = HashSet::new();

    // Parsed function bodies for pass 2 validation.
    struct ParsedFn {
        name: String,
        start_line: usize,
        header_masked: String,
        params: Vec<String>,
        body_lines: Vec<(usize, String)>,
    }

    let mut functions: Vec<ParsedFn> = Vec::new();
    let mut global_refs: Vec<(usize, String)> = Vec::new();
    let mut type_refs: Vec<(usize, String)> = Vec::new();

    let mut current_fn: Option<ParsedFn> = None;

    for (idx, raw_line) in ir.lines().enumerate() {
        let line_no = idx + 1;
        let masked = strip_comment_and_mask_strings(raw_line);
        let trimmed = masked.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(ref mut cur) = current_fn {
            if trimmed == "}" {
                let finished = current_fn.take().expect("active function");
                functions.push(finished);
            } else if trimmed.starts_with("define ") {
                errors.push(format!(
                    "line {line_no}: nested `define` inside function `@{}` (missing closing `}}`)",
                    cur.name
                ));
            } else {
                check_line_brackets(line_no, trimmed, &mut errors);
                cur.body_lines.push((line_no, trimmed.to_owned()));
            }
            continue;
        }

        // Top-level items
        if trimmed == "}" {
            errors.push(format!(
                "line {line_no}: unexpected stray closing `}}` at module scope"
            ));
            continue;
        }

        if trimmed.starts_with("define ") {
            if !trimmed.ends_with('{') {
                errors.push(format!(
                    "line {line_no}: function `define` header must open body with `{{`"
                ));
                continue;
            }
            let header_without_brace = trimmed.trim_end_matches('{').trim();
            check_line_brackets(line_no, header_without_brace, &mut errors);

            let Some(fn_name) = extract_fn_symbol(header_without_brace) else {
                errors.push(format!(
                    "line {line_no}: could not find `@name` in function `define`"
                ));
                continue;
            };
            if !defined_funcs.insert(fn_name.clone()) {
                errors.push(format!(
                    "line {line_no}: duplicate function definition `@{fn_name}`"
                ));
            }
            let params = extract_fn_params(header_without_brace);
            collect_header_type_refs(line_no, header_without_brace, &mut type_refs);
            current_fn = Some(ParsedFn {
                name: fn_name,
                start_line: line_no,
                header_masked: header_without_brace.to_owned(),
                params,
                body_lines: Vec::new(),
            });
            continue;
        }

        if trimmed.starts_with("declare ") {
            check_line_brackets(line_no, trimmed, &mut errors);
            if let Some(fn_name) = extract_fn_symbol(trimmed) {
                declared_funcs.insert(fn_name);
            } else {
                errors.push(format!(
                    "line {line_no}: could not find `@name` in `declare`"
                ));
            }
            collect_header_type_refs(line_no, trimmed, &mut type_refs);
            continue;
        }

        if trimmed.starts_with('%') && trimmed.contains("= type") {
            check_line_brackets(line_no, trimmed, &mut errors);
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                let ty_name = lhs.trim().trim_start_matches('%').to_owned();
                if ty_name.is_empty() {
                    errors.push(format!("line {line_no}: empty named type before `= type`"));
                } else if !defined_types.insert(ty_name.clone()) {
                    errors.push(format!(
                        "line {line_no}: duplicate named type definition `%{ty_name}`"
                    ));
                }
                let rhs_after_type = rhs.trim().strip_prefix("type").unwrap_or(rhs).trim();
                for tref in extract_named_types_in_str(rhs_after_type) {
                    type_refs.push((line_no, tref));
                }
            }
            continue;
        }

        if trimmed.starts_with('@') && trimmed.contains('=') {
            check_line_brackets(line_no, trimmed, &mut errors);
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                let gname = lhs.trim().trim_start_matches('@').to_owned();
                if gname.is_empty() {
                    errors.push(format!("line {line_no}: empty global symbol name"));
                } else if !defined_globals.insert(gname.clone()) {
                    errors.push(format!(
                        "line {line_no}: duplicate global definition `@{gname}`"
                    ));
                }
                for sym in extract_global_symbols(rhs) {
                    global_refs.push((line_no, sym));
                }
                for tref in extract_named_types_in_str(rhs) {
                    type_refs.push((line_no, tref));
                }
            }
            continue;
        }

        if trimmed.starts_with("source_filename")
            || trimmed.starts_with("target ")
            || trimmed.starts_with("attributes ")
        {
            check_line_brackets(line_no, trimmed, &mut errors);
            continue;
        }

        // Unrecognized top-level directive
        errors.push(format!(
            "line {line_no}: unrecognized top-level LLVM IR construct: `{trimmed}`"
        ));
    }

    if let Some(unclosed) = current_fn {
        errors.push(format!(
            "line {}: unclosed function body for `@{}` (missing closing `}}`)",
            unclosed.start_line, unclosed.name
        ));
    }

    // All valid global symbols in this module
    let mut all_globals: HashSet<String> = HashSet::new();
    all_globals.extend(defined_globals.iter().cloned());
    all_globals.extend(defined_funcs.iter().cloned());
    all_globals.extend(declared_funcs.iter().cloned());

    // Pass 2: validate every function body
    for func in &functions {
        let _ = &func.header_masked;
        if func.body_lines.is_empty() {
            errors.push(format!(
                "line {}: function `@{}` has an empty body",
                func.start_line, func.name
            ));
            continue;
        }

        let mut defined_regs: HashSet<String> = HashSet::new();
        for p in &func.params {
            if !defined_regs.insert(p.clone()) {
                errors.push(format!(
                    "line {}: duplicate parameter SSA register `%{p}` in `@{}`",
                    func.start_line, func.name
                ));
            }
        }

        struct ParsedBlock {
            label: String,
            label_line: usize,
            insts: Vec<(usize, String)>,
        }

        let mut block_labels: HashSet<String> = HashSet::new();
        let mut block_order: Vec<ParsedBlock> = Vec::new();

        for (line_no, line) in &func.body_lines {
            if let Some(label) = parse_block_label(line) {
                if !block_labels.insert(label.clone()) {
                    errors.push(format!(
                        "line {line_no}: duplicate basic block label `{label}` in `@{}`",
                        func.name
                    ));
                }
                block_order.push(ParsedBlock {
                    label,
                    label_line: *line_no,
                    insts: Vec::new(),
                });
            } else {
                if block_order.is_empty() {
                    let implicit = "entry".to_owned();
                    block_labels.insert(implicit.clone());
                    block_order.push(ParsedBlock {
                        label: implicit,
                        label_line: *line_no,
                        insts: Vec::new(),
                    });
                }
                block_order
                    .last_mut()
                    .expect("at least one block")
                    .insts
                    .push((*line_no, line.clone()));
            }
        }

        let mut referenced_labels: Vec<(usize, String)> = Vec::new();
        let mut fn_type_refs: Vec<(usize, String)> = Vec::new();

        for ParsedBlock {
            label,
            label_line,
            insts,
        } in &block_order
        {
            if insts.is_empty() {
                errors.push(format!(
                    "line {label_line}: basic block `{label}` in `@{}` is empty",
                    func.name
                ));
                continue;
            }

            let mut seen_terminator = false;
            for (line_no, inst) in insts {
                if seen_terminator {
                    errors.push(format!(
                        "line {line_no}: instruction after terminator in block `{label}` of `@{}`",
                        func.name
                    ));
                    continue;
                }

                // Check SSA LHS definition (`%reg = ...`)
                if let Some((lhs_reg, rhs)) = split_ssa_def(inst) {
                    if !defined_regs.insert(lhs_reg.clone()) {
                        errors.push(format!(
                            "line {line_no}: duplicate SSA register definition `%{lhs_reg}` in `@{}`",
                            func.name
                        ));
                    }
                    collect_inst_refs(
                        *line_no,
                        rhs,
                        &mut global_refs,
                        &mut fn_type_refs,
                        &mut referenced_labels,
                    );
                } else {
                    collect_inst_refs(
                        *line_no,
                        inst,
                        &mut global_refs,
                        &mut fn_type_refs,
                        &mut referenced_labels,
                    );
                }

                if is_terminator(inst) {
                    seen_terminator = true;
                }
            }

            if !seen_terminator {
                let last_line = insts.last().map(|(l, _)| *l).unwrap_or(*label_line);
                errors.push(format!(
                    "line {last_line}: basic block `{label}` in `@{}` does not end with a terminator",
                    func.name
                ));
            }
        }

        // Only check `%struct.*` / `%enum.*` / `%type.*` references that are not local SSA registers.
        for (line_no, tname) in fn_type_refs {
            if !defined_regs.contains(&tname) {
                type_refs.push((line_no, tname));
            }
        }

        for (line_no, target) in referenced_labels {
            if !block_labels.contains(&target) {
                errors.push(format!(
                    "line {line_no}: branch/phi references undefined label `%{target}` in `@{}`",
                    func.name
                ));
            }
        }
    }

    // Pass 3: check all referenced `@symbols` and `%types`
    let mut reported_globals: HashMap<String, usize> = HashMap::new();
    for (line_no, sym) in global_refs {
        if !all_globals.contains(&sym) {
            reported_globals.entry(sym.clone()).or_insert_with(|| {
                errors.push(format!(
                    "line {line_no}: reference to undefined global symbol `@{sym}`"
                ));
                line_no
            });
        }
    }

    for (line_no, tname) in type_refs {
        if !defined_types.contains(&tname) {
            errors.push(format!(
                "line {line_no}: reference to undefined named type `%{tname}`"
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Strips `; ...` comments (outside string literals) and masks characters inside `"..."`
/// with spaces so token scans don't trigger on string contents.
fn strip_comment_and_mask_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_str = false;
    for ch in line.chars() {
        if in_str {
            if ch == '"' {
                in_str = false;
                out.push('"');
            } else {
                out.push(' ');
            }
        } else if ch == ';' {
            break;
        } else if ch == '"' {
            in_str = true;
            out.push('"');
        } else {
            out.push(ch);
        }
    }
    out
}

fn check_line_brackets(line_no: usize, line: &str, errors: &mut Vec<String>) {
    let mut stack: Vec<char> = Vec::new();
    for ch in line.chars() {
        match ch {
            '(' | '[' | '{' => stack.push(ch),
            ')' => {
                if stack.pop() != Some('(') {
                    errors.push(format!("line {line_no}: unbalanced `)`"));
                    return;
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    errors.push(format!("line {line_no}: unbalanced `]`"));
                    return;
                }
            }
            '}' if stack.pop() != Some('{') => {
                errors.push(format!("line {line_no}: unbalanced `}}`"));
                return;
            }
            '}' => {}
            _ => {}
        }
    }
    if let Some(open) = stack.pop() {
        errors.push(format!("line {line_no}: unclosed `{open}`"));
    }
}

fn extract_fn_symbol(header: &str) -> Option<String> {
    let at_pos = header.find('@')?;
    let rest = &header[at_pos + 1..];
    let name: String = rest
        .chars()
        .take_while(|&c| is_llvm_ident_char(c))
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn extract_fn_params(header: &str) -> Vec<String> {
    let mut params = Vec::new();
    let Some(at_pos) = header.find('@') else {
        return params;
    };
    let after_at = &header[at_pos..];
    let Some(open) = after_at.find('(') else {
        return params;
    };
    let rest = &after_at[open + 1..];
    // Find matching ')'
    let mut depth = 1usize;
    let mut close_idx = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close_idx = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = close_idx else {
        return params;
    };
    let param_slice = &rest[..end];
    for part in split_top_level_commas(param_slice) {
        let p = part.trim();
        if p.is_empty() || p == "..." {
            continue;
        }
        // Last token starting with `%` (that isn't a `%struct.`/`%enum.` type) is the parameter register name.
        if let Some(last_tok) = p.split_whitespace().last() {
            if let Some(reg) = last_tok.strip_prefix('%') {
                if !reg.is_empty() && !is_named_type_prefix(reg) {
                    params.push(reg.to_owned());
                }
            }
        }
    }
    params
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_block_label(line: &str) -> Option<String> {
    let stripped = line.strip_suffix(':')?;
    if stripped.is_empty() || stripped.contains(' ') || stripped.contains('=') {
        return None;
    }
    if stripped.chars().all(is_llvm_ident_char) {
        Some(stripped.to_owned())
    } else {
        None
    }
}

fn split_ssa_def(inst: &str) -> Option<(String, &str)> {
    if !inst.starts_with('%') {
        return None;
    }
    let eq = inst.find('=')?;
    let lhs = inst[1..eq].trim();
    if lhs.is_empty() || !lhs.chars().all(is_llvm_ident_char) {
        return None;
    }
    Some((lhs.to_owned(), inst[eq + 1..].trim()))
}

fn is_terminator(inst: &str) -> bool {
    let first = inst.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "ret" | "br" | "switch" | "unreachable" | "indirectbr" | "invoke" | "resume"
    )
}

fn collect_inst_refs(
    line_no: usize,
    text: &str,
    global_refs: &mut Vec<(usize, String)>,
    type_refs: &mut Vec<(usize, String)>,
    label_refs: &mut Vec<(usize, String)>,
) {
    for sym in extract_global_symbols(text) {
        global_refs.push((line_no, sym));
    }

    for tref in extract_named_types_in_str(text) {
        type_refs.push((line_no, tref));
    }

    // Collect `label %<target>` references (`br`, `switch`, `invoke`, etc.)
    let mut rest = text;
    while let Some(pos) = rest.find("label %") {
        let after = &rest[pos + "label %".len()..];
        let lbl: String = after
            .chars()
            .take_while(|&c| is_llvm_ident_char(c))
            .collect();
        if !lbl.is_empty() {
            label_refs.push((line_no, lbl));
        }
        rest = after;
    }

    // Collect `phi` incoming block labels: `[ <val>, %<label> ]`
    if text.starts_with("phi ") {
        let mut s = text;
        while let Some(open) = s.find('[') {
            let after_open = &s[open + 1..];
            let Some(close) = after_open.find(']') else {
                break;
            };
            let entry = &after_open[..close];
            if let Some((_, rhs)) = entry.rsplit_once(',') {
                let tok = rhs.trim();
                if let Some(lbl) = tok.strip_prefix('%') {
                    let clean: String =
                        lbl.chars().take_while(|&c| is_llvm_ident_char(c)).collect();
                    if !clean.is_empty() {
                        label_refs.push((line_no, clean));
                    }
                }
            }
            s = &after_open[close + 1..];
        }
    }
}

fn collect_header_type_refs(line_no: usize, header: &str, type_refs: &mut Vec<(usize, String)>) {
    for tref in extract_named_types_in_str(header) {
        type_refs.push((line_no, tref));
    }
}

fn extract_global_symbols(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && is_llvm_ident_char(bytes[end] as char) {
                end += 1;
            }
            if end > start {
                out.push(text[start..end].to_owned());
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Extracts named LLVM struct/enum type references (`%struct.*`, `%enum.*`, `%type.*`)
/// so undefined type references are caught without confusing SSA value registers.
fn extract_named_types_in_str(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && is_llvm_ident_char(bytes[end] as char) {
                end += 1;
            }
            if end > start {
                let name = &text[start..end];
                if is_named_type_prefix(name) {
                    out.push(name.to_owned());
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

fn is_named_type_prefix(name: &str) -> bool {
    name.starts_with("struct.") || name.starts_with("enum.") || name.starts_with("type.")
}

fn is_llvm_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' || c == '$'
}
