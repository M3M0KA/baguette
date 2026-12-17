//! Type system, ownership modes, smart-pointer kinds, and IDs for Baguette IR (BIR).

use std::fmt;

macro_rules! define_bir_id {
    ($name:ident, $prefix:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $prefix, self.0)
            }
        }
    };
}

define_bir_id!(
    StructId,
    "s",
    "Identifier for a [`BirStruct`] in a [`BirModule`]."
);
define_bir_id!(
    EnumId,
    "e",
    "Identifier for a [`BirEnum`] in a [`BirModule`]."
);
define_bir_id!(
    ProtocolId,
    "p",
    "Identifier for a [`BirProtocol`] in a [`BirModule`]."
);
define_bir_id!(FnId, "fn", "Identifier for a [`BirFn`] in a [`BirModule`].");
define_bir_id!(
    LocalId,
    "_",
    "Identifier for a local variable or parameter in a [`BirFn`]."
);
define_bir_id!(TypeParamId, "T", "Identifier for a generic type parameter.");

/// Inferred or explicit parameter/value passing mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorrowMode {
    /// Passed or held by value (`T`).
    #[default]
    Owned,
    /// Shared immutable borrow (`&T`; for `Str`, lowers to `&str` in Rust).
    SharedRef,
    /// Exclusive mutable borrow (`&mut T`).
    MutRef,
}

impl BorrowMode {
    #[inline]
    pub const fn as_prefix(self) -> &'static str {
        match self {
            BorrowMode::Owned => "",
            BorrowMode::SharedRef => "&",
            BorrowMode::MutRef => "&mut ",
        }
    }
}

impl fmt::Display for BorrowMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BorrowMode::Owned => f.write_str("owned"),
            BorrowMode::SharedRef => f.write_str("&"),
            BorrowMode::MutRef => f.write_str("&mut"),
        }
    }
}

/// Minimal automatic or explicit smart-pointer wrapper kind.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum SmartPtrKind {
    /// Direct value without pointer indirection.
    #[default]
    None,
    /// Single-owner heap indirection (`Box<T>`), e.g. recursive types or explicit `box[T]`.
    Box,
    /// Single-thread shared immutable ownership (`Rc<T>`).
    Rc,
    /// Single-thread shared mutable ownership (`Rc<RefCell<T>>`).
    RcRefCell,
    /// Thread-safe shared immutable ownership (`Arc<T>`).
    Arc,
    /// Thread-safe shared mutable ownership (`Arc<Mutex<T>>`).
    ArcMutex,
    /// Thread-safe read-heavy shared mutable ownership (`Arc<RwLock<T>>`).
    ArcRwLock,
}

impl SmartPtrKind {
    #[inline]
    pub const fn is_wrapped(self) -> bool {
        !matches!(self, SmartPtrKind::None)
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            SmartPtrKind::None => "none",
            SmartPtrKind::Box => "Box",
            SmartPtrKind::Rc => "Rc",
            SmartPtrKind::RcRefCell => "Rc<RefCell>",
            SmartPtrKind::Arc => "Arc",
            SmartPtrKind::ArcMutex => "Arc<Mutex>",
            SmartPtrKind::ArcRwLock => "Arc<RwLock>",
        }
    }
}

impl fmt::Display for SmartPtrKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Automatic trait derives emitted on structs and enums when all fields satisfy them.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeriveKind {
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
}

impl DeriveKind {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            DeriveKind::Debug => "Debug",
            DeriveKind::Clone => "Clone",
            DeriveKind::Copy => "Copy",
            DeriveKind::PartialEq => "PartialEq",
            DeriveKind::Eq => "Eq",
            DeriveKind::PartialOrd => "PartialOrd",
            DeriveKind::Ord => "Ord",
            DeriveKind::Hash => "Hash",
            DeriveKind::Default => "Default",
        }
    }
}

impl fmt::Display for DeriveKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A protocol or Rust trait bound attached to a [`GenericParam`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TraitBound {
    pub trait_name: String,
    pub type_args: Vec<BirType>,
}

impl TraitBound {
    pub fn simple(name: impl Into<String>) -> Self {
        Self {
            trait_name: name.into(),
            type_args: Vec::new(),
        }
    }
}

/// Generic type parameter with inferred and/or explicit trait bounds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GenericParam {
    pub id: TypeParamId,
    pub name: String,
    pub bounds: Vec<TraitBound>,
}

/// Fully resolved static type in BIR.
///
/// Note that Baguette's default `int` lowers to [`BirType::I32`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BirType {
    Unit,
    Never,
    Bool,
    I8,
    I16,
    /// Default Baguette `int` type (`i32`).
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    Char,
    /// Baguette unified string (`String` when owned, `&str` when borrowed).
    Str,
    /// `T?` -> `Option<T>`.
    Option(Box<BirType>),
    /// `T raises E` -> `Result<T, E>`.
    Result {
        ok: Box<BirType>,
        err: Box<BirType>,
    },
    Tuple(Vec<BirType>),
    /// Dynamic list (`Vec<T>`).
    List(Box<BirType>),
    /// Key-value map (`HashMap<K, V>`).
    Dict {
        key: Box<BirType>,
        value: Box<BirType>,
    },
    Struct {
        id: StructId,
        name: String,
        type_args: Vec<BirType>,
    },
    Enum {
        id: EnumId,
        name: String,
        type_args: Vec<BirType>,
    },
    TypeParam {
        id: TypeParamId,
        name: String,
    },
    FnPtr {
        params: Vec<BirType>,
        ret: Box<BirType>,
    },
    SmartPtr {
        kind: SmartPtrKind,
        inner: Box<BirType>,
    },
    Ref {
        mode: BorrowMode,
        inner: Box<BirType>,
    },
    /// Named standard-library or external generic type (e.g. `Path`, `Set<T>`, `Sender<T>`, `IoError`).
    Named {
        name: String,
        type_args: Vec<BirType>,
    },
    /// Asynchronous computation yielding `Output` (`Future<T>`).
    Future(Box<BirType>),
    /// Opaque external Rust or `bag-std` type name.
    Opaque(String),
}

impl BirType {
    /// Returns Baguette's default integer type (`i32`).
    #[inline]
    pub const fn int() -> Self {
        BirType::I32
    }

    pub fn option(inner: BirType) -> Self {
        BirType::Option(Box::new(inner))
    }

    pub fn result(ok: BirType, err: BirType) -> Self {
        BirType::Result {
            ok: Box::new(ok),
            err: Box::new(err),
        }
    }

    pub fn list(elem: BirType) -> Self {
        BirType::List(Box::new(elem))
    }

    pub fn dict(key: BirType, value: BirType) -> Self {
        BirType::Dict {
            key: Box::new(key),
            value: Box::new(value),
        }
    }

    pub fn smart_ptr(kind: SmartPtrKind, inner: BirType) -> Self {
        if kind == SmartPtrKind::None {
            inner
        } else {
            BirType::SmartPtr {
                kind,
                inner: Box::new(inner),
            }
        }
    }

    pub fn borrowed(mode: BorrowMode, inner: BirType) -> Self {
        if mode == BorrowMode::Owned {
            inner
        } else {
            BirType::Ref {
                mode,
                inner: Box::new(inner),
            }
        }
    }

    pub fn named(name: impl Into<String>, type_args: Vec<BirType>) -> Self {
        BirType::Named {
            name: name.into(),
            type_args,
        }
    }

    pub fn type_param(id: u32, name: impl Into<String>) -> Self {
        BirType::TypeParam {
            id: TypeParamId(id),
            name: name.into(),
        }
    }

    pub fn fn_ptr(params: Vec<BirType>, ret: BirType) -> Self {
        BirType::FnPtr {
            params,
            ret: Box::new(ret),
        }
    }

    pub fn future(output: BirType) -> Self {
        BirType::Future(Box::new(output))
    }

    /// Returns `true` for trivially copyable primitive scalar types.
    pub const fn is_copy_primitive(&self) -> bool {
        matches!(
            self,
            BirType::Unit
                | BirType::Never
                | BirType::Bool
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
        )
    }

    /// Returns `true` for signed or unsigned integer primitive types.
    pub const fn is_integer(&self) -> bool {
        matches!(
            self,
            BirType::I8
                | BirType::I16
                | BirType::I32
                | BirType::I64
                | BirType::Isize
                | BirType::U8
                | BirType::U16
                | BirType::U32
                | BirType::U64
                | BirType::Usize
        )
    }
}
