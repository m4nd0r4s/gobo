/// Every token and node kind of the lossless tree.
macro_rules! kinds {
    ($($k:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u16)]
        pub enum SyntaxKind { $($k),* }
        const ALL: &[SyntaxKind] = &[$(SyntaxKind::$k),*];
    };
}

kinds!(
    Whitespace,
    Newline,
    Comment,
    Ident,
    IntLit,
    FloatLit,
    FnKw,
    LetKw,
    VarKw,
    IfKw,
    ElseKw,
    WhileKw,
    ReturnKw,
    StructKw,
    TrueKw,
    FalseKw,
    AsKw,
    AndKw,
    OrKw,
    NotKw,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Dot,
    Arrow,
    Eq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    Question,
    QuestionQuestion,
    QuestionEq,
    DotDot,
    DotDotEq,
    FatArrow,
    ColonColon,
    Pipe,
    PipePipe,
    StringLit,
    StrBegin,
    StrMid,
    StrEnd,
    FmtSpec,
    ColorLit,
    ForKw,
    InKw,
    ExportKw,
    DataKw,
    ValidateKw,
    EnumKw,
    MatchKw,
    TraitKw,
    ImplKw,
    UseKw,
    LoopKw,
    BreakKw,
    ContinueKw,
    At,
    ErrorToken,
    Eof,
    Root,
    FnDef,
    StructDef,
    FieldDef,
    ParamList,
    Param,
    TypeRef,
    ListType,
    RetType,
    Block,
    LetStmt,
    ExprStmt,
    ParenExpr,
    LiteralExpr,
    PathExpr,
    UnaryExpr,
    BinExpr,
    AssignExpr,
    CallExpr,
    ArgList,
    Arg,
    FieldExpr,
    IndexExpr,
    CastExpr,
    IfExpr,
    ElseBranch,
    WhileExpr,
    ReturnExpr,
    StructLit,
    StructLitField,
    ListExpr,
    OptionType,
    InterpExpr,
    LetCond,
    ForExpr,
    RangeExpr,
    DataDef,
    ValidateDef,
    Attr,
    DefaultValue,
    EnumDef,
    ModuleDecl,
    VariantDef,
    TraitDef,
    ImplDef,
    UseDecl,
    TestDef,
    GenericParams,
    GenericParam,
    MatchExpr,
    MatchArm,
    TupleExpr,
    MapExpr,
    UnitExpr,
    TryExpr,
    ClosureExpr,
    ClosureParam,
    TupleType,
    FnType,
    PatWild,
    PatBind,
    PatLit,
    PatRange,
    PatVariant,
    PatPath,
    PatStruct,
    PatField,
    PatTuple,
    PatOr,
    MatchGuard,
    LoopExpr,
    BreakExpr,
    ContinueExpr,
    BehaviourDef,
    EcsTypeDef,
    SystemDef,
    HookDef,
    RequiresClause,
    QueryExpr,
    QueryFilter,
    RemovedExpr,
    CoroMark,
    ConcurrentExpr,
    WaitUntilExpr,
    AccessExpr,
    ErrorNode,
);

impl SyntaxKind {
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::Whitespace | SyntaxKind::Newline | SyntaxKind::Comment
        )
    }
    pub fn is_keyword(self) -> bool {
        (SyntaxKind::FnKw as u16..=SyntaxKind::NotKw as u16).contains(&(self as u16))
            || matches!(
                self,
                SyntaxKind::ForKw
                    | SyntaxKind::InKw
                    | SyntaxKind::ExportKw
                    | SyntaxKind::DataKw
                    | SyntaxKind::ValidateKw
                    | SyntaxKind::EnumKw
                    | SyntaxKind::MatchKw
                    | SyntaxKind::TraitKw
                    | SyntaxKind::ImplKw
                    | SyntaxKind::UseKw
                    | SyntaxKind::LoopKw
                    | SyntaxKind::BreakKw
                    | SyntaxKind::ContinueKw
            )
    }
    pub fn is_token(self) -> bool {
        (self as u16) < (SyntaxKind::Root as u16)
    }
    pub fn from_u16(v: u16) -> SyntaxKind {
        assert!(v <= SyntaxKind::ErrorNode as u16);
        // SAFETY-free conversion: kinds are dense; a table keeps the crate `forbid(unsafe_code)`.
        ALL[v as usize]
    }
}
