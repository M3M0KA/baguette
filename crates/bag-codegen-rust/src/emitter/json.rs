use super::*;

impl Emitter<'_> {
    pub(super) fn emit_struct_json_impls(&mut self, s: &BirStruct) {
        self.write("\nimpl bag_std::json_traits::BagToJson for ");
        self.write(&s.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn to_json(&self) -> String {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let mut __out = String::from(\"{\");");
        for (i, f) in s.fields.iter().enumerate() {
            if i > 0 {
                self.write_indent();
                self.writeln("__out.push(',');");
            }
            self.write_indent();
            let _ = writeln!(self.buf, "__out.push_str(\"\\\"{}\\\":\");", f.name);
            self.line += 1;
            self.col = 1;
            self.write_indent();
            let fname = sanitize_ident(&f.name);
            self.write("__out.push_str(&bag_std::json_traits::BagToJson::to_json(&self.");
            self.write(&fname);
            self.writeln("));");
        }
        self.write_indent();
        self.writeln("__out.push('}');");
        self.write_indent();
        self.writeln("__out");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");

        self.write("\nimpl bag_std::json_traits::BagFromJson for ");
        self.write(&s.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn from_json(s: &str) -> Result<Self, bag_std::errors::JsonError> {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __fields = bag_std::json_traits::parse_json_object_fields(s)?;");
        self.write_indent();
        self.writeln("Result::Ok(Self {");
        self.indent += 1;
        for f in &s.fields {
            self.write_indent();
            let fname = sanitize_ident(&f.name);
            self.write(&fname);
            self.write(": bag_std::json_traits::BagFromJson::from_json(");
            if matches!(f.ty, BirType::Option(_)) {
                self.write("__fields.get(\"");
                self.write(&f.name);
                self.write("\").map(|v| v.as_str()).unwrap_or(\"null\")");
            } else {
                self.write("__fields.get(\"");
                self.write(&f.name);
                self.write("\").map(|v| v.as_str()).ok_or_else(|| bag_std::errors::JsonError::new(\"missing field `");
                self.write(&f.name);
                self.write("`\"))?");
            }
            self.writeln(")?,");
        }
        self.indent -= 1;
        self.write_indent();
        self.writeln("})");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");
    }

    pub(super) fn emit_enum_json_impls(&mut self, en: &BirEnum) {
        self.write("\nimpl bag_std::json_traits::BagToJson for ");
        self.write(&en.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn to_json(&self) -> String {");
        self.indent += 1;
        self.write_indent();
        self.writeln("match self {");
        self.indent += 1;
        for v in &en.variants {
            self.write_indent();
            self.write(&en.name);
            self.write("::");
            self.write(&v.name);
            if v.fields.is_empty() {
                self.write(" => bag_std::json_traits::escape_json_string(\"");
                self.write(&v.name);
                self.writeln("\"),");
            } else {
                let is_tuple = v
                    .fields
                    .iter()
                    .all(|f| f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit()));
                if is_tuple {
                    self.write("(");
                    for i in 0..v.fields.len() {
                        if i > 0 {
                            self.write(", ");
                        }
                        let _ = write!(self.buf, "__v{i}");
                    }
                    self.writeln(") => {");
                    self.indent += 1;
                    self.write_indent();
                    self.write("let mut __out = String::from(\"{\\\"");
                    self.write(&v.name);
                    self.writeln("\\\":[\");");
                    for i in 0..v.fields.len() {
                        if i > 0 {
                            self.write_indent();
                            self.writeln("__out.push(',');");
                        }
                        self.write_indent();
                        let _ = writeln!(
                            self.buf,
                            "__out.push_str(&bag_std::json_traits::BagToJson::to_json(__v{i}));"
                        );
                        self.line += 1;
                        self.col = 1;
                    }
                    self.write_indent();
                    self.writeln("__out.push_str(\"]}\");");
                    self.write_indent();
                    self.writeln("__out");
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                } else {
                    self.write(" { ");
                    for (i, f) in v.fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.write(&sanitize_ident(&f.name));
                    }
                    self.writeln(" } => {");
                    self.indent += 1;
                    self.write_indent();
                    self.write("let mut __out = String::from(\"{\\\"");
                    self.write(&v.name);
                    self.writeln("\\\":{\");");
                    for (i, f) in v.fields.iter().enumerate() {
                        if i > 0 {
                            self.write_indent();
                            self.writeln("__out.push(',');");
                        }
                        self.write_indent();
                        let _ = writeln!(self.buf, "__out.push_str(\"\\\"{}\\\":\");", f.name);
                        self.line += 1;
                        self.col = 1;
                        self.write_indent();
                        let fname = sanitize_ident(&f.name);
                        self.write("__out.push_str(&bag_std::json_traits::BagToJson::to_json(");
                        self.write(&fname);
                        self.writeln("));");
                    }
                    self.write_indent();
                    self.writeln("__out.push_str(\"}}\");");
                    self.write_indent();
                    self.writeln("__out");
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                }
            }
        }
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");

        self.write("\nimpl bag_std::json_traits::BagFromJson for ");
        self.write(&en.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn from_json(s: &str) -> Result<Self, bag_std::errors::JsonError> {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __trimmed = s.trim();");
        self.write_indent();
        self.writeln("if __trimmed.starts_with('\"') {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __tag = bag_std::json_traits::parse_json_string(__trimmed)?;");
        self.write_indent();
        self.writeln("return match __tag.as_str() {");
        self.indent += 1;
        for v in &en.variants {
            if v.fields.is_empty() {
                self.write_indent();
                self.write("\"");
                self.write(&v.name);
                self.write("\" => Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.writeln("),");
            }
        }
        self.write_indent();
        self.writeln("_ => Result::Err(bag_std::errors::JsonError::new(format!(\"unknown variant `{__tag}`\"))),");
        self.indent -= 1;
        self.write_indent();
        self.writeln("};");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.write_indent();
        self.writeln("let __obj = bag_std::json_traits::parse_json_object_fields(__trimmed)?;");
        for v in &en.variants {
            if v.fields.is_empty() {
                continue;
            }
            self.write_indent();
            self.write("if let Some(__raw) = __obj.get(\"");
            self.write(&v.name);
            self.writeln("\") {");
            self.indent += 1;
            let is_tuple = v
                .fields
                .iter()
                .all(|f| f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit()));
            if is_tuple {
                self.write_indent();
                self.writeln(
                    "let __elems = bag_std::json_traits::parse_json_array_elements(__raw)?;",
                );
                self.write_indent();
                let _ = writeln!(
                    self.buf,
                    "if __elems.len() != {} {{ return Result::Err(bag_std::errors::JsonError::new(\"wrong variant arity\")); }}",
                    v.fields.len()
                );
                self.line += 1;
                self.col = 1;
                self.write_indent();
                self.write("return Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.write("(");
                for i in 0..v.fields.len() {
                    if i > 0 {
                        self.write(", ");
                    }
                    let _ = write!(
                        self.buf,
                        "bag_std::json_traits::BagFromJson::from_json(&__elems[{i}])?"
                    );
                }
                self.writeln("));");
            } else {
                self.write_indent();
                self.writeln("let __fs = bag_std::json_traits::parse_json_object_fields(__raw)?;");
                self.write_indent();
                self.write("return Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.writeln(" {");
                self.indent += 1;
                for f in &v.fields {
                    self.write_indent();
                    let fname = sanitize_ident(&f.name);
                    self.write(&fname);
                    self.write(": bag_std::json_traits::BagFromJson::from_json(__fs.get(\"");
                    self.write(&f.name);
                    self.write("\").map(|v| v.as_str()).ok_or_else(|| bag_std::errors::JsonError::new(\"missing variant field\"))?)?,");
                    self.write("\n");
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("});");
            }
            self.indent -= 1;
            self.write_indent();
            self.writeln("}");
        }
        self.write_indent();
        self.writeln(
            "Result::Err(bag_std::errors::JsonError::new(\"unknown enum variant in JSON\"))",
        );
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");
    }
}

pub(super) fn is_bir_type_json_compatible(
    ty: &BirType,
    module: &BirModule,
    visited: &mut HashSet<String>,
) -> bool {
    match ty {
        BirType::Bool
        | BirType::I8
        | BirType::I16
        | BirType::I32
        | BirType::I64
        | BirType::Isize
        | BirType::U8
        | BirType::U16
        | BirType::U32
        | BirType::U64
        | BirType::Usize
        | BirType::F32
        | BirType::F64
        | BirType::Char
        | BirType::Str => true,
        BirType::Option(inner) | BirType::List(inner) => {
            is_bir_type_json_compatible(inner, module, visited)
        }
        BirType::SmartPtr {
            kind: SmartPtrKind::Box,
            inner,
        } => is_bir_type_json_compatible(inner, module, visited),
        BirType::Dict { key, value } => {
            **key == BirType::Str && is_bir_type_json_compatible(value, module, visited)
        }
        BirType::Struct {
            id,
            name,
            type_args,
        } => {
            if !type_args.is_empty() {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            module.get_struct(*id).is_some_and(|s| {
                s.generics.is_empty()
                    && s.fields
                        .iter()
                        .all(|f| is_bir_type_json_compatible(&f.ty, module, visited))
            })
        }
        BirType::Enum {
            id,
            name,
            type_args,
        } => {
            if !type_args.is_empty() {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            module.get_enum(*id).is_some_and(|e| {
                e.generics.is_empty()
                    && e.variants.iter().all(|v| {
                        v.fields
                            .iter()
                            .all(|f| is_bir_type_json_compatible(&f.ty, module, visited))
                    })
            })
        }
        _ => false,
    }
}

pub(super) fn is_bir_struct_json_compatible(s: &BirStruct, module: &BirModule) -> bool {
    if !s.generics.is_empty() {
        return false;
    }
    let mut visited = HashSet::new();
    visited.insert(s.name.clone());
    s.fields
        .iter()
        .all(|f| is_bir_type_json_compatible(&f.ty, module, &mut visited))
}

pub(super) fn is_bir_enum_json_compatible(en: &BirEnum, module: &BirModule) -> bool {
    if !en.generics.is_empty() {
        return false;
    }
    let mut visited = HashSet::new();
    visited.insert(en.name.clone());
    en.variants.iter().all(|v| {
        v.fields
            .iter()
            .all(|f| is_bir_type_json_compatible(&f.ty, module, &mut visited))
    })
}
