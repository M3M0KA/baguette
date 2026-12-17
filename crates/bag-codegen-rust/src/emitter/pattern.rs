use super::*;

impl Emitter<'_> {
    pub(super) fn emit_place(&mut self, place: &BirPlace, ctx: &FnCtx<'_>) {
        match place {
            BirPlace::Local(id) => self.write(&ctx.local_name(*id)),
            BirPlace::Field { base, field } => {
                self.emit_place_for_field(base, ctx);
                self.write(".");
                self.write(&sanitize_ident(field));
            }
            BirPlace::Index { base, index } => {
                self.write("*bag_index_mut(&mut ");
                self.emit_place(base, ctx);
                self.write(", ");
                self.emit_expr(index, ctx, 0);
                self.write(")");
            }
            BirPlace::Deref(inner) => {
                if let BirPlace::Local(id) = inner.as_ref() {
                    let ptr = effective_ptr(ctx, *id);
                    match ptr {
                        SmartPtrKind::ArcMutex => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write_lock();
                            return;
                        }
                        SmartPtrKind::ArcRwLock => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write_write_lock();
                            return;
                        }
                        SmartPtrKind::RcRefCell => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write(".borrow_mut()");
                            return;
                        }
                        _ => {}
                    }
                }
                self.write("*");
                self.emit_place(inner, ctx);
            }
        }
    }

    pub(super) fn emit_place_for_field(&mut self, place: &BirPlace, ctx: &FnCtx<'_>) {
        if let BirPlace::Deref(inner) = place {
            if let BirPlace::Local(id) = inner.as_ref() {
                match effective_ptr(ctx, *id) {
                    SmartPtrKind::ArcMutex => {
                        self.write(&ctx.local_name(*id));
                        self.write_lock();
                        return;
                    }
                    SmartPtrKind::ArcRwLock => {
                        self.write(&ctx.local_name(*id));
                        self.write_write_lock();
                        return;
                    }
                    SmartPtrKind::RcRefCell => {
                        self.write(&ctx.local_name(*id));
                        self.write(".borrow_mut()");
                        return;
                    }
                    _ => {}
                }
            }
        }
        self.emit_place(place, ctx);
    }

    pub(super) fn emit_pattern(&mut self, pat: &BirPattern, ctx: &FnCtx<'_>) {
        match pat {
            BirPattern::Wildcard => self.write("_"),
            BirPattern::Bind { local, mode } => {
                match mode {
                    BorrowMode::SharedRef => self.write("ref "),
                    BorrowMode::MutRef => self.write("ref mut "),
                    BorrowMode::Owned => {
                        if ctx.local_is_mut(*local) {
                            self.write("mut ");
                        }
                    }
                }
                self.write(&ctx.local_name(*local));
            }
            BirPattern::Literal(lit) => self.emit_lit(lit, true),
            BirPattern::Tuple(pats) => {
                self.write("(");
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_pattern(p, ctx);
                }
                if pats.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirPattern::Variant {
                enum_name,
                variant,
                fields,
            } => {
                if !enum_name.is_empty() {
                    self.write(enum_name);
                    self.write("::");
                }
                self.write(variant);
                if !fields.is_empty() {
                    let is_tuple = fields.iter().all(|(name, _)| name.is_none());
                    if is_tuple {
                        self.write("(");
                        for (i, (_, p)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            self.emit_pattern(p, ctx);
                        }
                        self.write(")");
                    } else {
                        self.write(" { ");
                        for (i, (name, p)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            if let Some(n) = name {
                                self.emit_named_field_pattern(n, p, ctx);
                            } else {
                                self.emit_pattern(p, ctx);
                            }
                        }
                        self.write(" }");
                    }
                }
            }
            BirPattern::Struct {
                struct_name,
                fields,
            } => {
                self.write(struct_name);
                self.write(" { ");
                for (i, (name, p)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_named_field_pattern(name, p, ctx);
                }
                self.write(" }");
            }
            BirPattern::Or(pats) => {
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(" | ");
                    }
                    self.emit_pattern(p, ctx);
                }
            }
        }
    }

    pub(super) fn emit_named_field_pattern(
        &mut self,
        field_name: &str,
        pat: &BirPattern,
        ctx: &FnCtx<'_>,
    ) {
        let sanitized = sanitize_ident(field_name);
        if let BirPattern::Bind { local, mode } = pat {
            if ctx.local_name(*local) == sanitized {
                match mode {
                    BorrowMode::SharedRef => self.write("ref "),
                    BorrowMode::MutRef => self.write("ref mut "),
                    BorrowMode::Owned => {
                        if ctx.local_is_mut(*local) {
                            self.write("mut ");
                        }
                    }
                }
                self.write(&sanitized);
                return;
            }
        }
        self.write(&sanitized);
        self.write(": ");
        self.emit_pattern(pat, ctx);
    }
}
