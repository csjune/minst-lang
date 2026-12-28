use crate::diagnostic::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Const(ConstDecl),
    Fn(FnDecl),
    ExternFn(ExternFnDecl),
    Type(TypeDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Use(UseDecl),
    Test(TestDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
}

impl TestDecl {
    pub(crate) fn function(&self, name: String) -> FnDecl {
        FnDecl {
            name_span: self.span,
            is_pub: false,
            name,
            generic_params: Vec::new(),
            receiver: Receiver::None,
            params: self.params.clone(),
            ret_ty: self.ret_ty.clone(),
            body: Some(self.body.clone()),
            span: self.span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UseDecl {
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub span: Span,
}

impl UseDecl {
    pub fn local_name(&self) -> &str {
        self.alias
            .as_deref()
            .unwrap_or_else(|| self.path.last().map(String::as_str).unwrap_or(""))
    }

    pub fn module_id(&self) -> String {
        self.path.join(".")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAbi {
    Value,
    Pointer,
    Vector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExternalTarget {
    Direct,
    Symbol(String),
    Indirect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFnDecl {
    pub is_pub: bool,
    pub name: String,
    pub target: ExternalTarget,
    pub param_abi: Vec<ExternalAbi>,
    pub result_abi: ExternalAbi,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenericParam {
    pub name: String,
    pub bounds: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamMode {
    ReadOnly,
    Mut,
    Take,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receiver {
    None,
    ReadOnly(Span),
    Mut(Span),
    Take(Span),
}

impl Receiver {
    pub(crate) fn mode(self) -> Option<ParamMode> {
        match self {
            Self::None => None,
            Self::ReadOnly(_) => Some(ParamMode::ReadOnly),
            Self::Mut(_) => Some(ParamMode::Mut),
            Self::Take(_) => Some(ParamMode::Take),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub mode: ParamMode,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub name_span: Span,
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub receiver: Receiver,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub body: Option<Block>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeDecl {
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub traits: Vec<String>,
    pub fields: Vec<FieldDecl>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

pub(crate) fn is_destructor(traits: &[String], method: &str) -> bool {
    method == "drop" && traits.iter().any(|t| t == "Drop")
}

impl TypeDecl {
    pub(crate) fn callable_methods(&self) -> impl Iterator<Item = &FnDecl> {
        self.methods
            .iter()
            .filter(|m| !is_destructor(&self.traits, &m.name))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraitDecl {
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    Named {
        name: String,
        args: Vec<TypeExpr>,
        span: Span,
    },
    List(Box<TypeExpr>, Span),
    Optional(Box<TypeExpr>, Span),
    Unit(Span),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Named { span, .. }
            | TypeExpr::List(_, span)
            | TypeExpr::Optional(_, span)
            | TypeExpr::Unit(span) => *span,
        }
    }

    pub fn is_copy_primitive(&self) -> bool {
        match self {
            TypeExpr::Unit(_) => true,
            TypeExpr::Named { name, args, .. } if args.is_empty() => matches!(
                name.as_str(),
                "bool"
                    | "char"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "usize"
                    | "f32"
                    | "f64"
            ),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    BitAndAssign,
    BitOrAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
}

impl AssignOp {
    pub(crate) fn binary(self) -> Option<BinaryOp> {
        Some(match self {
            Self::Assign => return None,
            Self::AddAssign => BinaryOp::Add,
            Self::SubAssign => BinaryOp::Sub,
            Self::MulAssign => BinaryOp::Mul,
            Self::DivAssign => BinaryOp::Div,
            Self::BitAndAssign => BinaryOp::BitAnd,
            Self::BitOrAssign => BinaryOp::BitOr,
            Self::BitXorAssign => BinaryOp::BitXor,
            Self::ShlAssign => BinaryOp::Shl,
            Self::ShrAssign => BinaryOp::Shr,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElseBranch {
    Block(Block),
    If(Box<Stmt>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    LetElse {
        pattern: Pattern,
        value: Expr,
        otherwise: Block,
        span: Span,
    },
    Let {
        name_span: Span,
        mutable: bool,
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    If {
        cond: Expr,
        then_block: Block,
        else_branch: Option<ElseBranch>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    Loop {
        body: Block,
        span: Span,
    },
    For {
        key_span: Option<Span>,
        var_span: Span,
        key: Option<String>,
        var: String,
        iter: Expr,
        body: Block,
        span: Span,
    },
    Match {
        expr: Expr,
        arms: Vec<MatchArm>,
        span: Span,
    },
    Assert {
        cond: Expr,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    Expr(Expr, Span),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: MatchBody,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchBody {
    Expr(Expr),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Wildcard(Span),
    Ident(String, Span),
    Int(String, Span),
    Bool(bool, Span),
    Str(String, Span),
    Char(char, Span),
    NonePat(Span),
    SomePat(Box<Pattern>, Span),
    OkPat(Box<Pattern>, Span),
    ErrPat(Box<Pattern>, Span),
    Variant {
        enum_name: String,
        variant: String,
        args: Vec<Pattern>,
        span: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinaryOp {
    /// These operands share their result's type, including its numeric width.
    pub(crate) fn propagates_width(self) -> bool {
        use BinaryOp::*;
        matches!(
            self,
            Add | Sub | Mul | Div | Mod | BitAnd | BitOr | BitXor | Shl | Shr
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgMode {
    Normal,
    Mut,
    Take,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallArg {
    pub mode: ArgMode,
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Literal(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LambdaParam {
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LambdaBody {
    Expr(Box<Expr>),
    Block(Block),
}

/// Stable within one parsed module, even across generic and test-body clones.
/// Unlike a source range this distinguishes nodes synthesized at the same token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub(crate) u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExprSite {
    pub id: ExprId,
    pub source: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Int(String, ExprSite),
    Float(String, ExprSite),
    Bool(bool, ExprSite),
    Char(char, ExprSite),
    Str(Vec<StrPart>, ExprSite),
    NoneLit(ExprSite),
    SomeExpr(Box<Expr>, ExprSite),
    OkExpr(Box<Expr>, ExprSite),
    ErrExpr(Box<Expr>, ExprSite),
    Ident(String, ExprSite),
    List(Vec<Expr>, ExprSite),
    StructLit {
        base: Option<Box<Expr>>,
        name: String,
        type_args: Vec<TypeExpr>,
        fields: Vec<(String, Expr, Span)>,
        span: ExprSite,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        span: ExprSite,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
        span: ExprSite,
    },
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        span: ExprSite,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
        span: ExprSite,
    },
    Member {
        object: Box<Expr>,
        field: String,
        span: ExprSite,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
        span: ExprSite,
    },
    Try(Box<Expr>, ExprSite),
    Chain(Box<Expr>, Box<Expr>, ExprSite),
    Fallback {
        input: Box<Expr>,
        default: Box<Expr>,
        span: ExprSite,
        /// First top-level pipe on the RHS, not one nested inside parentheses.
        rhs_pipe: Option<Span>,
    },
    MatchExpr {
        expr: Box<Expr>,
        arms: Vec<MatchArm>,
        span: ExprSite,
    },
    Lambda {
        params: Vec<LambdaParam>,
        body: LambdaBody,
        span: ExprSite,
    },
    TypeApp {
        expr: Box<Expr>,
        type_args: Vec<TypeExpr>,
        span: ExprSite,
    },
    Cast {
        expr: Box<Expr>,
        ty: TypeExpr,
        span: ExprSite,
    },
    UnitLit(ExprSite),
}

impl Expr {
    /// A member path denotes storage only when this name resolves to a local.
    /// In particular, a bare enum constructor also looks like a field access.
    pub(crate) fn place_root(&self) -> Option<&str> {
        match self {
            Self::Ident(name, _) => Some(name),
            Self::Member { object, .. } | Self::Index { object, .. } => object.place_root(),
            _ => None,
        }
    }

    /// An explicit constructor owner uses the type namespace even when a
    /// local value has the same spelling. Imports retain their source alias.
    pub(crate) fn type_path(&self) -> Option<String> {
        match self {
            Self::Ident(name, _) => Some(name.clone()),
            Self::Member { object, field, .. } => match object.as_ref() {
                Self::Ident(alias, _) => Some(format!("{alias}.{field}")),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn id(&self) -> ExprId {
        self.site().id
    }

    pub fn span(&self) -> Span {
        self.site().source
    }

    pub fn site(&self) -> ExprSite {
        match self {
            Expr::Int(_, s)
            | Expr::Float(_, s)
            | Expr::Bool(_, s)
            | Expr::Char(_, s)
            | Expr::Str(_, s)
            | Expr::NoneLit(s)
            | Expr::SomeExpr(_, s)
            | Expr::OkExpr(_, s)
            | Expr::ErrExpr(_, s)
            | Expr::Ident(_, s)
            | Expr::List(_, s)
            | Expr::StructLit { span: s, .. }
            | Expr::Unary { span: s, .. }
            | Expr::Binary { span: s, .. }
            | Expr::Range { span: s, .. }
            | Expr::Call { span: s, .. }
            | Expr::Member { span: s, .. }
            | Expr::Index { span: s, .. }
            | Expr::Try(_, s)
            | Expr::Chain(_, _, s)
            | Expr::Fallback { span: s, .. }
            | Expr::MatchExpr { span: s, .. }
            | Expr::Lambda { span: s, .. }
            | Expr::TypeApp { span: s, .. }
            | Expr::Cast { span: s, .. }
            | Expr::UnitLit(s) => *s,
        }
    }
}
