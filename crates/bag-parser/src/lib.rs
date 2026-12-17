//! Baguette recursive-descent + Pratt parser (Lane B).
//!
//! Consumes style-agnostic tokens from `bag-lexer` and builds an arena-allocated [`Module`] AST.

mod exprs;
mod items;
mod parser;
mod patterns;
mod stmts;
mod types;

use bag_ast::{AstArena, Module};
use bag_diag::DiagnosticBag;
use bag_span::FileId;
use bag_token::Token;

use crate::parser::Parser;

/// Output of parsing a single `.bag` token stream.
#[derive(Clone, Debug)]
pub struct ParseOutput {
    pub arena: AstArena,
    pub module: Module,
}

/// Parses `tokens` (with backing `source` for zero-copy identifier/literal slices) into an AST.
pub fn parse(
    file: FileId,
    source: &str,
    tokens: &[Token],
    diags: &mut DiagnosticBag,
) -> ParseOutput {
    let mut parser = Parser::new(file, source, tokens, diags);
    let module = parser.parse_module();
    ParseOutput {
        arena: parser.arena,
        module,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_ast::*;
    use bag_diag::codes;
    use bag_span::Span;
    use bag_token::{BlockStyle, TokenKind};

    /// Helper to build synthetic token streams with accurate byte spans into `source`.
    struct TokenBuilder {
        file: FileId,
        source: String,
        tokens: Vec<Token>,
    }

    impl TokenBuilder {
        fn new() -> Self {
            Self {
                file: FileId(0),
                source: String::new(),
                tokens: Vec::new(),
            }
        }

        fn push(&mut self, kind: TokenKind, text: &str) -> &mut Self {
            let start = self.source.len() as u32;
            self.source.push_str(text);
            let end = self.source.len() as u32;
            self.tokens
                .push(Token::new(kind, Span::new(self.file, start, end)));
            if !text.is_empty() && !text.ends_with('\n') {
                self.source.push(' ');
            }
            self
        }

        fn ident(&mut self, name: &str) -> &mut Self {
            self.push(TokenKind::Ident, name)
        }

        fn int(&mut self, v: &str) -> &mut Self {
            self.push(TokenKind::IntLit, v)
        }

        fn float(&mut self, v: &str) -> &mut Self {
            self.push(TokenKind::FloatLit, v)
        }

        fn str_lit(&mut self, v: &str) -> &mut Self {
            self.push(TokenKind::StringLit, v)
        }

        fn raw_str(&mut self, v: &str) -> &mut Self {
            self.push(TokenKind::RawStringLit, v)
        }

        fn nl(&mut self) -> &mut Self {
            self.push(TokenKind::Newline, "\n")
        }

        fn open(&mut self) -> &mut Self {
            self.push(TokenKind::BlockOpen, "")
        }

        fn close(&mut self) -> &mut Self {
            self.push(TokenKind::BlockClose, "")
        }

        fn finish(mut self) -> (String, Vec<Token>) {
            let pos = self.source.len() as u32;
            self.tokens
                .push(Token::new(TokenKind::Eof, Span::new(self.file, pos, pos)));
            (self.source, self.tokens)
        }
    }

    fn parse_ok(b: TokenBuilder) -> ParseOutput {
        let (src, toks) = b.finish();
        let mut diags = DiagnosticBag::new();
        let out = parse(FileId(0), &src, &toks, &mut diags);
        assert!(
            !diags.has_errors(),
            "unexpected parse errors: {:?}",
            diags.diagnostics()
        );
        out
    }

    #[test]
    fn parse_fn_with_generics_optional_types_and_raises() {
        // pub def fetch[T: Clone + Display](self, url: str, retries = 3) -> T? raises IoError:
        //     return None
        let mut b = TokenBuilder::new();
        b.push(
            TokenKind::StylePragma(BlockStyle::Indent),
            "#! style: indent",
        )
        .nl()
        .push(TokenKind::KwPub, "pub")
        .push(TokenKind::KwDef, "def")
        .ident("fetch")
        .push(TokenKind::LBracket, "[")
        .ident("T")
        .push(TokenKind::Colon, ":")
        .ident("Clone")
        .push(TokenKind::Plus, "+")
        .ident("Display")
        .push(TokenKind::RBracket, "]")
        .push(TokenKind::LParen, "(")
        .push(TokenKind::KwSelf, "self")
        .push(TokenKind::Comma, ",")
        .ident("url")
        .push(TokenKind::Colon, ":")
        .ident("str")
        .push(TokenKind::Comma, ",")
        .ident("retries")
        .push(TokenKind::Eq, "=")
        .int("3")
        .push(TokenKind::RParen, ")")
        .push(TokenKind::Arrow, "->")
        .ident("T")
        .push(TokenKind::Question, "?")
        .push(TokenKind::KwRaises, "raises")
        .ident("IoError")
        .open()
        .push(TokenKind::KwReturn, "return")
        .push(TokenKind::KwNone, "None")
        .nl()
        .close();

        let out = parse_ok(b);
        assert_eq!(out.module.items.len(), 1);
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected Fn");
        };
        assert_eq!(f.vis, Visibility::Public);
        assert_eq!(out.arena.resolve(f.name), "fetch");
        assert_eq!(f.generics.len(), 1);
        assert_eq!(f.generics[0].bounds.len(), 2);
        assert!(f.self_param.is_some());
        assert_eq!(f.params.len(), 2);
        assert!(f.params[0].ty.is_some());
        assert!(f.params[1].ty.is_none());
        assert!(f.params[1].default.is_some());
        assert!(matches!(
            out.arena.ty(f.ret_ty.unwrap()).kind,
            TypeKind::Optional(_)
        ));
        assert!(f.raises_ty.is_some());
        assert_eq!(f.body.as_ref().unwrap().stmts.len(), 1);
    }

    #[test]
    fn parse_struct_enum_protocol_impl_const_type_import() {
        let mut b = TokenBuilder::new();
        // import std.io as io
        b.push(TokenKind::KwImport, "import")
            .ident("std")
            .push(TokenKind::Dot, ".")
            .ident("io")
            .push(TokenKind::KwAs, "as")
            .ident("io")
            .nl();
        // from math import sin, cos as c
        b.push(TokenKind::KwFrom, "from")
            .ident("math")
            .push(TokenKind::KwImport, "import")
            .ident("sin")
            .push(TokenKind::Comma, ",")
            .ident("cos")
            .push(TokenKind::KwAs, "as")
            .ident("c")
            .nl();
        // const PI: f64 = 3.14
        b.push(TokenKind::KwConst, "const")
            .ident("PI")
            .push(TokenKind::Colon, ":")
            .ident("f64")
            .push(TokenKind::Eq, "=")
            .float("3.14")
            .nl();
        // type Boxed[T] = box[shared[T]]
        b.push(TokenKind::KwType, "type")
            .ident("Boxed")
            .push(TokenKind::LBracket, "[")
            .ident("T")
            .push(TokenKind::RBracket, "]")
            .push(TokenKind::Eq, "=")
            .ident("box")
            .push(TokenKind::LBracket, "[")
            .ident("shared")
            .push(TokenKind::LBracket, "[")
            .ident("T")
            .push(TokenKind::RBracket, "]")
            .push(TokenKind::RBracket, "]")
            .nl();
        // struct Point(Eq): pub x: f64; y = 0.0; def norm(self) -> f64: return self.x
        b.push(TokenKind::KwStruct, "struct")
            .ident("Point")
            .push(TokenKind::LParen, "(")
            .ident("Eq")
            .push(TokenKind::RParen, ")")
            .open()
            .push(TokenKind::KwPub, "pub")
            .ident("x")
            .push(TokenKind::Colon, ":")
            .ident("f64")
            .nl()
            .ident("y")
            .push(TokenKind::Eq, "=")
            .float("0.0")
            .nl()
            .push(TokenKind::KwDef, "def")
            .ident("norm")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::KwSelf, "self")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::Arrow, "->")
            .ident("f64")
            .open()
            .push(TokenKind::KwReturn, "return")
            .push(TokenKind::KwSelf, "self")
            .push(TokenKind::Dot, ".")
            .ident("x")
            .nl()
            .close()
            .close()
            .nl();
        // enum Shape: Unit; Circle(r: f64); Rect(f64, f64)
        b.push(TokenKind::KwEnum, "enum")
            .ident("Shape")
            .open()
            .ident("Unit")
            .nl()
            .ident("Circle")
            .push(TokenKind::LParen, "(")
            .ident("r")
            .push(TokenKind::Colon, ":")
            .ident("f64")
            .push(TokenKind::RParen, ")")
            .nl()
            .ident("Rect")
            .push(TokenKind::LParen, "(")
            .ident("f64")
            .push(TokenKind::Comma, ",")
            .ident("f64")
            .push(TokenKind::RParen, ")")
            .nl()
            .close()
            .nl();
        // protocol Draw: def draw(self)
        b.push(TokenKind::KwProtocol, "protocol")
            .ident("Draw")
            .open()
            .push(TokenKind::KwDef, "def")
            .ident("draw")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::KwSelf, "self")
            .push(TokenKind::RParen, ")")
            .nl()
            .close()
            .nl();
        // impl Draw for Point: def draw(self): pass
        b.push(TokenKind::KwImpl, "impl")
            .ident("Draw")
            .push(TokenKind::KwFor, "for")
            .ident("Point")
            .open()
            .push(TokenKind::KwDef, "def")
            .ident("draw")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::KwSelf, "self")
            .push(TokenKind::RParen, ")")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .close();

        let out = parse_ok(b);
        assert_eq!(out.module.items.len(), 8);
        assert!(matches!(
            out.arena.item(out.module.items[0]).kind,
            ItemKind::Import(_)
        ));
        assert!(matches!(
            out.arena.item(out.module.items[1]).kind,
            ItemKind::Import(_)
        ));
        assert!(matches!(
            out.arena.item(out.module.items[2]).kind,
            ItemKind::Const(_)
        ));
        if let ItemKind::TypeAlias(ta) = &out.arena.item(out.module.items[3]).kind {
            if let TypeKind::Box(inner) = out.arena.ty(ta.ty).kind {
                assert!(matches!(out.arena.ty(inner).kind, TypeKind::Shared(_)));
            } else {
                panic!("expected Box type");
            }
        } else {
            panic!("expected TypeAlias");
        }
        if let ItemKind::Struct(s) = &out.arena.item(out.module.items[4]).kind {
            assert_eq!(s.fields.len(), 2);
            assert_eq!(s.methods.len(), 1);
            assert_eq!(s.protocols.len(), 1);
        } else {
            panic!("expected Struct");
        }
        if let ItemKind::Enum(e) = &out.arena.item(out.module.items[5]).kind {
            assert_eq!(e.variants.len(), 3);
        } else {
            panic!("expected Enum");
        }
        if let ItemKind::Protocol(p) = &out.arena.item(out.module.items[6]).kind {
            assert_eq!(p.methods.len(), 1);
            assert!(p.methods[0].body.is_none());
        } else {
            panic!("expected Protocol");
        }
        if let ItemKind::Impl(im) = &out.arena.item(out.module.items[7]).kind {
            assert!(im.protocol.is_some());
            assert_eq!(im.methods.len(), 1);
        } else {
            panic!("expected Impl");
        }
    }

    #[test]
    fn parse_precedence_and_right_assoc_pow() {
        // def f(): return 1 + 2 * 3 ** 4 ** 5
        // Expected: 1 + (2 * (3 ** (4 ** 5)))
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwDef, "def")
            .ident("f")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open()
            .push(TokenKind::KwReturn, "return")
            .int("1")
            .push(TokenKind::Plus, "+")
            .int("2")
            .push(TokenKind::Star, "*")
            .int("3")
            .push(TokenKind::StarStar, "**")
            .int("4")
            .push(TokenKind::StarStar, "**")
            .int("5")
            .nl()
            .close();

        let out = parse_ok(b);
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected Fn");
        };
        let StmtKind::Return(Some(expr)) = out.arena.stmt(f.body.as_ref().unwrap().stmts[0]).kind
        else {
            panic!("expected Return");
        };
        let ExprKind::Binary {
            op: BinaryOp::Add,
            rhs: mul_id,
            ..
        } = out.arena.expr(expr).kind
        else {
            panic!("expected Add at top");
        };
        let ExprKind::Binary {
            op: BinaryOp::Mul,
            rhs: pow1_id,
            ..
        } = out.arena.expr(mul_id).kind
        else {
            panic!("expected Mul");
        };
        let ExprKind::Binary {
            op: BinaryOp::Pow,
            rhs: pow2_id,
            ..
        } = out.arena.expr(pow1_id).kind
        else {
            panic!("expected outer Pow");
        };
        assert!(matches!(
            out.arena.expr(pow2_id).kind,
            ExprKind::Binary {
                op: BinaryOp::Pow,
                ..
            }
        ));
    }

    #[test]
    fn parse_control_flow_match_try_with_spawn_unsafe_rust() {
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwDef, "def")
            .ident("main")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open();

        // x: i32 = 1
        b.ident("x")
            .push(TokenKind::Colon, ":")
            .ident("i32")
            .push(TokenKind::Eq, "=")
            .int("1")
            .nl();
        // x += 2
        b.ident("x").push(TokenKind::PlusEq, "+=").int("2").nl();
        // if x > 0: pass elif x == 0: pass else: pass
        b.push(TokenKind::KwIf, "if")
            .ident("x")
            .push(TokenKind::Gt, ">")
            .int("0")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl()
            .push(TokenKind::KwElif, "elif")
            .ident("x")
            .push(TokenKind::EqEq, "==")
            .int("0")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl()
            .push(TokenKind::KwElse, "else")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl();
        // for i in 0..10: continue
        b.push(TokenKind::KwFor, "for")
            .ident("i")
            .push(TokenKind::KwIn, "in")
            .int("0")
            .push(TokenKind::DotDot, "..")
            .int("10")
            .open()
            .push(TokenKind::KwContinue, "continue")
            .nl()
            .close()
            .nl();
        // match x: 0 | 1: pass; 2..=5 if x > 2: break; _: pass
        b.push(TokenKind::KwMatch, "match")
            .ident("x")
            .open()
            .int("0")
            .push(TokenKind::Pipe, "|")
            .int("1")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl()
            .int("2")
            .push(TokenKind::DotDotEq, "..=")
            .int("5")
            .push(TokenKind::KwIf, "if")
            .ident("x")
            .push(TokenKind::Gt, ">")
            .int("2")
            .open()
            .push(TokenKind::KwBreak, "break")
            .nl()
            .close()
            .nl()
            .ident("_")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl()
            .close()
            .nl();
        // try: raise err except IoError as e: pass finally: pass
        b.push(TokenKind::KwTry, "try")
            .open()
            .push(TokenKind::KwRaise, "raise")
            .ident("err")
            .nl()
            .close()
            .nl()
            .push(TokenKind::KwExcept, "except")
            .ident("IoError")
            .push(TokenKind::KwAs, "as")
            .ident("e")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl()
            .push(TokenKind::KwFinally, "finally")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl();
        // with open() as f: pass
        b.push(TokenKind::KwWith, "with")
            .ident("open")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::KwAs, "as")
            .ident("f")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl();
        // spawn: pass
        b.push(TokenKind::KwSpawn, "spawn")
            .open()
            .push(TokenKind::KwPass, "pass")
            .nl()
            .close()
            .nl();
        // unsafe: rust: """fn raw() {}"""
        b.push(TokenKind::KwUnsafe, "unsafe")
            .open()
            .push(TokenKind::KwRust, "rust")
            .push(TokenKind::Colon, ":")
            .raw_str("\"\"\"fn raw() {}\"\"\"")
            .nl()
            .close()
            .nl();

        b.close();

        let out = parse_ok(b);
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected Fn");
        };
        assert_eq!(f.body.as_ref().unwrap().stmts.len(), 9);
    }

    #[test]
    fn parse_fstring_comprehensions_slicing_and_generic_call() {
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwDef, "def")
            .ident("exprs")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open();

        // s = f"hi {name:>10}"
        b.ident("s")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::FStringStart, "f\"")
            .push(TokenKind::FStringText, "hi ")
            .push(TokenKind::FStringExprStart, "{")
            .ident("name")
            .push(TokenKind::FStringFormatSpec, ">10")
            .push(TokenKind::FStringExprEnd, "}")
            .push(TokenKind::FStringEnd, "\"")
            .nl();

        // squares = [x * x for x in xs if x > 0]
        b.ident("squares")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::LBracket, "[")
            .ident("x")
            .push(TokenKind::Star, "*")
            .ident("x")
            .push(TokenKind::KwFor, "for")
            .ident("x")
            .push(TokenKind::KwIn, "in")
            .ident("xs")
            .push(TokenKind::KwIf, "if")
            .ident("x")
            .push(TokenKind::Gt, ">")
            .int("0")
            .push(TokenKind::RBracket, "]")
            .nl();

        // d = {k: v for (k, v) in pairs}
        b.ident("d")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::LBrace, "{")
            .ident("k")
            .push(TokenKind::Colon, ":")
            .ident("v")
            .push(TokenKind::KwFor, "for")
            .push(TokenKind::LParen, "(")
            .ident("k")
            .push(TokenKind::Comma, ",")
            .ident("v")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::KwIn, "in")
            .ident("pairs")
            .push(TokenKind::RBrace, "}")
            .nl();

        // sub = arr[1:10:2]
        b.ident("sub")
            .push(TokenKind::Eq, "=")
            .ident("arr")
            .push(TokenKind::LBracket, "[")
            .int("1")
            .push(TokenKind::Colon, ":")
            .int("10")
            .push(TokenKind::Colon, ":")
            .int("2")
            .push(TokenKind::RBracket, "]")
            .nl();

        // res = parse_val[i32](s)?
        b.ident("res")
            .push(TokenKind::Eq, "=")
            .ident("parse_val")
            .push(TokenKind::LBracket, "[")
            .ident("i32")
            .push(TokenKind::RBracket, "]")
            .push(TokenKind::LParen, "(")
            .ident("s")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::Question, "?")
            .nl();

        b.close();

        let out = parse_ok(b);
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected Fn");
        };
        let stmts = &f.body.as_ref().unwrap().stmts;
        assert_eq!(stmts.len(), 5);

        let StmtKind::Assign { value: v0, .. } = out.arena.stmt(stmts[0]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(out.arena.expr(v0).kind, ExprKind::FString(_)));

        let StmtKind::Assign { value: v1, .. } = out.arena.stmt(stmts[1]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(out.arena.expr(v1).kind, ExprKind::ListComp { .. }));

        let StmtKind::Assign { value: v2, .. } = out.arena.stmt(stmts[2]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(out.arena.expr(v2).kind, ExprKind::DictComp { .. }));

        let StmtKind::Assign { value: v3, .. } = out.arena.stmt(stmts[3]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(out.arena.expr(v3).kind, ExprKind::Slice { .. }));

        let StmtKind::Assign { value: v4, .. } = out.arena.stmt(stmts[4]).kind else {
            panic!("expected assign");
        };
        let ExprKind::TryPropagate(call_id) = out.arena.expr(v4).kind else {
            panic!("expected TryPropagate");
        };
        let ExprKind::Call { type_args, .. } = &out.arena.expr(call_id).kind else {
            panic!("expected Call");
        };
        assert_eq!(type_args.len(), 1);
    }

    #[test]
    fn error_recovery_reports_multiple_errors_without_panicking() {
        let mut b = TokenBuilder::new();
        // Error 1: unexpected `+` at top level
        b.push(TokenKind::Plus, "+").int("1").nl();
        // Valid function after recovery
        b.push(TokenKind::KwDef, "def")
            .ident("ok")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open()
            // Error 2: missing expression after `=`
            .ident("x")
            .push(TokenKind::Eq, "=")
            .nl()
            // Valid statement after recovery
            .push(TokenKind::KwReturn, "return")
            .int("42")
            .nl()
            .close();

        let (src, toks) = b.finish();
        let mut diags = DiagnosticBag::new();
        let out = parse(FileId(0), &src, &toks, &mut diags);

        assert!(diags.error_count() >= 2);
        assert!(diags
            .diagnostics()
            .iter()
            .any(|d| d.code == Some(codes::E0100)));
        assert!(diags
            .diagnostics()
            .iter()
            .any(|d| d.code == Some(codes::E0102)));
        // Recovered and parsed `def ok()`
        assert!(out
            .module
            .items
            .iter()
            .any(|id| matches!(out.arena.item(*id).kind, ItemKind::Fn(_))));
    }

    #[test]
    fn parse_let_if_expr_cast_comparisons_and_fn_type() {
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwType, "type")
            .ident("Handler")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::LParen, "(")
            .ident("str")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::Arrow, "->")
            .ident("bool")
            .push(TokenKind::KwRaises, "raises")
            .ident("IoError")
            .nl()
            .push(TokenKind::KwDef, "def")
            .ident("check")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open()
            .push(TokenKind::KwLet, "let")
            .push(TokenKind::LParen, "(")
            .ident("a")
            .push(TokenKind::Comma, ",")
            .ident("b")
            .push(TokenKind::RParen, ")")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::LParen, "(")
            .str_lit("\"hi\"")
            .push(TokenKind::Comma, ",")
            .int("1")
            .push(TokenKind::KwAs, "as")
            .ident("i64")
            .push(TokenKind::RParen, ")")
            .nl()
            .ident("ok")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::KwTrue, "true")
            .push(TokenKind::KwIf, "if")
            .ident("a")
            .push(TokenKind::KwIs, "is")
            .push(TokenKind::KwNot, "not")
            .push(TokenKind::KwNone, "None")
            .push(TokenKind::KwAnd, "and")
            .ident("a")
            .push(TokenKind::KwNot, "not")
            .push(TokenKind::KwIn, "in")
            .ident("blocked")
            .push(TokenKind::KwElse, "else")
            .push(TokenKind::KwFalse, "false")
            .nl()
            .close();

        let out = parse_ok(b);
        assert_eq!(out.module.items.len(), 2);
        let ItemKind::TypeAlias(ta) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected TypeAlias");
        };
        assert!(matches!(
            out.arena.ty(ta.ty).kind,
            TypeKind::Fn {
                raises: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn stored_ref_in_struct_field_emits_e0307() {
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwStruct, "struct")
            .ident("Holder")
            .open()
            .ident("r")
            .push(TokenKind::Colon, ":")
            .push(TokenKind::Amp, "&")
            .ident("int")
            .nl()
            .close();
        let (src, toks) = b.finish();
        let mut diags = DiagnosticBag::new();
        let _ = parse(FileId(0), &src, &toks, &mut diags);
        assert!(diags.has_errors());
        assert_eq!(diags.diagnostics()[0].code, Some(codes::E0307));
    }

    #[test]
    fn decodes_string_raw_fstring_and_inline_rust_literals() {
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwRust, "rust")
            .push(TokenKind::Colon, ":")
            .raw_str("\"\"\"fn raw() {}\"\"\"")
            .nl()
            .push(TokenKind::KwDef, "def")
            .ident("s")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open()
            .ident("a")
            .push(TokenKind::Eq, "=")
            .str_lit("\"hi\\n\"")
            .nl()
            .ident("c")
            .push(TokenKind::Eq, "=")
            .raw_str("r#\"a\\b\"#")
            .nl()
            .ident("d")
            .push(TokenKind::Eq, "=")
            .push(TokenKind::FStringStart, "f\"")
            .push(TokenKind::FStringText, "{{x}} ")
            .push(TokenKind::FStringExprStart, "{")
            .ident("v")
            .push(TokenKind::FStringFormatSpec, ":.2")
            .push(TokenKind::FStringExprEnd, "}")
            .push(TokenKind::FStringEnd, "\"")
            .nl()
            .close();

        let out = parse_ok(b);
        assert!(matches!(
            &out.arena.item(out.module.items[0]).kind,
            ItemKind::InlineRust { code } if out.arena.resolve(*code) == "fn raw() {}"
        ));
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[1]).kind else {
            panic!("expected Fn");
        };
        let stmts = &f.body.as_ref().unwrap().stmts;
        let StmtKind::Assign { value: a_val, .. } = out.arena.stmt(stmts[0]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(
            out.arena.expr(a_val).kind,
            ExprKind::Literal(Literal::Str(sym)) if out.arena.resolve(sym) == "hi\n"
        ));
        let StmtKind::Assign { value: c_val, .. } = out.arena.stmt(stmts[1]).kind else {
            panic!("expected assign");
        };
        assert!(matches!(
            out.arena.expr(c_val).kind,
            ExprKind::Literal(Literal::Str(sym)) if out.arena.resolve(sym) == "a\\b"
        ));
        let StmtKind::Assign { value: d_val, .. } = out.arena.stmt(stmts[2]).kind else {
            panic!("expected assign");
        };
        let ExprKind::FString(segs) = &out.arena.expr(d_val).kind else {
            panic!("expected fstring");
        };
        assert!(matches!(
            segs[0],
            FStringSegment::Literal(sym) if out.arena.resolve(sym) == "{x} "
        ));
        assert!(matches!(
            segs[1],
            FStringSegment::Expr { format_spec: Some(spec), .. } if out.arena.resolve(spec) == ".2"
        ));
    }

    #[test]
    fn synthetic_throughput_smoke() {
        // Build a synthetic 20,000-line token stream and measure parse throughput.
        let lines = 20_000usize;
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwDef, "def")
            .ident("bench")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open();
        for _ in 0..lines {
            b.ident("x")
                .push(TokenKind::Eq, "=")
                .ident("a")
                .push(TokenKind::Plus, "+")
                .int("1")
                .nl();
        }
        b.close();

        let (src, toks) = b.finish();
        let mut diags = DiagnosticBag::new();
        let t0 = std::time::Instant::now();
        let out = parse(FileId(0), &src, &toks, &mut diags);
        let elapsed = t0.elapsed();
        assert!(!diags.has_errors());
        assert_eq!(out.module.items.len(), 1);
        let lps = (lines as f64) / elapsed.as_secs_f64();
        eprintln!(
            "bag-parser throughput: {:.0} lines/s ({} lines in {:?})",
            lps, lines, elapsed
        );
    }

    #[test]
    fn parses_generic_static_method_without_breaking_value_indexing() {
        // `Set[int].new()` -> Call { callee: Field(Set, "new"), type_args: [int], args: [] }
        // `arr[i].len()`   -> Call { callee: Field(Index(arr, i), "len"), type_args: [], args: [] }
        let mut b = TokenBuilder::new();
        b.push(TokenKind::KwDef, "def")
            .ident("f")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .open()
            .ident("s")
            .push(TokenKind::Eq, "=")
            .ident("Set")
            .push(TokenKind::LBracket, "[")
            .ident("int")
            .push(TokenKind::RBracket, "]")
            .push(TokenKind::Dot, ".")
            .ident("new")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .nl()
            .ident("n")
            .push(TokenKind::Eq, "=")
            .ident("arr")
            .push(TokenKind::LBracket, "[")
            .ident("i")
            .push(TokenKind::RBracket, "]")
            .push(TokenKind::Dot, ".")
            .ident("len")
            .push(TokenKind::LParen, "(")
            .push(TokenKind::RParen, ")")
            .nl()
            .close();

        let (src, toks) = b.finish();
        let mut diags = DiagnosticBag::new();
        let out = parse(FileId(0), &src, &toks, &mut diags);
        assert!(!diags.has_errors(), "unexpected parse errors: {diags:?}");
        let ItemKind::Fn(f) = &out.arena.item(out.module.items[0]).kind else {
            panic!("expected fn");
        };
        let stmts = &f.body.as_ref().unwrap().stmts;
        let StmtKind::Assign { value: v0, .. } = out.arena.stmt(stmts[0]).kind else {
            panic!("expected assign 0");
        };
        match &out.arena.expr(v0).kind {
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                assert_eq!(type_args.len(), 1);
                assert!(args.is_empty());
                assert!(matches!(
                    out.arena.expr(*callee).kind,
                    ExprKind::Field { .. }
                ));
            }
            other => panic!("expected generic static call, got {other:?}"),
        }
        let StmtKind::Assign { value: v1, .. } = out.arena.stmt(stmts[1]).kind else {
            panic!("expected assign 1");
        };
        match &out.arena.expr(v1).kind {
            ExprKind::Call {
                callee, type_args, ..
            } => {
                assert!(type_args.is_empty());
                let ExprKind::Field { object, .. } = out.arena.expr(*callee).kind else {
                    panic!("expected field callee");
                };
                assert!(matches!(
                    out.arena.expr(object).kind,
                    ExprKind::Index { .. }
                ));
            }
            other => panic!("expected indexed method call, got {other:?}"),
        }
    }
}
