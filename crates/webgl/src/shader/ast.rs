use super::super::essl::diagnostics::Loc;
use super::types::Precision;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Qualifier {
    None,
    Const,
    Attribute,
    Uniform,
    Varying,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ParamQual {
    In,
    Out,
    InOut,
}

#[derive(Clone, Debug)]
pub(super) struct TypeSpec {
    pub loc: Loc,
    pub precision: Option<Precision>,
    pub kind: TypeSpecKind,
}

#[derive(Clone, Debug)]
pub(super) enum TypeSpecKind {
    Named(String),
    StructDef(StructDecl),
}

#[derive(Clone, Debug)]
pub(super) struct StructDecl {
    pub name: Option<(String, Loc)>,
    pub fields: Vec<StructFieldDecl>,
}

#[derive(Clone, Debug)]
pub(super) struct StructFieldDecl {
    pub ty: TypeSpec,
    pub declarators: Vec<FieldDeclarator>,
}

#[derive(Clone, Debug)]
pub(super) struct FieldDeclarator {
    pub name: String,
    pub loc: Loc,
    pub array_size: Option<(Expr, Loc)>,
}

#[derive(Clone, Debug)]
pub(super) struct Declarator {
    pub name: String,
    pub loc: Loc,
    pub array_size: Option<(Expr, Loc)>,
    pub init: Option<(Expr, Loc)>,
}

#[derive(Clone, Debug)]
pub(super) struct VarDecl {
    pub invariant: bool,
    pub qualifier: Qualifier,
    pub qual_loc: Loc,
    pub ty: TypeSpec,
    pub declarators: Vec<Declarator>,
}

#[derive(Clone, Debug)]
pub(super) struct ParamDecl {
    pub is_const: bool,
    pub qual: ParamQual,
    pub qual_loc: Loc,
    pub ty: TypeSpec,
    pub name: Option<(String, Loc)>,
    pub array_size: Option<(Expr, Loc)>,
}

#[derive(Clone, Debug)]
pub(super) struct FuncDecl {
    pub ret_ty: TypeSpec,
    pub name: String,
    pub name_loc: Loc,
    pub params: Vec<ParamDecl>,
    pub body: Option<Vec<Stmt>>,
}

#[derive(Clone, Debug)]
pub(super) enum TopItem {
    Precision { prec: Precision, ty_name: String, ty_loc: Loc },
    Invariant { loc: Loc, name: String, name_loc: Loc },
    Var(VarDecl),
    Func(FuncDecl),
}

#[derive(Clone, Debug)]
pub(super) enum Stmt {
    Empty,
    Block(Vec<Stmt>),
    Precision { prec: Precision, ty_name: String, ty_loc: Loc },
    Var(VarDecl),
    Expr(Expr),
    If {
        cond: Expr,
        close_loc: Loc,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
    },
    For {
        loc: Loc,
        init: Option<Box<ForInit>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
    },
    While {
        loc: Loc,
        cond: Expr,
    },
    DoWhile {
        loc: Loc,
    },
    Return {
        loc: Loc,
        value: Option<Expr>,
    },
    Break(Loc),
    Continue(Loc),
    Discard(Loc),
}

#[derive(Clone, Debug)]
pub(super) enum ForInit {
    Decl(VarDecl),
    Expr,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum UnaryOp {
    Neg,
    Pos,
    Not,
    BitNot,
    PreInc,
    PreDec,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BinaryOp {
    Add, Sub, Mul, Div, Mod,
    BitAnd, BitOr, BitXor, Shl, Shr,
    Lt, Le, Gt, Ge, Eq, Ne,
    And, Or, Xor,
}

impl BinaryOp {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Add => "+", Self::Sub => "-", Self::Mul => "*", Self::Div => "/", Self::Mod => "%",
            Self::BitAnd => "&", Self::BitOr => "|", Self::BitXor => "^", Self::Shl => "<<", Self::Shr => ">>",
            Self::Lt => "<", Self::Le => "<=", Self::Gt => ">", Self::Ge => ">=",
            Self::Eq => "==", Self::Ne => "!=",
            Self::And => "&&", Self::Or => "||", Self::Xor => "^^",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AssignOp {
    Assign,
    Add, Sub, Mul, Div, Mod,
    Shl, Shr, BitAnd, BitOr, BitXor,
}

impl AssignOp {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Assign => "=",
            Self::Add => "+=",
            Self::Sub => "-=",
            Self::Mul => "*=",
            Self::Div => "/=",
            Self::Mod => "%=",
            Self::Shl => "<<=",
            Self::Shr => ">>=",
            Self::BitAnd => "&=",
            Self::BitOr => "|=",
            Self::BitXor => "^=",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Expr {
    pub loc: Loc,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub(super) enum ExprKind {
    BoolLit(bool),
    IntLit(String),
    FloatLit(String),
    Ident(String),
    Unary { op: UnaryOp, op_loc: Loc, expr: Box<Expr> },
    PostIncDec { inc: bool, op_loc: Loc, expr: Box<Expr> },
    Binary { op: BinaryOp, op_loc: Loc, lhs: Box<Expr>, rhs: Box<Expr> },
    Assign { op: AssignOp, op_loc: Loc, lhs: Box<Expr>, rhs: Box<Expr> },
    Ternary { cond: Box<Expr>, q_loc: Loc, yes: Box<Expr>, no: Box<Expr> },
    Comma(Box<Expr>, Box<Expr>),
    Call { name: String, name_loc: Loc, args: Vec<Expr> },
    ArrayCtor { ty_name: String, size: Box<Expr>, size_loc: Loc, args: Vec<Expr> },
    Index { base: Box<Expr>, bracket_loc: Loc, index: Box<Expr> },
    Field { base: Box<Expr>, field: String, field_loc: Loc },
}
