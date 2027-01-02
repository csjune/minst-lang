use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntKind {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
}

impl IntKind {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "i8" => Some(Self::I8),
            "i16" => Some(Self::I16),
            "i32" => Some(Self::I32),
            "i64" => Some(Self::I64),
            "isize" => Some(Self::Isize),
            "u8" => Some(Self::U8),
            "u16" => Some(Self::U16),
            "u32" => Some(Self::U32),
            "u64" => Some(Self::U64),
            "usize" => Some(Self::Usize),
            _ => None,
        }
    }

    pub(crate) fn bits(self) -> u32 {
        match self {
            IntKind::I8 | IntKind::U8 => 8,
            IntKind::I16 | IntKind::U16 => 16,
            IntKind::I32 | IntKind::U32 => 32,
            IntKind::I64 | IntKind::Isize | IntKind::U64 | IntKind::Usize => 64,
        }
    }

    pub(crate) fn is_signed(self) -> bool {
        matches!(
            self,
            IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64 | IntKind::Isize
        )
    }

    pub(super) fn llvm_ty(self) -> &'static str {
        match self.bits() {
            8 => "i8",
            16 => "i16",
            32 => "i32",
            _ => "i64",
        }
    }

    pub(crate) fn mangle(self) -> &'static str {
        match self {
            IntKind::I8 => "i8",
            IntKind::I16 => "i16",
            IntKind::I32 => "i32",
            IntKind::I64 => "i64",
            IntKind::Isize => "isize",
            IntKind::U8 => "u8",
            IntKind::U16 => "u16",
            IntKind::U32 => "u32",
            IntKind::U64 => "u64",
            IntKind::Usize => "usize",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatKind {
    F32,
    F64,
}

impl FloatKind {
    pub(super) fn llvm_ty(self) -> &'static str {
        match self {
            FloatKind::F32 => "float",
            FloatKind::F64 => "double",
        }
    }

    pub(super) fn mangle(self) -> &'static str {
        match self {
            FloatKind::F32 => "f32",
            FloatKind::F64 => "f64",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IrType {
    Unit,
    Bool,
    Char,
    Int(IntKind),
    Float(FloatKind),
    Str,
    List(Box<IrType>),
    Map(Box<IrType>, Box<IrType>),
    Option(Box<IrType>),
    Result(Box<IrType>, Box<IrType>),
    Struct(String),
    Enum(String),
}

impl IrType {
    pub(super) fn is_copy(&self) -> bool {
        matches!(
            self,
            IrType::Unit | IrType::Bool | IrType::Char | IrType::Int(_) | IrType::Float(_)
        )
    }

    /// LLVM type used inside structs/allocas/values (Unit maps to i8).
    pub(super) fn llvm_val_ty(&self) -> String {
        match self {
            IrType::Unit => "i8".to_string(),
            IrType::Bool => "i1".to_string(),
            IrType::Char => "i32".to_string(),
            IrType::Int(k) => k.llvm_ty().to_string(),
            IrType::Float(k) => k.llvm_ty().to_string(),
            IrType::Str => "%MinstStr".to_string(),
            IrType::List(_) => "%MinstList".to_string(),
            IrType::Map(_, _) => "%MinstMap".to_string(),
            IrType::Option(inner) => format!("{{ i8, {} }}", inner.llvm_val_ty()),
            IrType::Result(ok, err) => {
                format!("{{ i8, {}, {} }}", ok.llvm_val_ty(), err.llvm_val_ty())
            }
            IrType::Struct(name) => format!("%type.{}", name),
            IrType::Enum(name) => format!("%enum.{}", name),
        }
    }

    pub(super) fn llvm_ret_ty(&self) -> String {
        match self {
            IrType::Unit => "void".to_string(),
            other => other.llvm_val_ty(),
        }
    }

    pub(super) fn mangle(&self) -> String {
        match self {
            IrType::Unit => "unit".to_string(),
            IrType::Bool => "bool".to_string(),
            IrType::Char => "char".to_string(),
            IrType::Int(k) => k.mangle().to_string(),
            IrType::Float(k) => k.mangle().to_string(),
            IrType::Str => "str".to_string(),
            IrType::List(t) => format!("list_{}", t.mangle()),
            IrType::Map(k, v) => format!("map_{}_{}", k.mangle(), v.mangle()),
            IrType::Option(t) => format!("opt_{}", t.mangle()),
            IrType::Result(o, e) => format!("res_{}_{}", o.mangle(), e.mangle()),
            IrType::Struct(n) => format!("S{}.{n}", n.len()),
            IrType::Enum(n) => format!("E{}.{n}", n.len()),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct StructLayout {
    pub(super) field_indices: HashMap<String, usize>,
    pub(super) field_types: Vec<(String, IrType)>,
}

#[derive(Debug, Clone)]
pub(super) struct EnumVariantLayout {
    pub(super) tag: i32,
    pub(super) field_types: Vec<IrType>,
}

impl EnumVariantLayout {
    pub(super) fn has_payload(&self) -> bool {
        !self.field_types.is_empty()
    }

    pub(super) fn payload_llvm_ty(&self) -> String {
        let inner: Vec<String> = self.field_types.iter().map(IrType::llvm_val_ty).collect();
        format!("{{ {} }}", inner.join(", "))
    }
}

#[derive(Debug, Clone)]
pub(super) struct EnumLayout {
    pub(super) variants: HashMap<String, EnumVariantLayout>,
    pub(super) variant_order: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct VarSlot {
    pub(super) ptr: String, // LLVM ptr holding value (either caller ptr or local alloca)
    pub(super) ty: IrType,
    pub(super) owned: bool, // true if owned by this function's scope and dropped on exit
    pub(super) drop_flag: Option<String>, // `ptr` to `i1` for custom Drop or checked owners
}

#[derive(Debug, Clone)]
pub(super) struct LoopLabels {
    pub(super) cond_label: String,
    pub(super) end_label: String,
    pub(super) scope_depth: usize,
}

// Dots are legal in LLVM names but not in a source identifier. Retain the
// module separators: `a.b` and `a_b` must not share a symbol. Numeric
// length-prefixed segments cannot be mistaken for a source path component.
pub(super) fn mangle_type_name(mod_id: &str, name: &str) -> String {
    if mod_id.is_empty() {
        name.into()
    } else {
        format!("{mod_id}.{name}")
    }
}

pub(super) fn mangle_fn_name(mod_id: &str, name: &str) -> String {
    if mod_id.is_empty() {
        format!("minst_fn_{name}")
    } else {
        format!("minst_mod_{mod_id}.{name}")
    }
}

pub(super) fn mangle_method(owner: &str, method: &str) -> String {
    format!("minst_m_{owner}.{method}")
}

pub(super) fn specialize(mut base: String, args: &[IrType]) -> String {
    use std::fmt::Write;
    for ty in args {
        let part = ty.mangle();
        write!(base, ".{}.{part}", part.len()).unwrap();
    }
    base
}

#[derive(Debug, Clone)]
pub(super) struct LambdaReturnTarget {
    pub(super) end_label: String,
    pub(super) res_slot: Option<String>,
    pub(super) ret_ty: Option<IrType>,
    pub(super) scope_depth: usize,
}

#[derive(Debug, Clone)]
pub(super) enum ScopeOwned {
    Slot(String, IrType, Option<String>),
    ByteBuf(String),
}

pub(super) struct FnBuilder {
    pub(super) ret_ty: IrType,
    pub(super) subst: HashMap<String, IrType>,
    pub(super) borrowed_params: HashSet<String>,
    pub(super) allocas: String,
    pub(super) body: String,
    pub(super) current_block: String,
    pub(super) scopes: Vec<HashMap<String, VarSlot>>,
    pub(super) scope_owned: Vec<Vec<ScopeOwned>>,
    pub(super) loops: Vec<LoopLabels>,
    pub(super) lambda_returns: Vec<LambdaReturnTarget>,
    pub(super) next_tmp: usize,
    pub(super) next_lbl: usize,
    pub(super) terminated: bool,
}

impl FnBuilder {
    pub(super) fn new(ret_ty: IrType) -> Self {
        Self {
            ret_ty,
            subst: HashMap::new(),
            borrowed_params: HashSet::new(),
            allocas: String::with_capacity(256),
            body: String::with_capacity(1024),
            current_block: "entry".to_string(),
            scopes: Vec::new(),
            scope_owned: Vec::new(),
            loops: Vec::new(),
            lambda_returns: Vec::new(),
            next_tmp: 0,
            next_lbl: 0,
            terminated: false,
        }
    }

    pub(super) fn tmp(&mut self) -> String {
        let id = self.next_tmp;
        self.next_tmp += 1;
        format!("%t{}", id)
    }

    pub(super) fn label(&mut self, prefix: &str) -> String {
        let id = self.next_lbl;
        self.next_lbl += 1;
        format!("{}.{}", prefix, id)
    }

    pub(super) fn alloca(&mut self, hint: &str, llvm_ty: &str) -> String {
        let id = self.next_tmp;
        self.next_tmp += 1;
        let reg = format!("%v_{}_{}", hint, id);
        let _ = writeln!(self.allocas, "  {} = alloca {}", reg, llvm_ty);
        reg
    }

    pub(super) fn emit(&mut self, line: String) {
        if !self.terminated {
            self.body.push_str("  ");
            self.body.push_str(&line);
            self.body.push('\n');
        }
    }

    /// Store an already owned value without changing its layout or ownership.
    pub(super) fn store_value(&mut self, ty: &IrType, value: &str, ptr: &str) {
        let layout = ty.llvm_val_ty();
        // LLVM 23.1 SLP can fail on adjacent { i8, i16 } stores (#113).
        // Let typed GEP handle padding; do not assume an endian or pack bytes.
        if let IrType::Option(payload) = ty
            && matches!(**payload, IrType::Int(IntKind::I16 | IntKind::U16))
        {
            for (field, part_ty) in ["i8", "i16"].iter().enumerate() {
                let dest = self.tmp();
                let part = self.tmp();
                self.emit(format!(
                    "{dest} = getelementptr inbounds {layout}, ptr {ptr}, i32 0, i32 {field}"
                ));
                self.emit(format!("{part} = extractvalue {layout} {value}, {field}"));
                self.emit(format!("store {part_ty} {part}, ptr {dest}"));
            }
        } else {
            self.emit(format!("store {layout} {value}, ptr {ptr}"));
        }
    }

    pub(super) fn start_block(&mut self, label: &str) {
        let _ = writeln!(self.body, "{}:", label);
        self.current_block.clear();
        self.current_block.push_str(label);
        self.terminated = false;
    }

    pub(super) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.scope_owned.push(Vec::new());
    }

    pub(super) fn pop_scope(&mut self) {
        self.scopes.pop();
        self.scope_owned.pop();
    }

    pub(super) fn pin_temporary(&mut self, hint: &str, value: &str, ty: &IrType) -> String {
        let ptr = self.alloca(hint, &ty.llvm_val_ty());
        self.store_value(ty, value, &ptr);
        self.register_owned(ptr.clone(), ty.clone());
        ptr
    }

    pub(super) fn register_owned(&mut self, ptr: String, ty: IrType) {
        self.register_owned_flagged(ptr, ty, None);
    }

    pub(super) fn register_owned_flagged(
        &mut self,
        ptr: String,
        ty: IrType,
        drop_flag: Option<String>,
    ) {
        if let Some(s) = self.scope_owned.last_mut() {
            s.push(ScopeOwned::Slot(ptr, ty, drop_flag));
        }
    }

    pub(super) fn register_owned_buf(&mut self, ptr: String) {
        if let Some(s) = self.scope_owned.last_mut() {
            s.push(ScopeOwned::ByteBuf(ptr));
        }
    }

    pub(super) fn define(&mut self, name: String, slot: VarSlot) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name, slot);
        }
    }

    pub(super) fn is_place(&self, expr: &crate::ast::Expr) -> bool {
        expr.place_root()
            .is_some_and(|name| self.lookup(name).is_some())
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&VarSlot> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(name) {
                return Some(v);
            }
        }
        None
    }
}
