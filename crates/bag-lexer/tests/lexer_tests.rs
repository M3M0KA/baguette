use bag_diag::{codes, DiagnosticBag};
use bag_lexer::{lex, LexOutput};
use bag_span::FileId;
use bag_token::{BlockStyle, TokenKind};

fn lex_str(src: &str) -> (LexOutput, DiagnosticBag) {
    let mut diags = DiagnosticBag::new();
    let out = lex(FileId(0), src, &mut diags);
    (out, diags)
}

fn kinds(out: &LexOutput) -> Vec<TokenKind> {
    out.tokens.iter().map(|t| t.kind).collect()
}

fn kinds_no_layout_newlines(out: &LexOutput) -> Vec<TokenKind> {
    out.tokens
        .iter()
        .map(|t| t.kind)
        .filter(|k| !matches!(k, TokenKind::Newline | TokenKind::StylePragma(_)))
        .collect()
}

fn slices<'a>(src: &'a str, out: &LexOutput) -> Vec<(TokenKind, &'a str)> {
    out.tokens
        .iter()
        .map(|t| (t.kind, &src[t.span.range()]))
        .collect()
}

#[test]
fn golden_indent_vs_braces_identical_block_structure() {
    let indent_src = "\
def answer(x):
    if x > 0:
        return 42
    elif x == 0:
        return 1
    else:
        return 0

def main():
    print(answer(1))
";

    let braces_src = "\
def answer(x) {
    if x > 0 {
        return 42
    } elif x == 0 {
        return 1
    } else {
        return 0
    }
}

def main() {
    print(answer(1))
}
";

    let (ind_out, ind_diags) = lex_str(indent_src);
    let (bra_out, bra_diags) = lex_str(braces_src);

    assert!(!ind_diags.has_errors(), "{:?}", ind_diags.diagnostics());
    assert!(!bra_diags.has_errors(), "{:?}", bra_diags.diagnostics());
    assert_eq!(ind_out.style, BlockStyle::Indent);
    assert_eq!(bra_out.style, BlockStyle::Braces);

    assert_eq!(
        kinds_no_layout_newlines(&ind_out),
        kinds_no_layout_newlines(&bra_out)
    );

    let expected_blocks = vec![
        TokenKind::KwDef,
        TokenKind::Ident,
        TokenKind::LParen,
        TokenKind::Ident,
        TokenKind::RParen,
        TokenKind::BlockOpen,
        TokenKind::KwIf,
        TokenKind::Ident,
        TokenKind::Gt,
        TokenKind::IntLit,
        TokenKind::BlockOpen,
        TokenKind::KwReturn,
        TokenKind::IntLit,
        TokenKind::BlockClose,
        TokenKind::KwElif,
        TokenKind::Ident,
        TokenKind::EqEq,
        TokenKind::IntLit,
        TokenKind::BlockOpen,
        TokenKind::KwReturn,
        TokenKind::IntLit,
        TokenKind::BlockClose,
        TokenKind::KwElse,
        TokenKind::BlockOpen,
        TokenKind::KwReturn,
        TokenKind::IntLit,
        TokenKind::BlockClose,
        TokenKind::BlockClose,
        TokenKind::KwDef,
        TokenKind::Ident,
        TokenKind::LParen,
        TokenKind::RParen,
        TokenKind::BlockOpen,
        TokenKind::Ident,
        TokenKind::LParen,
        TokenKind::Ident,
        TokenKind::LParen,
        TokenKind::IntLit,
        TokenKind::RParen,
        TokenKind::RParen,
        TokenKind::BlockClose,
        TokenKind::Eof,
    ];
    assert_eq!(kinds_no_layout_newlines(&ind_out), expected_blocks);
}

#[test]
fn golden_complex_program_indent_vs_braces_identical() {
    let indent_src = "\
struct Point:
    pub x: f64 = 0.0
    pub y: f64 = 0.0
    def norm2(self) -> f64:
        return self.x * self.x + self.y * self.y

enum Shape:
    Circle(r: f64)
    Rect(w: f64, h: f64)
    Empty

def area(s: Shape) -> f64:
    match s:
        Circle(r): return 3.14 * r * r
        Rect(w, h):
            return w * h
        Empty: return 0.0
";

    let braces_src = "\
#! style: braces
struct Point {
    pub x: f64 = 0.0
    pub y: f64 = 0.0
    def norm2(self) -> f64 {
        return self.x * self.x + self.y * self.y
    }
}

enum Shape {
    Circle(r: f64)
    Rect(w: f64, h: f64)
    Empty
}

def area(s: Shape) -> f64 {
    match s {
        Circle(r) { return 3.14 * r * r }
        Rect(w, h) {
            return w * h
        }
        Empty { return 0.0 }
    }
}
";

    let (ind_out, ind_diags) = lex_str(indent_src);
    let (bra_out, bra_diags) = lex_str(braces_src);
    assert!(!ind_diags.has_errors(), "{:?}", ind_diags.diagnostics());
    assert!(!bra_diags.has_errors(), "{:?}", bra_diags.diagnostics());
    assert_eq!(
        kinds_no_layout_newlines(&ind_out),
        kinds_no_layout_newlines(&bra_out)
    );
}

#[test]
fn spec_files_in_repo_lex_as_expected() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let spec_root = manifest_dir
        .join("..")
        .join("..")
        .join("tests")
        .join("spec");

    let clean_specs = [
        ("m1/hello.bag", BlockStyle::Indent),
        ("m1/fib.bag", BlockStyle::Indent),
        ("syntax/brace_style.bag", BlockStyle::Braces),
        ("typing/inferred_params.bag", BlockStyle::Indent),
        ("ownership/auto_clone.bag", BlockStyle::Indent),
        ("ownership/recursive_box.bag", BlockStyle::Indent),
        ("errors/raises.bag", BlockStyle::Indent),
    ];

    for (rel, expected_style) in clean_specs {
        let src = std::fs::read_to_string(spec_root.join(rel)).unwrap();
        let (out, diags) = lex_str(&src);
        assert!(
            !diags.has_errors(),
            "unexpected error in {rel}: {:?}",
            diags.diagnostics()
        );
        assert_eq!(out.style, expected_style, "style mismatch in {rel}");
        assert_eq!(out.tokens.last().map(|t| t.kind), Some(TokenKind::Eof));
    }

    let mixed = std::fs::read_to_string(spec_root.join("syntax/mixed_style_error.bag")).unwrap();
    let (_, mixed_diags) = lex_str(&mixed);
    assert!(mixed_diags.has_errors());
    assert_eq!(mixed_diags.diagnostics()[0].code, Some(codes::E0001));
    // Must not emit spurious E0002 for indentation inside the mixed brace block.
    assert_eq!(mixed_diags.error_count(), 1);
}

#[test]
fn mixed_block_styles_both_directions_emit_e0001() {
    // Indent first, then braces.
    let (_, d1) = lex_str("def f():\n    if true {\n        pass\n    }\n");
    assert!(d1
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    // Braces first, then indent.
    let (_, d2) = lex_str("def f() {\n    if true:\n        pass\n}\n");
    assert!(d2
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    // Pragma enforces style immediately.
    let (_, d3) = lex_str("#! style: braces\ndef f():\n    pass\n");
    assert!(d3
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    let (_, d4) = lex_str("#! style: indent\ndef f() {\n    pass\n}\n");
    assert!(d4
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));
}

#[test]
fn style_pragma_variants_and_errors() {
    let (o1, d1) =
        lex_str("//! doc\n# comment\n\n#! style: braces # inline note\ndef f() { pass }\n");
    assert!(!d1.has_errors());
    assert_eq!(o1.style, BlockStyle::Braces);
    assert_eq!(
        o1.tokens[0].kind,
        TokenKind::StylePragma(BlockStyle::Braces)
    );

    let (o2, d2) = lex_str("#! style: indent\ndef f():\n    pass\n");
    assert!(!d2.has_errors());
    assert_eq!(o2.style, BlockStyle::Indent);
    assert_eq!(
        o2.tokens[0].kind,
        TokenKind::StylePragma(BlockStyle::Indent)
    );

    // Invalid style value -> E0006.
    let (_, d3) = lex_str("#! style: tabs\n");
    assert!(d3
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0006)));

    // Invalid pragma -> E0006.
    let (_, d4) = lex_str("#! unknown: foo\n");
    assert!(d4
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0006)));

    // Conflicting pragmas -> E0001.
    let (_, d5) = lex_str("#! style: indent\n#! style: braces\n");
    assert!(d5
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    // Misplaced pragma after code -> E0006.
    let (_, d6) = lex_str("x = 1\n#! style: braces\n");
    assert!(d6
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0006)));

    // Unix shebang on line 1 is ignored cleanly.
    let (o7, d7) = lex_str("#!/usr/bin/env bag\n#! style: braces\ndef main() { pass }\n");
    assert!(!d7.has_errors());
    assert_eq!(o7.style, BlockStyle::Braces);
}

#[test]
fn indent_tabs_and_spaces_rules() {
    // Mixed on same line -> E0001.
    let (_, d1) = lex_str("def f():\n\t  pass\n");
    assert!(d1
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    // Mixed across lines -> E0001.
    let (_, d2) = lex_str("def f():\n    if true:\n\tpass\n");
    assert!(d2
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0001)));

    // Pure tabs in indent mode -> valid!
    let (o3, d3) = lex_str("def f():\n\tif true:\n\t\tpass\n\treturn 0\n");
    assert!(!d3.has_errors(), "{:?}", d3.diagnostics());
    assert_eq!(o3.style, BlockStyle::Indent);

    // Leading whitespace/tabs in braces mode -> ignored, no E0001!
    let (o4, d4) = lex_str("\tdef f() {\n  \t  if true {\n\t    pass\n\t  }\n\t}\n");
    assert!(!d4.has_errors(), "{:?}", d4.diagnostics());
    assert_eq!(o4.style, BlockStyle::Braces);
}

#[test]
fn indent_errors_dedents_and_eof_closing() {
    // Unclosed nested blocks at EOF still emit all BlockClose tokens before Eof.
    let (o1, d1) = lex_str("def f():\n    if a:\n        while b:\n            pass");
    assert!(!d1.has_errors());
    let ks = kinds(&o1);
    let opens = ks.iter().filter(|k| **k == TokenKind::BlockOpen).count();
    let closes = ks.iter().filter(|k| **k == TokenKind::BlockClose).count();
    assert_eq!(opens, 3);
    assert_eq!(closes, 3);
    assert_eq!(ks.last(), Some(&TokenKind::Eof));

    // Comment-only lines at column 0 inside a block do NOT dedent.
    let (o2, d2) = lex_str("def f():\n    x = 1\n# col 0 comment\n    return x\n");
    assert!(!d2.has_errors());
    assert_eq!(
        kinds(&o2)
            .iter()
            .filter(|k| **k == TokenKind::BlockOpen)
            .count(),
        1
    );
    assert_eq!(
        kinds(&o2)
            .iter()
            .filter(|k| **k == TokenKind::BlockClose)
            .count(),
        1
    );

    // Unexpected indent -> E0002.
    let (_, d3) = lex_str("def f():\n    x = 1\n        y = 2\n");
    assert!(d3
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0002)));

    // Unindent mismatch -> E0002.
    let (_, d4) = lex_str("def f():\n    if a:\n        x = 1\n  y = 2\n");
    assert!(d4
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0002)));

    // Missing indent after `:` -> E0002.
    let (_, d5) = lex_str("def f():\nx = 1\n");
    assert!(d5
        .diagnostics()
        .iter()
        .any(|d| d.code == Some(codes::E0002)));
}

#[test]
fn single_line_suites_and_crlf() {
    let lf = "def f(x: int) -> int:\n    if x > 0: return x\n    return 0\n";
    let crlf = lf.replace('\n', "\r\n");

    let (o_lf, d_lf) = lex_str(lf);
    let (o_crlf, d_crlf) = lex_str(&crlf);
    assert!(!d_lf.has_errors());
    assert!(!d_crlf.has_errors());
    assert_eq!(kinds(&o_lf), kinds(&o_crlf));

    // Nested single-line suites without trailing newline at EOF.
    let (o_nested, d_nested) = lex_str("if a: if b: return 1");
    assert!(!d_nested.has_errors());
    assert_eq!(
        kinds(&o_nested),
        vec![
            TokenKind::KwIf,
            TokenKind::Ident,
            TokenKind::BlockOpen,
            TokenKind::KwIf,
            TokenKind::Ident,
            TokenKind::BlockOpen,
            TokenKind::KwReturn,
            TokenKind::IntLit,
            TokenKind::BlockClose,
            TokenKind::BlockClose,
            TokenKind::Newline,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn newline_suppression_in_grouping_delimiters_both_modes() {
    let indent_src = "\
def f(
    a: int,
    b: int,
):
    xs = [
        1,
        2,
    ]
    d = {
        \"a\": 1,
        \"b\": 2,
    }
    return xs
";
    let braces_src = "\
def f(
    a: int,
    b: int,
) {
    xs = [
        1,
        2,
    ]
    d = {
        \"a\": 1,
        \"b\": 2,
    }
    return xs
}
";
    let (ind, d1) = lex_str(indent_src);
    let (bra, d2) = lex_str(braces_src);
    assert!(!d1.has_errors(), "{:?}", d1.diagnostics());
    assert!(!d2.has_errors(), "{:?}", d2.diagnostics());
    assert_eq!(
        kinds_no_layout_newlines(&ind),
        kinds_no_layout_newlines(&bra)
    );
    assert!(kinds(&ind).contains(&TokenKind::Newline));
    // Count Newlines: only 3 statement newlines inside body (xs = ..., d = ..., return xs).
    let ind_nl = kinds(&ind)
        .iter()
        .filter(|k| **k == TokenKind::Newline)
        .count();
    assert_eq!(ind_nl, 3);
}

#[test]
fn dict_literals_and_dict_types_in_braces_mode() {
    let src = "\
def f(m: {str: int} = {}) -> {str: int}? {
    if {\"a\": 1}[\"a\"] == 1 {
        for k in {\"x\": 2} {
            d = {\"k\": k}
            return d
        }
    }
    return None
}

impl Show for {str: int} {
    def show(self) -> str {
        return \"{}\"
    }
}
";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(out.style, BlockStyle::Braces);

    let ks = kinds(&out);
    let lbraces = ks.iter().filter(|k| **k == TokenKind::LBrace).count();
    let rbraces = ks.iter().filter(|k| **k == TokenKind::RBrace).count();
    let opens = ks.iter().filter(|k| **k == TokenKind::BlockOpen).count();
    let closes = ks.iter().filter(|k| **k == TokenKind::BlockClose).count();
    assert_eq!(lbraces, 7); // m: {str:int}, = {}, -> {str:int}, {"a":1}, {"x":2}, {"k":k}, {str:int}
    assert_eq!(rbraces, 7);
    assert_eq!(opens, 5); // fn f, if, for, impl, fn show
    assert_eq!(closes, 5);
}

#[test]
fn dict_literal_in_indent_mode_no_false_e0001() {
    let src = "\
def main():
    d: {str: int} = {\"a\": 1, \"b\": 2}
    e = {}
    return d
";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(out.style, BlockStyle::Indent);
    let ks = kinds(&out);
    assert_eq!(ks.iter().filter(|k| **k == TokenKind::LBrace).count(), 3);
    assert_eq!(ks.iter().filter(|k| **k == TokenKind::RBrace).count(), 3);
}

#[test]
fn all_operators_and_punctuation() {
    let src = "+ - * / x // y % ** & | ^ ~ << >> == != < <= > >= = += -= *= /= x //= y %= **= &= |= ^= <<= >>= ( ) [ ] { } , : :: ; . .. ..= -> => ? @ !\n";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(
        kinds(&out),
        vec![
            TokenKind::Plus,
            TokenKind::Minus,
            TokenKind::Star,
            TokenKind::Slash,
            TokenKind::Ident,
            TokenKind::SlashSlash,
            TokenKind::Ident,
            TokenKind::Percent,
            TokenKind::StarStar,
            TokenKind::Amp,
            TokenKind::Pipe,
            TokenKind::Caret,
            TokenKind::Tilde,
            TokenKind::Shl,
            TokenKind::Shr,
            TokenKind::EqEq,
            TokenKind::BangEq,
            TokenKind::Lt,
            TokenKind::LtEq,
            TokenKind::Gt,
            TokenKind::GtEq,
            TokenKind::Eq,
            TokenKind::PlusEq,
            TokenKind::MinusEq,
            TokenKind::StarEq,
            TokenKind::SlashEq,
            TokenKind::Ident,
            TokenKind::SlashSlashEq,
            TokenKind::Ident,
            TokenKind::PercentEq,
            TokenKind::StarStarEq,
            TokenKind::AmpEq,
            TokenKind::PipeEq,
            TokenKind::CaretEq,
            TokenKind::ShlEq,
            TokenKind::ShrEq,
            TokenKind::LParen,
            TokenKind::RParen,
            TokenKind::LBracket,
            TokenKind::RBracket,
            TokenKind::LBrace,
            TokenKind::RBrace,
            TokenKind::Comma,
            TokenKind::Colon,
            TokenKind::ColonColon,
            TokenKind::Semicolon,
            TokenKind::Dot,
            TokenKind::DotDot,
            TokenKind::DotDotEq,
            TokenKind::Arrow,
            TokenKind::FatArrow,
            TokenKind::Question,
            TokenKind::At,
            TokenKind::Bang,
            TokenKind::Newline,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn numeric_literals_and_edge_cases() {
    let src = "42 1_000_000 0xff_u32 0b1010_0101 0o755 42i64 3.14 1e-5 2.0f32 1f64 1. 0..10 1.abs() pair.0\n";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(
        slices(src, &out),
        vec![
            (TokenKind::IntLit, "42"),
            (TokenKind::IntLit, "1_000_000"),
            (TokenKind::IntLit, "0xff_u32"),
            (TokenKind::IntLit, "0b1010_0101"),
            (TokenKind::IntLit, "0o755"),
            (TokenKind::IntLit, "42i64"),
            (TokenKind::FloatLit, "3.14"),
            (TokenKind::FloatLit, "1e-5"),
            (TokenKind::FloatLit, "2.0f32"),
            (TokenKind::FloatLit, "1f64"),
            (TokenKind::FloatLit, "1."),
            (TokenKind::IntLit, "0"),
            (TokenKind::DotDot, ".."),
            (TokenKind::IntLit, "10"),
            (TokenKind::IntLit, "1"),
            (TokenKind::Dot, "."),
            (TokenKind::Ident, "abs"),
            (TokenKind::LParen, "("),
            (TokenKind::RParen, ")"),
            (TokenKind::Ident, "pair"),
            (TokenKind::Dot, "."),
            (TokenKind::IntLit, "0"),
            (TokenKind::Newline, "\n"),
            (TokenKind::Eof, ""),
        ]
    );

    // Invalid numeric literals -> E0004.
    for bad in ["0x", "0b102", "0o78", "1.2e", "42foo", "3.14i32"] {
        let (_, d) = lex_str(bad);
        assert!(
            d.diagnostics().iter().any(|x| x.code == Some(codes::E0004)),
            "expected E0004 for `{bad}`, got {:?}",
            d.diagnostics()
        );
    }
}

#[test]
fn strings_raw_triple_inline_rust_chars() {
    let src = "a = \"hi\\n\\x41\\u{1F956}\"\nb = 'single'\nc = r\"raw\\n\"\nd = r#\"hello \"world\"\"#\ne = c'\\''\nf = c'🥖'\nrust: \"\"\"\n    println!(\"inline\");\n\"\"\"\n";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    let ks = kinds(&out);
    assert!(ks.contains(&TokenKind::StringLit));
    assert!(ks.contains(&TokenKind::RawStringLit));
    assert!(ks.contains(&TokenKind::CharLit));
    assert!(ks.contains(&TokenKind::KwRust));
    // `rust: """..."""` must NOT trigger BlockOpen (or Indent style) for the `:`!
    assert!(!ks.contains(&TokenKind::BlockOpen));
}

#[test]
fn fstring_structured_tokens_and_nesting() {
    let src = "x = f\"hi {name:>10}! {{lit}} {d[1:2]} {f'in {y}'}\"\n";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(
        slices(src, &out),
        vec![
            (TokenKind::Ident, "x"),
            (TokenKind::Eq, "="),
            (TokenKind::FStringStart, "f\""),
            (TokenKind::FStringText, "hi "),
            (TokenKind::FStringExprStart, "{"),
            (TokenKind::Ident, "name"),
            (TokenKind::FStringFormatSpec, ":>10"),
            (TokenKind::FStringExprEnd, "}"),
            (TokenKind::FStringText, "! {{lit}} "),
            (TokenKind::FStringExprStart, "{"),
            (TokenKind::Ident, "d"),
            (TokenKind::LBracket, "["),
            (TokenKind::IntLit, "1"),
            (TokenKind::Colon, ":"),
            (TokenKind::IntLit, "2"),
            (TokenKind::RBracket, "]"),
            (TokenKind::FStringExprEnd, "}"),
            (TokenKind::FStringText, " "),
            (TokenKind::FStringExprStart, "{"),
            (TokenKind::FStringStart, "f'"),
            (TokenKind::FStringText, "in "),
            (TokenKind::FStringExprStart, "{"),
            (TokenKind::Ident, "y"),
            (TokenKind::FStringExprEnd, "}"),
            (TokenKind::FStringEnd, "'"),
            (TokenKind::FStringExprEnd, "}"),
            (TokenKind::FStringEnd, "\""),
            (TokenKind::Newline, "\n"),
            (TokenKind::Eof, ""),
        ]
    );
}

#[test]
fn comments_and_floor_div_disambiguation() {
    let src = "\
//! doc directive
// line comment
# hash comment
def f(a, b) { // comment after brace
    x = a // b
    x //= 2
    return x # trailing hash
}
";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    let ks = kinds(&out);
    assert!(ks.contains(&TokenKind::SlashSlash));
    assert!(ks.contains(&TokenKind::SlashSlashEq));
    assert_eq!(out.style, BlockStyle::Braces);
}

#[test]
fn error_recovery_never_panics_and_continues_lexing() {
    let inputs = [
        "\"unterminated\nx = 1\n",
        "\"\"\"unterminated triple",
        "r\"unterminated\ny = 2\n",
        "f\"hello {x\nz = 3\n",
        "f\"bad } brace\"\n",
        "c'' c'ab' c'unterminated\n",
        "x = $ + ` + 🥖\ny = 42\n",
        "(\n",
        ")\n]\n}\n",
        "def f():\n",
        "x = \"\\q\"\n",
    ];
    for src in inputs {
        let (out, diags) = lex_str(src);
        assert!(diags.has_errors(), "expected diagnostic for `{src:?}`");
        assert_eq!(out.tokens.last().map(|t| t.kind), Some(TokenKind::Eof));
    }
}

#[test]
fn all_41_keywords_and_contextual_box_shared() {
    let src = "def struct enum protocol impl type const pub import from as if elif else while for in match break continue return pass raises raise try except finally with spawn unsafe rust and or not is true false None self Self let box shared\n";
    let (out, diags) = lex_str(src);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    assert_eq!(
        kinds(&out),
        vec![
            TokenKind::KwDef,
            TokenKind::KwStruct,
            TokenKind::KwEnum,
            TokenKind::KwProtocol,
            TokenKind::KwImpl,
            TokenKind::KwType,
            TokenKind::KwConst,
            TokenKind::KwPub,
            TokenKind::KwImport,
            TokenKind::KwFrom,
            TokenKind::KwAs,
            TokenKind::KwIf,
            TokenKind::KwElif,
            TokenKind::KwElse,
            TokenKind::KwWhile,
            TokenKind::KwFor,
            TokenKind::KwIn,
            TokenKind::KwMatch,
            TokenKind::KwBreak,
            TokenKind::KwContinue,
            TokenKind::KwReturn,
            TokenKind::KwPass,
            TokenKind::KwRaises,
            TokenKind::KwRaise,
            TokenKind::KwTry,
            TokenKind::KwExcept,
            TokenKind::KwFinally,
            TokenKind::KwWith,
            TokenKind::KwSpawn,
            TokenKind::KwUnsafe,
            TokenKind::KwRust,
            TokenKind::KwAnd,
            TokenKind::KwOr,
            TokenKind::KwNot,
            TokenKind::KwIs,
            TokenKind::KwTrue,
            TokenKind::KwFalse,
            TokenKind::KwNone,
            TokenKind::KwSelf,
            TokenKind::KwSelfType,
            TokenKind::KwLet,
            TokenKind::Ident, // box
            TokenKind::Ident, // shared
            TokenKind::Newline,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn match_arms_field_patterns_guards_and_nesting_both_styles() {
    let indent_src = "\
def eval(s, d):
    match s:
        0: x = 1
        1 | 2: x = 2
        -1: x = 3
        3..10: x = 4
        Point(x: px, y: py) if d == {\"a\": 1}:
            match px:
                0: return py
                _: return px + py
        _: x = 0
    return x
";
    let braces_src = "\
def eval(s, d) {
    match s {
        0 { x = 1 }
        1 | 2 { x = 2 }
        -1 { x = 3 }
        3..10 { x = 4 }
        Point(x: px, y: py) if d == {\"a\": 1} {
            match px {
                0 { return py }
                _ { return px + py }
            }
        }
        _ { x = 0 }
    }
    return x
}
";
    let (ind, d1) = lex_str(indent_src);
    let (bra, d2) = lex_str(braces_src);
    assert!(!d1.has_errors(), "{:?}", d1.diagnostics());
    assert!(!d2.has_errors(), "{:?}", d2.diagnostics());
    assert_eq!(ind.style, BlockStyle::Indent);
    assert_eq!(bra.style, BlockStyle::Braces);
    assert_eq!(
        kinds_no_layout_newlines(&ind),
        kinds_no_layout_newlines(&bra)
    );
}

#[test]
fn spawn_unsafe_ternary_and_line_continuations() {
    // Nested spawn block inside `(...)` keeps internal newlines while suppressing outer parens.
    let braces_src = "\
def main() {
    r = foo(
        spawn {
            x = 1
            return x
        },
        {\"a\": 1} if true else {\"b\": 2},
    )
    if foo(spawn { 1 }) { return 2 }
    rust \"\"\"println!(\"ok\");\"\"\"
    return r
}
";
    let (bra, d1) = lex_str(braces_src);
    assert!(!d1.has_errors(), "{:?}", d1.diagnostics());
    assert_eq!(bra.style, BlockStyle::Braces);
    assert!(kinds(&bra).contains(&TokenKind::Newline));
    // Verify both dicts in ternary became LBrace/RBrace, while main + 2 spawns + if became BlockOpen.
    assert_eq!(
        kinds(&bra)
            .iter()
            .filter(|k| **k == TokenKind::LBrace)
            .count(),
        2
    );
    assert_eq!(
        kinds(&bra)
            .iter()
            .filter(|k| **k == TokenKind::BlockOpen)
            .count(),
        4
    );

    // Backslash line continuation and header comments in indent mode.
    let indent_src = "\
\u{FEFF}def main(): # header comment
    café = 1 + \\
        2
    return café
";
    let (ind, d2) = lex_str(indent_src);
    assert!(!d2.has_errors(), "{:?}", d2.diagnostics());
    assert_eq!(ind.style, BlockStyle::Indent);
    assert_eq!(
        kinds(&ind)
            .iter()
            .filter(|k| **k == TokenKind::BlockOpen)
            .count(),
        1
    );
    assert_eq!(
        kinds(&ind)
            .iter()
            .filter(|k| **k == TokenKind::BlockClose)
            .count(),
        1
    );
}
