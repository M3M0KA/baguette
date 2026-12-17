use super::*;

impl Emitter<'_> {
    pub(super) fn emit_generic_params(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.write("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&g.name);
            if !g.bounds.is_empty() {
                self.write(": ");
                for (j, b) in g.bounds.iter().enumerate() {
                    if j > 0 {
                        self.write(" + ");
                    }
                    self.emit_generic_trait_bound(b, &g.name);
                }
            }
        }
        self.write(">");
    }

    pub(super) fn emit_generic_trait_bound(&mut self, bound: &TraitBound, param_name: &str) {
        self.write(&bound.trait_name);
        if !bound.type_args.is_empty() {
            self.write("<");
            for (i, arg) in bound.type_args.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_type(arg);
            }
            self.write(">");
        } else if is_std_ops_output_trait(&bound.trait_name) {
            self.write("<Output = ");
            self.write(param_name);
            self.write(">");
        }
    }

    pub(super) fn emit_generic_names(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.write("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&g.name);
        }
        self.write(">");
    }

    pub(super) fn emit_trait_bound(&mut self, bound: &TraitBound) {
        self.write(&bound.trait_name);
        if !bound.type_args.is_empty() {
            self.write("<");
            for (i, arg) in bound.type_args.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_type(arg);
            }
            self.write(">");
        }
    }

    pub(super) fn emit_borrowed_type(&mut self, mode: BorrowMode, ty: &BirType) {
        match (mode, ty) {
            (BorrowMode::Owned, _) => self.emit_type(ty),
            (BorrowMode::SharedRef, BirType::Str) => self.write("&str"),
            (BorrowMode::SharedRef, _) => {
                self.write("&");
                self.emit_type(ty);
            }
            (BorrowMode::MutRef, _) => {
                self.write("&mut ");
                self.emit_type(ty);
            }
        }
    }

    pub(super) fn emit_type(&mut self, ty: &BirType) {
        match ty {
            BirType::Unit => self.write("()"),
            BirType::Never => self.write("!"),
            BirType::Bool => self.write("bool"),
            BirType::I8 => self.write("i8"),
            BirType::I16 => self.write("i16"),
            BirType::I32 => self.write("i32"),
            BirType::I64 => self.write("i64"),
            BirType::Isize => self.write("isize"),
            BirType::U8 => self.write("u8"),
            BirType::U16 => self.write("u16"),
            BirType::U32 => self.write("u32"),
            BirType::U64 => self.write("u64"),
            BirType::Usize => self.write("usize"),
            BirType::F32 => self.write("f32"),
            BirType::F64 => self.write("f64"),
            BirType::Char => self.write("char"),
            BirType::Str => self.write("String"),
            BirType::Option(inner) => {
                self.write("Option<");
                self.emit_type(inner);
                self.write(">");
            }
            BirType::Result { ok, err } => {
                self.write("Result<");
                self.emit_type(ok);
                self.write(", ");
                self.emit_type(err);
                self.write(">");
            }
            BirType::Tuple(elems) => {
                self.write("(");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type(e);
                }
                if elems.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirType::List(elem) => {
                self.write("Vec<");
                self.emit_type(elem);
                self.write(">");
            }
            BirType::Dict { key, value } => {
                self.write("HashMap<");
                self.emit_type(key);
                self.write(", ");
                self.emit_type(value);
                self.write(">");
            }
            BirType::Struct {
                name, type_args, ..
            }
            | BirType::Enum {
                name, type_args, ..
            } => {
                self.write(name);
                if !type_args.is_empty() {
                    self.write("<");
                    for (i, a) in type_args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_type(a);
                    }
                    self.write(">");
                }
            }
            BirType::TypeParam { name, .. } => self.write(name),
            BirType::FnPtr { params, ret } => {
                self.write("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type(p);
                }
                self.write(")");
                if **ret != BirType::Unit {
                    self.write(" -> ");
                    self.emit_type(ret);
                }
            }
            BirType::SmartPtr { kind, inner } => match kind {
                SmartPtrKind::None => self.emit_type(inner),
                SmartPtrKind::Box => {
                    self.write("Box<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::Rc => {
                    self.write("Rc<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::RcRefCell => {
                    self.write("Rc<RefCell<");
                    self.emit_type(inner);
                    self.write(">>");
                }
                SmartPtrKind::Arc => {
                    self.write("Arc<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::ArcMutex => {
                    self.write("Arc<Mutex<");
                    self.emit_type(inner);
                    self.write(">>");
                }
                SmartPtrKind::ArcRwLock => {
                    self.write("Arc<RwLock<");
                    self.emit_type(inner);
                    self.write(">>");
                }
            },
            BirType::Ref { mode, inner } => self.emit_borrowed_type(*mode, inner),
            BirType::Future(inner) => {
                self.write("impl std::future::Future<Output = ");
                self.emit_type(inner);
                self.write(">");
            }
            BirType::Named { name, type_args } => {
                if let Some(spec) = StdRegistry::global().find_type(name) {
                    let mapped = self.map_bag_std_path(&spec.rust_path);
                    self.write(&mapped);
                } else {
                    self.write(name);
                }
                if !type_args.is_empty() {
                    self.write("<");
                    for (i, a) in type_args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_type(a);
                    }
                    self.write(">");
                }
            }
            BirType::Opaque(name) => {
                if name == "JoinHandle" {
                    self.write("std::thread::JoinHandle<()>");
                } else {
                    self.write(name);
                }
            }
        }
    }
}
