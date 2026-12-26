use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
pub use ton618_core::{ExprId, StmtId, SymbolId};
use ton618_core::{SigTable, SourceMark};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Quad,
    QVec(usize),
    Bool,
    Text,
    Bytes,
    Sequence(SequenceType),
    Map(MapType),
    Closure(ClosureType),
    I32,
    U32,
    /// SEP-W4: the additional fixed-width integer families (rev32).
    Int(IntKind),
    Fx,
    F64,
    Measured(Box<Type>, SymbolId),
    RangeI32,
    Tuple(Vec<Type>),
    Option(Box<Type>),
    Result(Box<Type>, Box<Type>),
    Record(SymbolId),
    Adt(SymbolId),
    Unit,
    /// Type variable introduced by a generic parameter list.
    ///
    /// A template body sees the parameter as opaque. Executable instances
    /// substitute an admitted concrete type before lowering.
    TypeVar(SymbolId),
}

impl Type {
    pub fn erase_units(&self) -> Type {
        match self {
            Type::Measured(base, _) => base.erase_units(),
            Type::Tuple(items) => Type::Tuple(items.iter().map(Type::erase_units).collect()),
            Type::Sequence(sequence) => Type::Sequence(SequenceType {
                family: sequence.family,
                item: Box::new(sequence.item.erase_units()),
            }),
            Type::Map(map) => Type::Map(MapType {
                key: Box::new(map.key.erase_units()),
                val: Box::new(map.val.erase_units()),
            }),
            Type::Closure(closure) => Type::Closure(ClosureType {
                family: closure.family,
                capture: closure.capture,
                param: Box::new(closure.param.erase_units()),
                ret: Box::new(closure.ret.erase_units()),
            }),
            Type::Option(item) => Type::Option(Box::new(item.erase_units())),
            Type::Result(ok_ty, err_ty) => Type::Result(
                Box::new(ok_ty.erase_units()),
                Box::new(err_ty.erase_units()),
            ),
            // TypeVar is an owner-layer marker. Unit erasure is identity
            // since monomorphisation has not yet substituted the variable.
            Type::TypeVar(_) => self.clone(),
            _ => self.clone(),
        }
    }

    pub fn measured_parts(&self) -> Option<(&Type, SymbolId)> {
        match self {
            Type::Measured(base, unit) => Some((base.as_ref(), *unit)),
            _ => None,
        }
    }

    pub fn is_core_numeric_scalar(&self) -> bool {
        matches!(self, Type::I32 | Type::U32 | Type::Fx | Type::F64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuadVal {
    N,
    F,
    T,
    S,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Pos,
    Neg,
    /// SEP-W2: `~x` on i32/u32.
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    AndAnd,
    OrOr,
    Implies,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    /// SEP-W2 integer bit operations on same-family i32/u32 operands.
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumericLiteral {
    I32(i32),
    U32(u32),
    /// SEP-W4: suffixed literal (`7i64`); the magnitude is range-checked by
    /// the checker so `-128i8` is admitted.
    Int(IntKind, i128),
    /// SEP-W4: unsuffixed literal outside the i32 range; it needs an expected
    /// integer type.
    Unsuffixed(i128),
    F64(f64),
    Fx(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextLiteralFamily {
    DoubleQuotedUtf8,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextLiteral {
    pub family: TextLiteralFamily,
    pub spelling: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SequenceCollectionFamily {
    OrderedSequence,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SequenceType {
    pub family: SequenceCollectionFamily,
    pub item: Box<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MapType {
    pub key: Box<Type>,
    pub val: Box<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SequenceLiteral {
    pub family: SequenceCollectionFamily,
    pub items: Vec<ExprId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SequenceIndexExpr {
    pub base: ExprId,
    pub index: ExprId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClosureValueFamily {
    UnaryDirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClosureCapturePolicy {
    Immutable,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClosureType {
    pub family: ClosureValueFamily,
    pub capture: ClosureCapturePolicy,
    pub param: Box<Type>,
    pub ret: Box<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClosureLiteral {
    pub family: ClosureValueFamily,
    pub capture: ClosureCapturePolicy,
    pub param: SymbolId,
    pub param_ty: Option<Type>,
    pub ret_ty: Option<Type>,
    pub captures: Vec<SymbolId>,
    pub body: ExprId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallArg {
    pub name: Option<SymbolId>,
    pub value: ExprId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordInitField {
    pub name: SymbolId,
    pub value: ExprId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordLiteralExpr {
    pub name: SymbolId,
    pub fields: Vec<RecordInitField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordFieldExpr {
    pub base: ExprId,
    pub field: SymbolId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordUpdateExpr {
    pub base: ExprId,
    pub fields: Vec<RecordInitField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdtCtorExpr {
    pub adt_name: SymbolId,
    pub variant_name: SymbolId,
    pub payload: Vec<ExprId>,
}

/// M9.5 Wave A: capture mode for pattern bindings.
///
/// Default is `Move`. `Borrow` is spelled `ref x` in source.
/// Mutable borrow, partial move, lifetime inference, and reborrow are deferred.
#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum CaptureMode {
    Move,
    Borrow,
}

// ──────────────────────────────────────────────────────────────
// M9.5 Wave C: pattern path tracking, binding plans, scrutinee state
// ──────────────────────────────────────────────────────────────

/// One step in the address of a sub-value accessed by a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PatternPathElem {
    TupleIndex(usize),
    Variant(SymbolId),
    VariantField(usize),
    RecordField(SymbolId),
}

/// Canonical address of a sub-value within the scrutinee.
///
/// `PatternPath::root()` refers to the scrutinee itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PatternPath {
    pub elems: Vec<PatternPathElem>,
}

impl PatternPath {
    pub fn root() -> Self {
        Self { elems: Vec::new() }
    }
    pub fn tuple_index(&self, idx: usize) -> Self {
        let mut e = self.elems.clone();
        e.push(PatternPathElem::TupleIndex(idx));
        Self { elems: e }
    }
    pub fn variant(&self, name: SymbolId) -> Self {
        let mut e = self.elems.clone();
        e.push(PatternPathElem::Variant(name));
        Self { elems: e }
    }
    pub fn variant_field(&self, idx: usize) -> Self {
        let mut e = self.elems.clone();
        e.push(PatternPathElem::VariantField(idx));
        Self { elems: e }
    }
    pub fn record_field(&self, name: SymbolId) -> Self {
        let mut e = self.elems.clone();
        e.push(PatternPathElem::RecordField(name));
        Self { elems: e }
    }
    /// SSF-08 Lane 1 (#1663): compose a base path (e.g. the path from a
    /// scrutinee's own root to a projected field/index used as the
    /// scrutinee expression) with a suffix path (e.g. a `BindingPlanItem`'s
    /// path, relative to the scrutinee's own value) into the actual
    /// ownership path affected by a pattern capture. `root.field` (base)
    /// plus `.0` (suffix) yields `root.field.0`.
    pub fn extend(&self, suffix: &PatternPath) -> Self {
        let mut e = self.elems.clone();
        e.extend(suffix.elems.iter().cloned());
        Self { elems: e }
    }
}

/// A single binding produced by a pattern, with its sub-value address.
#[derive(Debug, Clone)]
pub struct BindingPlanItem {
    pub name: SymbolId,
    pub capture: CaptureMode,
    pub path: PatternPath,
    pub ty: Type,
}

/// The complete set of bindings a pattern produces from a scrutinee.
///
/// NOTE (M9.5 Wave A/B): CaptureMode is populated but not yet enforced in
/// typecheck beyond conflict detection. Full move/borrow semantics arrive in
/// Wave C.
#[derive(Debug, Clone, Default)]
pub struct BindingPlan {
    pub items: Vec<BindingPlanItem>,
}

impl BindingPlan {
    pub fn push(&mut self, item: BindingPlanItem) {
        self.items.push(item);
    }
}

/// Whether the same path is accessed as moved or borrowed (conflict detection).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessKind {
    Borrow,
    Move,
}

/// Whether a scrutinee value is available after a match/if-let.
///
/// Consumed if any binding in the plan used `Move`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrutineeUse {
    Preserved,
    Consumed,
}

// ──────────────────────────────────────────────────────────────
// M9.7: per-path availability state for partial move
// ──────────────────────────────────────────────────────────────

/// Availability of a single path within a bound variable.
///
/// Used for partial-move tracking: moving `x.0` marks `root.0` as `Moved`
/// without invalidating `root.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAvailability {
    Available,
    Borrowed,
    Moved,
}

/// Per-variable path availability table.
///
/// Stores the set of `(PatternPath, PathAvailability)` entries recorded
/// by pattern-binding operations.  An empty table means the variable is
/// fully available.
#[derive(Debug, Clone, Default)]
pub struct ValuePathState {
    pub paths: Vec<(PatternPath, PathAvailability)>,
}

/// Availability of a local variable in scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueAvailability {
    Available,
    Consumed,
}

/// SEP-W6-02 added `Pattern`: an exhaustive `match` in a downstream crate
/// needs an arm for it.
#[derive(Debug, Clone, PartialEq)]
pub enum AdtPatternItem {
    /// M9.5 Wave A: binding now carries explicit capture mode (default `Move`).
    Bind {
        name: SymbolId,
        capture: CaptureMode,
    },
    Discard,
    /// SEP-W6-02 (Foundation Source 1.3 candidate): a nested sub-pattern in
    /// a payload slot -- an enum, tuple or record pattern, a literal, an
    /// integer range or an or-pattern (`Option::Some(Option::Some(x))`,
    /// `Option::Some(1 | 2)`). A plain name, `ref name` or `_` in a payload
    /// slot stays `Bind`/`Discard`, exactly as before W6-02.
    Pattern(Box<MatchPattern>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdtMatchPattern {
    pub adt_name: SymbolId,
    pub variant_name: SymbolId,
    pub items: Vec<AdtPatternItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordPatternItem {
    pub field: SymbolId,
    pub target: RecordPatternTarget,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordPatternTarget {
    Bind {
        name: SymbolId,
        capture: CaptureMode,
    },
    Discard,
    QuadLiteral(QuadVal),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    QuadLiteral(QuadVal),
    BoolLiteral(bool),
    TextLiteral(TextLiteral),
    SequenceLiteral(SequenceLiteral),
    NumericLiteral(NumericLiteral),
    Range(RangeExpr),
    Tuple(Vec<ExprId>),
    RecordLiteral(RecordLiteralExpr),
    RecordField(RecordFieldExpr),
    SequenceIndex(SequenceIndexExpr),
    Closure(ClosureLiteral),
    RecordUpdate(RecordUpdateExpr),
    AdtCtor(AdtCtorExpr),
    Var(SymbolId),
    Call(SymbolId, Vec<CallArg>),
    Unary(UnaryOp, ExprId),
    Binary(ExprId, BinaryOp, ExprId),
    Block(BlockExpr),
    If(IfExpr),
    /// M9.4 Wave 1: `if let Pattern = expr { ... } else { ... }` binding guard desugaring.
    ///
    /// Admitted at the owner layer. Parser and typecheck admission in Wave 2/3.
    IfLet(IfLetExpr),
    Match(MatchExpr),
    Loop(LoopExpr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Const {
        name: SymbolId,
        ty: Option<Type>,
        value: ExprId,
    },
    Let {
        name: SymbolId,
        is_mut: bool,
        ty: Option<Type>,
        value: ExprId,
    },
    LetTuple {
        items: Vec<TuplePatternItem>,
        ty: Option<Type>,
        value: ExprId,
    },
    LetRecord {
        record_name: SymbolId,
        items: Vec<RecordPatternItem>,
        value: ExprId,
    },
    LetElseRecord {
        record_name: SymbolId,
        items: Vec<RecordPatternItem>,
        value: ExprId,
        else_return: Option<ExprId>,
    },
    LetElseTuple {
        items: Vec<TuplePatternItem>,
        ty: Option<Type>,
        value: ExprId,
        else_return: Option<ExprId>,
    },
    /// SEP-W6-02 (Foundation Source 1.3 candidate): refutable enum let-else,
    /// `let Option::Some(v) = o else return r;`. `pattern` is an enum
    /// pattern (it may contain nested sub-patterns); its bindings enter the
    /// enclosing scope when it matches, otherwise the `else return` runs.
    /// An exhaustive `match` on `Stmt` in a downstream crate needs an arm
    /// for this variant.
    LetElsePattern {
        pattern: MatchPattern,
        value: ExprId,
        else_return: Option<ExprId>,
    },
    Discard {
        ty: Option<Type>,
        value: ExprId,
    },
    Assign {
        name: SymbolId,
        value: ExprId,
    },
    AssignTuple {
        items: Vec<Option<SymbolId>>,
        value: ExprId,
    },
    /// M9.3 Wave 1: owner-layer iterable loop surface.
    ///
    /// This records the future `for x in collection` contract without making
    /// general iterable loops executable yet. Existing `RangeI32` loops remain
    /// runnable through explicit typecheck/lowering compatibility handling.
    ForEach {
        name: SymbolId,
        iterable: ExprId,
        body: Vec<StmtId>,
        desugaring: IterableLoopDesugaring,
    },
    ForRange {
        name: SymbolId,
        range: ExprId,
        body: Vec<StmtId>,
    },
    While {
        condition: ExprId,
        body: Vec<StmtId>,
    },
    Loop {
        body: Vec<StmtId>,
    },
    Guard {
        condition: ExprId,
        else_return: Option<ExprId>,
    },
    If {
        condition: ExprId,
        then_block: Vec<StmtId>,
        else_block: Vec<StmtId>,
    },
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
        /// `None` means the source had no `_` default arm at all. `Some(body)`
        /// means the source had an explicit `_ => { ... }` arm, independently
        /// of whether `body` is empty -- an empty wildcard body (`_ => {}`)
        /// is `Some(Vec::new())`, never conflated with `None` (FA-02-007 /
        /// #1639). Mirrors `MatchExpr::default: Option<BlockExpr>` above.
        default: Option<Vec<StmtId>>,
    },
    Break(Option<ExprId>),
    Continue,
    Return(Option<ExprId>),
    Expr(ExprId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockExpr {
    pub statements: Vec<StmtId>,
    pub tail: ExprId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IfExpr {
    pub condition: ExprId,
    pub then_block: BlockExpr,
    pub else_block: BlockExpr,
}

/// M9.4 Wave 1: `if let Pattern = value { then } else { otherwise }` form.
///
/// Binds names from `pattern` into `then_block` only. The `else_block` sees
/// the pre-binding scope. Parser and typecheck admission in Wave 2/3.
#[derive(Debug, Clone, PartialEq)]
pub struct IfLetExpr {
    pub pattern: MatchPattern,
    pub value: ExprId,
    pub then_block: BlockExpr,
    pub else_block: BlockExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchExpr {
    pub scrutinee: ExprId,
    pub arms: Vec<MatchExprArm>,
    pub default: Option<BlockExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchExprArm {
    pub pat: MatchPattern,
    pub guard: Option<ExprId>,
    pub block: BlockExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoopExpr {
    pub body: Vec<StmtId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RangeExpr {
    pub start: ExprId,
    pub end: ExprId,
    pub inclusive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TuplePatternItem {
    /// M9.5 Wave A: binding now carries explicit capture mode (default `Move`).
    Bind {
        name: SymbolId,
        capture: CaptureMode,
    },
    Discard,
    QuadLiteral(QuadVal),
    /// M9.4 Wave 1: nested tuple destructuring — `(a, (b, c))` beyond one level.
    Nested(Vec<TuplePatternItem>),
}

/// An integer range used as a match pattern, e.g. `1..=5 =>` or `0..10 =>`.
///
/// M9.4 Wave 1 owner layer. Parser and typecheck admission in Wave 2/3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntRangePattern {
    pub start: i64,
    pub end: i64,
    pub inclusive: bool,
}

/// SEP-W6-02 added `Tuple`, `Record` and `Bind`: an exhaustive `match` in a
/// downstream crate needs arms for them.
#[derive(Debug, Clone, PartialEq)]
pub enum MatchPattern {
    Quad(QuadVal),
    Adt(AdtMatchPattern),
    /// M9.4 Wave 1: `_` wildcard in match arms.
    Wildcard,
    /// M9.4 Wave 1: or-pattern — `Variant::A | Variant::B =>`.
    /// At least two alternatives; alternatives are matched left-to-right.
    Or(Vec<MatchPattern>),
    /// M9.4 Wave 1: integer range pattern — `1..=5 =>` or `0..10 =>`.
    IntRange(IntRangePattern),
    /// SEP-W6-02: tuple pattern such as `(p, q)` -- at the top of an arm whose
    /// scrutinee is a tuple, or nested inside another pattern.
    Tuple(Vec<MatchPattern>),
    /// SEP-W6-02: record pattern `Point { x, y: 0 }`, admitted only nested
    /// inside another pattern (record scrutinees stay out of scope). Fields
    /// not listed are not inspected.
    Record(RecordMatchPattern),
    /// SEP-W6-02: a name binding (`x` or `ref x`) in a nested position
    /// (a tuple item or a record field). Never produced at the top of an arm.
    Bind {
        name: SymbolId,
        capture: CaptureMode,
    },
}

/// SEP-W6-02: a record pattern nested inside a match pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordMatchPattern {
    pub record_name: SymbolId,
    pub fields: Vec<(SymbolId, MatchPattern)>,
}

impl MatchPattern {
    /// SEP-W6-02: `true` if this pattern uses a form admitted by W6-02 --
    /// a nested sub-pattern in a payload slot, a tuple or record pattern,
    /// or a nested binding -- anywhere inside it. Patterns accepted before
    /// W6-02 return `false`, so their checking and lowering stay on the
    /// pre-W6-02 paths.
    pub fn is_nested_form(&self) -> bool {
        match self {
            MatchPattern::Quad(_) | MatchPattern::Wildcard | MatchPattern::IntRange(_) => false,
            MatchPattern::Adt(adt) => adt
                .items
                .iter()
                .any(|item| matches!(item, AdtPatternItem::Pattern(_))),
            MatchPattern::Or(alts) => alts.iter().any(MatchPattern::is_nested_form),
            MatchPattern::Tuple(_) | MatchPattern::Record(_) | MatchPattern::Bind { .. } => true,
        }
    }

    /// SEP-W6-02: how many or-free alternatives this pattern expands into
    /// when every or-pattern, at any depth, is expanded (saturating).
    pub fn or_free_alternative_count(&self) -> usize {
        fn product<'a>(items: impl Iterator<Item = &'a MatchPattern>) -> usize {
            items.fold(1usize, |acc, item| {
                acc.saturating_mul(item.or_free_alternative_count())
            })
        }
        match self {
            MatchPattern::Quad(_)
            | MatchPattern::Wildcard
            | MatchPattern::IntRange(_)
            | MatchPattern::Bind { .. } => 1,
            MatchPattern::Or(alts) => alts.iter().fold(0usize, |acc, alt| {
                acc.saturating_add(alt.or_free_alternative_count())
            }),
            MatchPattern::Tuple(items) => product(items.iter()),
            MatchPattern::Record(record) => product(record.fields.iter().map(|(_, sub)| sub)),
            MatchPattern::Adt(adt) => product(adt.items.iter().filter_map(|item| match item {
                AdtPatternItem::Pattern(sub) => Some(sub.as_ref()),
                _ => None,
            })),
        }
    }

    /// SEP-W6-02: the names this pattern binds, in source order. For an
    /// or-pattern, the first alternative's names (the checker requires
    /// every alternative to bind the same set).
    pub fn binding_names(&self) -> Vec<SymbolId> {
        let mut out = Vec::new();
        self.collect_binding_names(&mut out);
        out
    }

    fn collect_binding_names(&self, out: &mut Vec<SymbolId>) {
        match self {
            MatchPattern::Quad(_) | MatchPattern::Wildcard | MatchPattern::IntRange(_) => {}
            MatchPattern::Adt(adt) => {
                for item in &adt.items {
                    match item {
                        AdtPatternItem::Bind { name, .. } => out.push(*name),
                        AdtPatternItem::Discard => {}
                        AdtPatternItem::Pattern(sub) => sub.collect_binding_names(out),
                    }
                }
            }
            MatchPattern::Or(alts) => {
                if let Some(first) = alts.first() {
                    first.collect_binding_names(out);
                }
            }
            MatchPattern::Tuple(items) => {
                for item in items {
                    item.collect_binding_names(out);
                }
            }
            MatchPattern::Record(record) => {
                for (_, sub) in &record.fields {
                    sub.collect_binding_names(out);
                }
            }
            MatchPattern::Bind { name, .. } => out.push(*name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pat: MatchPattern,
    pub guard: Option<ExprId>,
    pub block: Vec<StmtId>,
}

/// M9.3 Wave 1: canonical owner-layer desugaring anchor for iterable loops.
///
/// Wave 1 records only the stdlib trait contract name. Type admission and
/// executable lowering remain deferred to later iterable waves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IterableLoopDesugaring {
    pub trait_name: SymbolId,
}

/// A named behavior bound on a type parameter.
///
/// Represents the `T: TraitName` constraint in a `<T: TraitName>` parameter
/// list. Admitted at the owner layer (Wave 1). Bound checking at call sites
/// and impl resolution are deferred to Wave 3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitBound {
    /// The type parameter that carries the bound.
    pub param: SymbolId,
    /// The named trait the parameter must implement.
    pub bound: SymbolId,
}

/// A method signature declared inside a `trait` definition body.
///
/// No default method bodies in first wave — each method is an abstract
/// signature only. Admitted at the owner layer (Wave 1). Parser admission
/// is deferred to Wave 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitMethodSig {
    pub name: SymbolId,
    pub params: Vec<(SymbolId, Type)>,
    pub ret: Type,
}

/// A named behavior contract declared with the `trait` keyword.
///
/// First-wave shape: named trait with a list of abstract method signatures.
/// No default bodies, no associated types, no higher-ranked bounds.
///
/// Admitted at the owner layer (Wave 1); parsed (Wave 2). SEP-W2: static
/// dispatch `method(receiver, ..)` via `resolve_trait_method` (concrete
/// receivers) and bounded type parameters (monomorphized).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitDecl {
    pub name: SymbolId,
    /// Generic type parameters on the trait itself (`trait Foo<T>`).
    /// Empty in first-wave canonical form.
    pub type_params: Vec<SymbolId>,
    pub methods: Vec<TraitMethodSig>,
}

/// An explicit named impl block binding a concrete type to a trait.
///
/// First-wave shape: one impl per (trait, type) pair; type_params on impl
/// blocks are empty in first-wave canonical form.
///
/// Admitted at the owner layer (Wave 1); parsed (Wave 2). SEP-W2: static
/// dispatch `method(receiver, ..)` via `resolve_trait_method` (concrete
/// receivers) and bounded type parameters (monomorphized).
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    /// The trait being implemented.
    pub trait_name: SymbolId,
    /// The concrete nominal type that implements the trait.
    pub for_type: SymbolId,
    /// Type parameters on the impl block.
    /// Empty in first-wave canonical form.
    pub type_params: Vec<SymbolId>,
    /// Concrete method implementations. Each method must match a signature in
    /// the corresponding `TraitDecl`.
    pub methods: Vec<Function>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: SymbolId,
    /// Generic type parameter names declared on this function.
    ///
    /// The whole-program compiler instantiates admitted top-level templates
    /// at checked concrete calls.
    pub type_params: Vec<SymbolId>,
    /// Trait bounds on the type parameters: `<T: TraitName>` constraints.
    ///
    /// Admitted at the owner layer (Wave 1). Bound checking at call sites
    /// and impl resolution are deferred to Wave 3.
    pub trait_bounds: Vec<TraitBound>,
    pub params: Vec<(SymbolId, Type)>,
    pub param_defaults: Vec<Option<ExprId>>,
    pub requires: Vec<ExprId>,
    pub ensures: Vec<ExprId>,
    pub invariants: Vec<ExprId>,
    pub ret: Type,
    pub body: Vec<StmtId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordField {
    pub name: SymbolId,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordDecl {
    pub name: SymbolId,
    /// Generic type parameter names declared on this record.
    ///
    /// Admitted at the owner layer (Wave 1). Executable use is deferred to
    /// Wave 2 (monomorphisation pass).
    pub type_params: Vec<SymbolId>,
    pub fields: Vec<RecordField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdtVariant {
    pub name: SymbolId,
    pub payload: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdtDecl {
    pub name: SymbolId,
    /// Generic type parameter names declared on this ADT.
    ///
    /// Admitted at the owner layer (Wave 1). Executable use is deferred to
    /// Wave 2 (monomorphisation pass).
    pub type_params: Vec<SymbolId>,
    pub variants: Vec<AdtVariant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaField {
    pub name: SymbolId,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaVariant {
    pub name: SymbolId,
    pub fields: Vec<SchemaField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaRole {
    Config,
    Api,
    Wire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaVersion {
    pub value: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaShape {
    Record(Vec<SchemaField>),
    TaggedUnion(Vec<SchemaVariant>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaDecl {
    pub name: SymbolId,
    pub role: Option<SchemaRole>,
    pub version: Option<SchemaVersion>,
    pub shape: SchemaShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationFieldPlan {
    pub name: SymbolId,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationVariantPlan {
    pub name: SymbolId,
    pub fields: Vec<ValidationFieldPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationCheck {
    RequiredField {
        field: SymbolId,
    },
    FieldType {
        field: SymbolId,
        ty: Type,
    },
    TaggedUnionBranch {
        variant: SymbolId,
    },
    TaggedUnionBranchRequiredField {
        variant: SymbolId,
        field: SymbolId,
    },
    TaggedUnionBranchFieldType {
        variant: SymbolId,
        field: SymbolId,
        ty: Type,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationShapePlan {
    Record(Vec<ValidationFieldPlan>),
    TaggedUnion(Vec<ValidationVariantPlan>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationPlan {
    pub schema_name: SymbolId,
    pub role: Option<SchemaRole>,
    pub shape: ValidationShapePlan,
    pub checks: Vec<ValidationCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableImportSelectItem {
    pub name: SymbolId,
    pub alias: Option<SymbolId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableImport {
    pub spec: String,
    pub alias: Option<SymbolId>,
    pub reexport: bool,
    pub select_items: Vec<ExecutableImportSelectItem>,
    pub wildcard: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub arena: AstArena,
    pub imports: Vec<ExecutableImport>,
    pub adts: Vec<AdtDecl>,
    pub records: Vec<RecordDecl>,
    pub schemas: Vec<SchemaDecl>,
    pub functions: Vec<Function>,
    /// Trait definitions admitted by the parser (Wave 2+).
    pub traits: Vec<TraitDecl>,
    /// Impl blocks admitted by the parser (Wave 2+).
    pub impls: Vec<ImplDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontendErrorKind {
    Syntax,
    PolicyViolation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendError {
    pub pos: usize,
    pub message: String,
    /// SSF-09 C1A: structured producer detail, attached only by a producer
    /// that knows each underlying error's own code, bare message and anchor
    /// offset: the Logos parser (whose `message` is a legacy pre-rendered
    /// presentation block) and, since S2043 CP02, the RustLike type checker
    /// for anchored failures (whose `message` is already bare). `None` means
    /// `message` itself is the frontend's bare diagnostic text.
    pub detail: Option<FrontendErrorDetail>,
}

/// One underlying grammar error of a [`FrontendError`], in producer order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendErrorItem {
    pub code: &'static str,
    pub message: String,
    pub pos: usize,
}

/// The structured errors behind one [`FrontendError`]; more than one when
/// the parser recovered past several malformed declarations.
/// SEP-W5S / RO-09-6: a unit of measure as base-unit exponents (canonical:
/// sorted by name, no zero exponents; empty = dimensionless).
pub type UnitExponents = BTreeMap<String, i32>;

/// Parses a unit expression: `m`, `m/s`, `kg*m/s^2`, `1/s`, `s^-1`.
/// Factors are joined by `*` or `/` (a `/` divides by the next factor
/// only, so `m/s/s` = `m/s^2`); `^k` is an integer exponent.
pub fn parse_unit(text: &str) -> Result<UnitExponents, String> {
    let mut out = UnitExponents::new();
    let (mut rest, mut sign, mut first) = (text, 1i32, true);
    loop {
        let end = rest.find(['*', '/']).unwrap_or(rest.len());
        let factor = &rest[..end];
        let (name, exp) = match factor.split_once('^') {
            Some((n, e)) => (
                n,
                e.parse::<i32>()
                    .map_err(|_| format!("malformed exponent in unit '{text}'"))?,
            ),
            None => (factor, 1),
        };
        if !(first && name == "1" && exp == 1) {
            let ok = name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            if !ok {
                return Err(format!("malformed unit '{text}'"));
            }
            if exp == i32::MIN {
                return Err(format!("unit exponent overflow in '{text}'"));
            }
            let signed = sign
                .checked_mul(exp)
                .ok_or_else(|| format!("unit exponent overflow in '{text}'"))?;
            let e = out.entry(name.to_string()).or_insert(0);
            let next = e
                .checked_add(signed)
                .ok_or_else(|| format!("unit exponent overflow in '{text}'"))?;
            if next == i32::MIN {
                return Err(format!("unit exponent overflow in '{text}'"));
            }
            *e = next;
        }
        first = false;
        if end == rest.len() {
            break;
        }
        sign = if rest.as_bytes()[end] == b'/' { -1 } else { 1 };
        rest = &rest[end + 1..];
    }
    out.retain(|_, e| *e != 0);
    Ok(out)
}

/// The canonical text of a unit (`kg*m/s^2`); `parse_unit` inverts it.
pub fn render_unit(u: &UnitExponents) -> String {
    let part = |n: &String, mag: u32| {
        if mag == 1 {
            n.clone()
        } else {
            format!("{n}^{mag}")
        }
    };
    let pos: Vec<String> = u
        .iter()
        .filter(|(_, e)| **e > 0)
        .map(|(n, e)| part(n, e.unsigned_abs()))
        .collect();
    let neg: Vec<String> = u
        .iter()
        .filter(|(_, e)| **e < 0)
        .map(|(n, e)| part(n, e.unsigned_abs()))
        .collect();
    let num = if pos.is_empty() {
        "1".to_string()
    } else {
        pos.join("*")
    };
    if neg.is_empty() {
        num
    } else {
        format!("{num}/{}", neg.join("/"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendErrorDetail {
    pub items: Vec<FrontendErrorItem>,
}

impl FrontendError {
    pub fn syntax(pos: usize, message: impl Into<String>) -> Self {
        Self {
            pos,
            message: message.into(),
            detail: None,
        }
    }

    pub fn policy_violation(pos: usize, message: impl Into<String>) -> Self {
        Self {
            pos,
            message: format!("policy violation: {}", message.into()),
            detail: None,
        }
    }

    pub fn kind(&self) -> FrontendErrorKind {
        if self.message.starts_with("policy violation:") {
            FrontendErrorKind::PolicyViolation
        } else {
            FrontendErrorKind::Syntax
        }
    }
}

impl ::core::fmt::Display for FrontendError {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        write!(f, "at {}: {}", self.pos, self.message)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for FrontendError {}

/// One grammar's own local admission result for an input, per SSF-09
/// Decision E ("Surface Admission Contract"). Reports two independent
/// facts: which *kind* of evidence this grammar established ownership
/// through (`NoClaim` / `Shared` / `Exclusive`), and, when it established
/// any, its own parse outcome for the whole input.
///
/// `NoClaim` means this grammar established no sufficient positive
/// evidence for ownership of this input. This is NOT the same as "this
/// grammar's dispatch never recognized a candidate keyword" - a
/// shared-vocabulary candidate (`Import`, the only current member) can be
/// dispatched and still fail to cross this grammar's own sufficient-
/// evidence threshold (e.g. an unquoted `Import` path under RustLike,
/// which requires a string literal specifically), in which case the
/// correct result is still `NoClaim`.
///
/// `Shared` means this grammar established sufficient evidence *only*
/// through vocabulary shared with the other grammar. `Exclusive` means it
/// established sufficient evidence through at least one declaration form
/// exclusive to it, anywhere in the input - promotion to `Exclusive` is
/// absorbing and monotonic: once reached, it is never downgraded back to
/// `Shared` for the rest of the scan, regardless of what any individual
/// declaration's own sub-parser does afterward.
///
/// This type does not itself decide cross-grammar ownership or
/// authoritative failure - that is the separate, cross-grammar evidence
/// resolver's job, operating on a pair of `GrammarAdmission` values (one
/// per grammar). A grammar-local `Err` here is not, by itself, an
/// authoritative failure.
#[derive(Debug, Clone, PartialEq)]
pub enum GrammarAdmission<T> {
    NoClaim,
    Shared(Result<T, FrontendError>),
    Exclusive(Result<T, FrontendError>),
}

/// The canonical cross-grammar verdict over a pair of already-computed
/// [`GrammarAdmission`] values (one for Logos, one for RustLike), per
/// SSF-09 Decision E's frozen two-stage law - Decision F (2026-09-14),
/// freezing this as the sole owner of cross-grammar source-surface
/// authority resolution, establishing the canonical replacement for:
/// `sm-sema`'s former private `resolve_surface_authority`/
/// `SurfaceVerdict` (deleted in the same PR that froze this decision -
/// `sm-sema` now consumes this type directly); `sm-ir`'s once-blocked
/// `logos_owns_outright` attempt (`#1920`, PR #1929 - rebased onto this
/// type and merged, deleting the private adapter); and `smc-cli`'s
/// legacy `resolve_project_route`/`ProjectRoute` (`#1919`, migrated last
/// as `#1931` - `check_root_with_project_authority` now consumes this
/// type directly). All three known pre-Decision-F local resolvers are
/// migrated; `tests/surface_authority_guard.rs`'s
/// `EXPECTED_LEGACY_VIOLATION_COUNTS` is empty.
///
/// This type carries only the *classification*, never a rendered
/// diagnostic: `sm-front` resolves authority, it does not lex, parse,
/// type-check, lower to IR, or render `SemanticError`/CLI text/IR
/// diagnostics - those stay consumer-owned representations built from
/// the `Result<_, FrontendError>` payloads preserved here.
///
/// - `LogosOwns`/`RustLikeOwns` end classification outright - a
///   `Result::Err` payload here is the *authoritative* failure and MUST
///   reach the caller unmodified; it must never be discarded in favor of
///   trying the other grammar.
/// - `Ambiguous` is itself a terminal classification error, not a tie to
///   be broken by evaluation order, first-match, or either side's own
///   `Ok`/`Err` alone - both underlying outcomes are preserved so no
///   evidence is silently dropped.
/// - `NoSurfaceClaim` is terminal once both grammars (the only two
///   candidate surfaces this system has) have already been evaluated -
///   it is not an invitation to retry either grammar's parser. Decision
///   A's "only `NO SURFACE CLAIM` permits evaluating another surface"
///   refers to the classification process having a candidate left to
///   try; with exactly two grammars already admitted into this pairing,
///   none remains.
#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceAuthority<L, R> {
    LogosOwns(Result<L, FrontendError>),
    RustLikeOwns(Result<R, FrontendError>),
    Ambiguous {
        logos: Result<L, FrontendError>,
        rustlike: Result<R, FrontendError>,
    },
    NoSurfaceClaim,
}

/// The canonical cross-grammar authority resolver - see
/// [`SurfaceAuthority`] for the full contract this implements. Reproduces
/// SSF-09 Decision E's frozen twelve-cell table exactly: Stage 1 resolves
/// by evidence strength (`Exclusive` > `Shared` > `NoClaim`); Stage 2
/// resolves a `Shared` vs `Shared` tie by parse outcome. A grammar-local
/// `Err` is never itself authoritative - it becomes the verdict's `Err`
/// only after that grammar has won ownership resolution.
pub fn resolve_surface_authority<L, R>(
    logos: GrammarAdmission<L>,
    rustlike: GrammarAdmission<R>,
) -> SurfaceAuthority<L, R> {
    match (logos, rustlike) {
        (GrammarAdmission::NoClaim, GrammarAdmission::NoClaim) => SurfaceAuthority::NoSurfaceClaim,
        (GrammarAdmission::Exclusive(o), GrammarAdmission::NoClaim) => {
            SurfaceAuthority::LogosOwns(o)
        }
        (GrammarAdmission::NoClaim, GrammarAdmission::Exclusive(o)) => {
            SurfaceAuthority::RustLikeOwns(o)
        }
        (GrammarAdmission::Exclusive(o), GrammarAdmission::Shared(_)) => {
            SurfaceAuthority::LogosOwns(o)
        }
        (GrammarAdmission::Shared(_), GrammarAdmission::Exclusive(o)) => {
            SurfaceAuthority::RustLikeOwns(o)
        }
        (GrammarAdmission::Exclusive(logos), GrammarAdmission::Exclusive(rustlike)) => {
            SurfaceAuthority::Ambiguous { logos, rustlike }
        }
        (GrammarAdmission::Shared(o), GrammarAdmission::NoClaim) => SurfaceAuthority::LogosOwns(o),
        (GrammarAdmission::NoClaim, GrammarAdmission::Shared(o)) => {
            SurfaceAuthority::RustLikeOwns(o)
        }
        (GrammarAdmission::Shared(logos), GrammarAdmission::Shared(rustlike)) => {
            match (logos, rustlike) {
                (logos @ Ok(_), rustlike @ Ok(_)) => {
                    SurfaceAuthority::Ambiguous { logos, rustlike }
                }
                (logos @ Ok(_), Err(_)) => SurfaceAuthority::LogosOwns(logos),
                (Err(_), rustlike @ Ok(_)) => SurfaceAuthority::RustLikeOwns(rustlike),
                (logos @ Err(_), rustlike @ Err(_)) => {
                    SurfaceAuthority::Ambiguous { logos, rustlike }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    pub pos: usize,
    pub mark: SourceMark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    KwFn,
    KwRequires,
    KwEnsures,
    KwInvariant,
    KwRecord,
    KwSchema,
    KwEnum,
    KwConst,
    /// `trait` — introduces a named behavior contract declaration.
    ///
    /// Admitted to the lexer at the owner layer (Wave 1).
    /// Parser admission is deferred to Wave 2.
    KwTrait,
    /// `impl` — introduces an explicit named impl block.
    ///
    /// Admitted to the lexer at the owner layer (Wave 1).
    /// Parser admission is deferred to Wave 2.
    KwImpl,
    KwLet,
    KwFor,
    KwIn,
    KwGuard,
    KwIf,
    KwElse,
    KwIs,
    KwWhile,
    KwLoop,
    KwBreak,
    KwContinue,
    KwWhere,
    KwWith,
    KwReturn,
    KwMatch,
    KwTrue,
    KwFalse,
    KwSystem,
    KwEntity,
    KwLaw,
    KwWhen,
    KwPulse,
    KwProfile,
    KwImport,
    /// M9.5 Wave B: `ref` keyword — borrow binding in patterns, e.g. `ref x` in tuple/ADT patterns.
    KwRef,
    TyQuad,
    TyBool,
    TyI32,
    TyU32,
    TyFx,
    TyF64,
    QuadN,
    QuadF,
    QuadT,
    QuadS,
    Ident,
    Num,
    /// S2043 CP07: an ASCII byte literal `b'...'`; the token text is the
    /// exact source spelling, its value a `u32` in `0..=127`.
    ByteLit,
    String,
    AndAnd,
    OrOr,
    /// SEP-W2: bitwise operators `&`, `^`, `~`, `<<`, `>>` (`|` is `Pipe`).
    Amp,
    Caret,
    Tilde,
    Shl,
    Shr,
    PipeForward,
    /// `|` — bare pipe used as or-pattern separator. M9.4 Wave 2.
    Pipe,
    AndAndAssign,
    OrOrAssign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    /// SEP-EVO-W1-D / HOLD-1: `?` in `let v = e?;`.
    Question,
    /// SEP-W5R / GAP-09: `$` — only meaningful inside `macro_rules!`.
    Dollar,
    Bang,
    Arrow,
    Implies,
    FatArrow,
    EqEq,
    Ne,
    Le,
    Ge,
    DotDot,
    DotDotEq,
    Assign,
    LBrace,
    RBrace,
    LParen,
    RParen,
    Semi,
    Comma,
    Colon,
    PathSep,
    Dot,
    LBracket,
    RBracket,
    /// `<` — used for generic type parameter lists (`fn foo<T>`).
    LAngle,
    /// `>` — used for generic type parameter lists.
    RAngle,
    Underscore,
    Indent,
    Dedent,
    Newline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogosSystem {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub mark: SourceMark,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogosEntityField {
    pub kind: LogosEntityFieldKind,
    pub name: String,
    pub ty: Type,
    pub mark: SourceMark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogosEntityFieldKind {
    State,
    Prop,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogosEntity {
    pub name: String,
    pub fields: Vec<LogosEntityField>,
    pub mark: SourceMark,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogosWhen {
    pub condition: String,
    pub effect: String,
    pub mark: SourceMark,
    /// PB-03: structural projection of `condition`, built by `sm-front` (the
    /// syntax owner) from canonical tokens. `sm-sema` interprets only this.
    pub structure: LogosCondition,
    /// Every lexical atom of `condition`, in source order.
    pub condition_atoms: Vec<LogosAtom>,
    /// Every lexical atom of `effect`, in source order.
    pub effect_atoms: Vec<LogosAtom>,
}

/// PB-03: one lexical atom of a Logos `When` fragment, classified by the
/// canonical lexer (string literals, numbers, quad/bool literals and names are
/// distinct tokens, so text inside a string is never a name or number).
#[derive(Debug, Clone, PartialEq)]
pub enum LogosAtom {
    Bool(bool),
    Quad(QuadVal),
    /// A numeric literal with its canonical frontend family (the same
    /// suffix/default rules as RustLike numeric literals).
    Number(NumericLiteral),
    Text(String),
    Name(String),
    Field {
        entity: String,
        field: String,
    },
    /// PB-04 (#1684): namespace-qualified field `X.Entity.field` (import
    /// namespace alias `X`), the documented `X.Foo` lookup form.
    QualifiedField {
        namespace: String,
        entity: String,
        field: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogosCompareOp {
    Eq,
    Ne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogosEvidenceOp {
    And,
    Or,
}

/// PB-03: the modeled Logos `When` condition surface.
#[derive(Debug, Clone, PartialEq)]
pub enum LogosCondition {
    Atom(LogosAtom),
    Compare {
        lhs: LogosAtom,
        op: LogosCompareOp,
        rhs: LogosAtom,
    },
    /// `Present(name)` or `Present(Entity.field)`.
    Present(LogosAtom),
    /// `!atom`.
    Not(LogosAtom),
    /// A same-operator chain `a && b && ...` / `a || b || ...` (2+ operands).
    Evidence {
        op: LogosEvidenceOp,
        operands: Vec<LogosAtom>,
    },
    /// Well-lexed tokens that form no modeled shape; `sm-sema` rejects it.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogosLaw {
    pub name: String,
    pub priority: u32,
    pub whens: Vec<LogosWhen>,
    pub mark: SourceMark,
}

/// FA-02-013 / #1645: one admitted Logos `Import` directive, preserved
/// losslessly instead of being skipped. `sm-front` imposes no import grammar
/// here: `directive` is the exact source text from the `Import` keyword to the
/// end of its line. `sm-sema` is the sole owner of import semantics and
/// consumes these nodes (and only these) when loading modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogosImport {
    pub directive: String,
    pub span: core::ops::Range<usize>,
    pub mark: SourceMark,
}

/// The family of an opaque legacy Logos directive (FA-02-042 / #1987).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogosLegacyDirectiveKind {
    Pulse,
    Profile,
}

/// FA-02-042 / #1987: an accepted, legacy-compatibility-gated `Pulse` or
/// `Profile` directive, preserved for inspection instead of being skipped.
/// It is deliberately opaque: `directive` is the exact source text from the
/// keyword to the end of its line, and no layer assigns it semantic meaning
/// or lowers it toward SemCode. Unlike [`LogosImport`], it has no semantic
/// owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogosLegacyDirective {
    pub kind: LogosLegacyDirectiveKind,
    pub directive: String,
    pub span: core::ops::Range<usize>,
    pub mark: SourceMark,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogosProgram {
    pub system: Option<LogosSystem>,
    pub entities: Vec<LogosEntity>,
    pub laws: Vec<LogosLaw>,
    pub imports: Vec<LogosImport>,
    /// `Pulse`/`Profile` directives in source order (FA-02-042 / #1987).
    pub legacy_directives: Vec<LogosLegacyDirective>,
}

#[derive(Clone, Default)]
pub struct AstArena {
    exprs: Vec<Expr>,
    stmts: Vec<Stmt>,
    sigtable: SigTable,
    pub(crate) symbol_to_id: BTreeMap<String, SymbolId>,
    anchors: SourceAnchors,
    /// SEP-W4: applied nominal types (boxed: most programs have none).
    nominal: Box<NominalRegistry>,
}

#[derive(Clone, Default)]
struct NominalRegistry {
    /// Every applied nominal type `Name<Args>`, keyed by its interned
    /// instance symbol (see [`NominalApp`]).
    apps: BTreeMap<SymbolId, NominalApp>,
    /// Concrete instances a substitution needed but that were not
    /// materialized yet; drained by the instantiation driver.
    missing: core::cell::RefCell<Vec<(SymbolId, Vec<Type>)>>,
}

/// SEP-W4 generic nominal types. `Pair<i32, text>` is the ordinary nominal
/// type `Type::Record(sym)` of a synthesized symbol named `Pair<i32,text>`,
/// whose record/enum declaration is the template with its parameters
/// substituted. `Type` itself is unchanged, so an instance is a distinct
/// nominal type with a monomorphized layout everywhere downstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NominalApp {
    pub base: SymbolId,
    pub args: Vec<Type>,
    /// Set by materialization: whether the template is an enum.
    pub is_enum: Option<bool>,
}

impl NominalApp {
    /// An application that mentions a type variable (`Pair<?A>`); it only
    /// occurs inside generic templates.
    pub fn is_symbolic(&self) -> bool {
        self.args.iter().any(type_mentions_type_var)
    }
}

pub fn type_mentions_type_var(ty: &Type) -> bool {
    match ty {
        Type::TypeVar(_) => true,
        Type::Tuple(items) => items.iter().any(type_mentions_type_var),
        Type::Sequence(s) => type_mentions_type_var(&s.item),
        Type::Map(m) => type_mentions_type_var(&m.key) || type_mentions_type_var(&m.val),
        Type::Closure(c) => type_mentions_type_var(&c.param) || type_mentions_type_var(&c.ret),
        Type::Measured(b, _) | Type::Option(b) => type_mentions_type_var(b),
        Type::Result(a, b) => type_mentions_type_var(a) || type_mentions_type_var(b),
        _ => false,
    }
}

/// S2043 CP02: source byte offsets the parser recorded for selected nodes,
/// read back by the type checker to anchor its diagnostics. An anchor is
/// presentation metadata, not part of the program: two arenas that differ
/// only in anchors are the same AST (`PartialEq`), and the `Debug` rendering
/// (the `dump-ast` / `hash-ast` text) is unchanged by them.
#[derive(Clone, Default)]
struct SourceAnchors {
    exprs: BTreeMap<u32, usize>,
    stmts: BTreeMap<u32, usize>,
    functions: BTreeMap<SymbolId, usize>,
    /// SEP-EVO-W1-C / GAP-03: operator token offsets of quad-capable binary
    /// `&&`/`||` expressions, read only by the opt-in W0260 lint.
    operators: BTreeMap<u32, usize>,
}

impl PartialEq for AstArena {
    fn eq(&self, other: &Self) -> bool {
        self.exprs == other.exprs
            && self.stmts == other.stmts
            && self.sigtable == other.sigtable
            && self.symbol_to_id == other.symbol_to_id
            && self.nominal.apps == other.nominal.apps
    }
}

impl core::fmt::Debug for AstArena {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AstArena")
            .field("exprs", &self.exprs)
            .field("stmts", &self.stmts)
            .field("sigtable", &self.sigtable)
            .field("symbol_to_id", &self.symbol_to_id)
            .finish()
    }
}

impl AstArena {
    /// Records the source byte offset of the token that begins `id`.
    pub fn set_expr_anchor(&mut self, id: ExprId, offset: usize) {
        self.anchors.exprs.insert(id.0, offset);
    }

    /// Records the source byte offset of the token that anchors `id`.
    pub fn set_stmt_anchor(&mut self, id: StmtId, offset: usize) {
        self.anchors.stmts.insert(id.0, offset);
    }

    /// SEP-W5T / RO-09-1: the start offset of an expression or statement,
    /// kept only when no more specific anchor was recorded for it.
    pub(crate) fn anchor_expr_start(&mut self, id: ExprId, offset: usize) {
        self.anchors.exprs.entry(id.0).or_insert(offset);
    }

    pub(crate) fn anchor_stmt_start(&mut self, id: StmtId, offset: usize) {
        self.anchors.stmts.entry(id.0).or_insert(offset);
    }

    /// Records the source byte offset of the name token for top-level function `name`.
    pub(crate) fn set_function_anchor(&mut self, name: SymbolId, offset: usize) {
        self.anchors.functions.entry(name).or_insert(offset);
    }

    /// The parser-recorded source offset of `id`, if one was recorded.
    pub fn expr_anchor(&self, id: ExprId) -> Option<usize> {
        self.anchors.exprs.get(&id.0).copied()
    }

    /// The parser-recorded source offset of `id`, if one was recorded.
    pub fn stmt_anchor(&self, id: StmtId) -> Option<usize> {
        self.anchors.stmts.get(&id.0).copied()
    }

    /// The parser-recorded source offset of top-level function `name`, if one was recorded.
    pub(crate) fn function_anchor(&self, name: SymbolId) -> Option<usize> {
        self.anchors.functions.get(&name).copied()
    }

    /// Records the operator token offset of binary expression `id`.
    pub(crate) fn set_operator_anchor(&mut self, id: ExprId, offset: usize) {
        self.anchors.operators.insert(id.0, offset);
    }

    /// The parser-recorded operator token offset of binary expression `id`.
    pub(crate) fn operator_anchor(&self, id: ExprId) -> Option<usize> {
        self.anchors.operators.get(&id.0).copied()
    }

    pub fn alloc_expr(&mut self, expr: Expr) -> ExprId {
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(expr);
        id
    }

    /// SEP-W5R / GAP-09: overwrite an expression node in place (const
    /// substitution in contract clauses).
    pub(crate) fn replace_expr(&mut self, id: ExprId, expr: Expr) {
        self.exprs[id.0 as usize] = expr;
    }

    pub fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        let id = StmtId(self.stmts.len() as u32);
        self.stmts.push(stmt);
        id
    }

    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.exprs[id.0 as usize]
    }

    pub fn stmt(&self, id: StmtId) -> &Stmt {
        &self.stmts[id.0 as usize]
    }

    pub fn intern_symbol(&mut self, name: &str) -> SymbolId {
        if let Some(id) = self.symbol_to_id.get(name) {
            return *id;
        }
        let id = self.sigtable.intern(name);
        self.symbol_to_id.insert(name.to_string(), id);
        id
    }

    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    pub fn stmt_count(&self) -> usize {
        self.stmts.len()
    }

    pub fn symbol_count(&self) -> usize {
        self.sigtable.len()
    }

    pub fn symbol_name(&self, id: SymbolId) -> &str {
        self.try_symbol_name(id).unwrap_or("<invalid-symbol>")
    }

    pub fn try_symbol_name(&self, id: SymbolId) -> Option<&str> {
        self.sigtable.resolve(id)
    }

    /// SEP-W4: interns the instance symbol of `base<args>` and registers it.
    pub fn register_nominal_app(&mut self, base: SymbolId, args: Vec<Type>) -> SymbolId {
        let name = self.nominal_app_name(base, &args);
        let id = self.intern_symbol(&name);
        self.nominal.apps.entry(id).or_insert(NominalApp {
            base,
            args,
            is_enum: None,
        });
        id
    }

    /// The registered instance symbol of `base<args>`, if any.
    pub fn lookup_nominal_app(&self, base: SymbolId, args: &[Type]) -> Option<SymbolId> {
        let id = *self.symbol_to_id.get(&self.nominal_app_name(base, args))?;
        self.nominal.apps.contains_key(&id).then_some(id)
    }

    pub fn nominal_app(&self, id: SymbolId) -> Option<&NominalApp> {
        self.nominal.apps.get(&id)
    }

    pub fn nominal_apps(&self) -> impl Iterator<Item = (SymbolId, &NominalApp)> {
        self.nominal.apps.iter().map(|(id, app)| (*id, app))
    }

    pub(crate) fn set_nominal_app_kind(&mut self, id: SymbolId, is_enum: bool) {
        if let Some(app) = self.nominal.apps.get_mut(&id) {
            app.is_enum = Some(is_enum);
        }
    }

    /// Records a concrete instance that a substitution needed but could not find.
    pub fn note_missing_nominal(&self, base: SymbolId, args: Vec<Type>) {
        let mut missing = self.nominal.missing.borrow_mut();
        if !missing.iter().any(|(b, a)| *b == base && *a == args) {
            missing.push((base, args));
        }
    }

    pub fn take_missing_nominals(&self) -> Vec<(SymbolId, Vec<Type>)> {
        core::mem::take(&mut *self.nominal.missing.borrow_mut())
    }

    /// Deterministic instance name: `Pair<i32,text>`; a type variable is
    /// written `?T` so a symbolic instance never collides with a concrete
    /// one naming a record called `T`.
    pub fn nominal_app_name(&self, base: SymbolId, args: &[Type]) -> String {
        let mut out = String::from(self.symbol_name(base));
        out.push('<');
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            self.encode_type_name(arg, &mut out);
        }
        out.push('>');
        out
    }

    fn encode_type_name(&self, ty: &Type, out: &mut String) {
        let list = |s: &Self, open: &str, items: &[&Type], out: &mut String| {
            out.push_str(open);
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                s.encode_type_name(item, out);
            }
            out.push(')');
        };
        match ty {
            Type::Quad => out.push_str("quad"),
            Type::QVec(n) => out.push_str(&format!("qvec[{n}]")),
            Type::Bool => out.push_str("bool"),
            Type::Text => out.push_str("text"),
            Type::Bytes => out.push_str("Bytes"),
            Type::I32 => out.push_str("i32"),
            Type::U32 => out.push_str("u32"),
            Type::Int(kind) => out.push_str(kind.name()),
            Type::Fx => out.push_str("fx"),
            Type::F64 => out.push_str("f64"),
            Type::RangeI32 => out.push_str("RangeI32"),
            Type::Unit => out.push_str("()"),
            Type::Record(id) | Type::Adt(id) => out.push_str(self.symbol_name(*id)),
            Type::TypeVar(id) => {
                out.push('?');
                out.push_str(self.symbol_name(*id));
            }
            Type::Measured(base, unit) => {
                self.encode_type_name(base, out);
                out.push('[');
                out.push_str(self.symbol_name(*unit));
                out.push(']');
            }
            Type::Tuple(items) => list(self, "(", &items.iter().collect::<Vec<_>>(), out),
            Type::Option(item) => list(self, "Option(", &[item.as_ref()], out),
            Type::Result(a, b) => list(self, "Result(", &[a.as_ref(), b.as_ref()], out),
            Type::Sequence(s) => {
                out.push_str(&format!("{:?}", s.family));
                list(self, "(", &[s.item.as_ref()], out)
            }
            Type::Map(m) => list(self, "Map(", &[m.key.as_ref(), m.val.as_ref()], out),
            Type::Closure(c) => {
                out.push_str("Closure(");
                self.encode_type_name(&c.param, out);
                out.push_str("->");
                self.encode_type_name(&c.ret, out);
                out.push(')');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_invariants_append_only_and_stable_ids() {
        let mut arena = AstArena::default();

        let e0 = arena.alloc_expr(Expr::QuadLiteral(QuadVal::T));
        let e1 = arena.alloc_expr(Expr::BoolLiteral(true));
        assert_eq!(e0.0, 0);
        assert_eq!(e1.0, 1);
        assert_eq!(arena.expr_count(), 2);
        assert_eq!(arena.expr(e0), &Expr::QuadLiteral(QuadVal::T));

        let s0 = arena.alloc_stmt(Stmt::Expr(e0));
        let s1 = arena.alloc_stmt(Stmt::Expr(e1));
        assert_eq!(s0.0, 0);
        assert_eq!(s1.0, 1);
        assert_eq!(arena.stmt_count(), 2);
        assert_eq!(arena.stmt(s0), &Stmt::Expr(e0));

        // Additional allocations must not change earlier IDs or referenced nodes.
        let _e2 = arena.alloc_expr(Expr::NumericLiteral(NumericLiteral::I32(42)));
        let _s2 = arena.alloc_stmt(Stmt::Return(None));
        assert_eq!(arena.expr(e0), &Expr::QuadLiteral(QuadVal::T));
        assert_eq!(arena.stmt(s0), &Stmt::Expr(e0));
    }

    #[test]
    fn text_type_is_non_numeric_and_survives_unit_erasure() {
        assert_eq!(Type::Text.erase_units(), Type::Text);
        assert!(!Type::Text.is_core_numeric_scalar());
    }

    #[test]
    fn sequence_type_preserves_family_and_erases_nested_units() {
        let ty = Type::Sequence(SequenceType {
            family: SequenceCollectionFamily::OrderedSequence,
            item: Box::new(Type::Measured(Box::new(Type::F64), SymbolId(7))),
        });
        assert_eq!(
            ty.erase_units(),
            Type::Sequence(SequenceType {
                family: SequenceCollectionFamily::OrderedSequence,
                item: Box::new(Type::F64),
            })
        );
        assert!(!ty.is_core_numeric_scalar());
    }

    #[test]
    fn text_literal_owner_layer_is_stable_data() {
        let literal = TextLiteral {
            family: TextLiteralFamily::DoubleQuotedUtf8,
            spelling: "\"semantic\"".to_string(),
        };
        assert_eq!(literal.family, TextLiteralFamily::DoubleQuotedUtf8);
        assert_eq!(literal.spelling, "\"semantic\"");
    }

    #[test]
    fn sequence_literal_owner_layer_is_stable_data() {
        let literal = SequenceLiteral {
            family: SequenceCollectionFamily::OrderedSequence,
            items: vec![ExprId(2), ExprId(5)],
        };
        assert_eq!(literal.family, SequenceCollectionFamily::OrderedSequence);
        assert_eq!(literal.items, vec![ExprId(2), ExprId(5)]);
    }

    #[test]
    fn sequence_index_expr_owner_layer_is_stable_data() {
        let expr = SequenceIndexExpr {
            base: ExprId(3),
            index: ExprId(4),
        };
        assert_eq!(expr.base, ExprId(3));
        assert_eq!(expr.index, ExprId(4));
    }

    #[test]
    fn closure_type_preserves_family_and_erases_nested_units() {
        let ty = Type::Closure(ClosureType {
            family: ClosureValueFamily::UnaryDirect,
            capture: ClosureCapturePolicy::Immutable,
            param: Box::new(Type::Measured(Box::new(Type::Fx), SymbolId(9))),
            ret: Box::new(Type::Measured(Box::new(Type::F64), SymbolId(10))),
        });
        assert_eq!(
            ty.erase_units(),
            Type::Closure(ClosureType {
                family: ClosureValueFamily::UnaryDirect,
                capture: ClosureCapturePolicy::Immutable,
                param: Box::new(Type::Fx),
                ret: Box::new(Type::F64),
            })
        );
        assert!(!ty.is_core_numeric_scalar());
    }

    #[test]
    fn typevar_owner_layer_is_stable_data() {
        // TypeVar is admitted at the owner layer. It must survive arena
        // round-trips and erase_units must be identity (no substitution yet).
        let tv = Type::TypeVar(SymbolId(42));
        assert_eq!(tv.erase_units(), Type::TypeVar(SymbolId(42)));
        assert!(!tv.is_core_numeric_scalar());
    }

    #[test]
    fn function_with_type_params_owner_layer_is_stable_data() {
        let mut arena = AstArena::default();
        let name = arena.intern_symbol("identity");
        let t_param = arena.intern_symbol("T");
        let param = arena.intern_symbol("x");
        let body_expr = arena.alloc_expr(Expr::Var(param));
        let body = arena.alloc_stmt(Stmt::Return(Some(body_expr)));
        let func = Function {
            name,
            type_params: vec![t_param],
            trait_bounds: vec![],
            params: vec![(param, Type::TypeVar(t_param))],
            param_defaults: vec![None],
            requires: vec![],
            ensures: vec![],
            invariants: vec![],
            ret: Type::TypeVar(t_param),
            body: vec![body],
        };
        assert_eq!(func.type_params, vec![t_param]);
        assert_eq!(func.params[0].1, Type::TypeVar(t_param));
    }

    #[test]
    fn record_decl_with_type_params_owner_layer_is_stable_data() {
        let mut arena = AstArena::default();
        let name = arena.intern_symbol("Box");
        let t_param = arena.intern_symbol("T");
        let field_name = arena.intern_symbol("value");
        let decl = RecordDecl {
            name,
            type_params: vec![t_param],
            fields: vec![RecordField {
                name: field_name,
                ty: Type::TypeVar(t_param),
            }],
        };
        assert_eq!(decl.type_params, vec![t_param]);
        assert_eq!(decl.fields[0].ty, Type::TypeVar(t_param));
    }

    #[test]
    fn closure_literal_owner_layer_is_stable_data() {
        let literal = ClosureLiteral {
            family: ClosureValueFamily::UnaryDirect,
            capture: ClosureCapturePolicy::Immutable,
            param: SymbolId(2),
            param_ty: Some(Type::Text),
            ret_ty: Some(Type::Bool),
            captures: vec![SymbolId(5), SymbolId(7)],
            body: ExprId(11),
        };
        assert_eq!(literal.family, ClosureValueFamily::UnaryDirect);
        assert_eq!(literal.capture, ClosureCapturePolicy::Immutable);
        assert_eq!(literal.param, SymbolId(2));
        assert_eq!(literal.param_ty, Some(Type::Text));
        assert_eq!(literal.ret_ty, Some(Type::Bool));
        assert_eq!(literal.captures, vec![SymbolId(5), SymbolId(7)]);
        assert_eq!(literal.body, ExprId(11));
    }

    #[test]
    fn trait_bound_owner_layer_data_is_stable() {
        let mut arena = AstArena::default();
        let t = arena.intern_symbol("T");
        let display = arena.intern_symbol("Display");
        let bound = TraitBound {
            param: t,
            bound: display,
        };
        assert_eq!(bound.param, t);
        assert_eq!(bound.bound, display);
    }

    #[test]
    fn trait_decl_owner_layer_data_is_stable() {
        let mut arena = AstArena::default();
        let name = arena.intern_symbol("Display");
        let method = arena.intern_symbol("fmt");
        let self_param = arena.intern_symbol("self");
        let sig = TraitMethodSig {
            name: method,
            params: vec![(self_param, Type::Unit)],
            ret: Type::Text,
        };
        let decl = TraitDecl {
            name,
            type_params: vec![],
            methods: vec![sig],
        };
        assert_eq!(decl.name, name);
        assert_eq!(decl.methods.len(), 1);
        assert_eq!(decl.methods[0].name, method);
        assert_eq!(decl.methods[0].ret, Type::Text);
    }

    #[test]
    fn impl_decl_owner_layer_data_is_stable() {
        let mut arena = AstArena::default();
        let trait_name = arena.intern_symbol("Display");
        let for_type = arena.intern_symbol("MyRecord");
        let decl = ImplDecl {
            trait_name,
            for_type,
            type_params: vec![],
            methods: vec![],
        };
        assert_eq!(decl.trait_name, trait_name);
        assert_eq!(decl.for_type, for_type);
        assert!(decl.methods.is_empty());
    }

    #[test]
    fn function_trait_bound_owner_layer_is_stable() {
        let mut arena = AstArena::default();
        let name = arena.intern_symbol("print_all");
        let t_param = arena.intern_symbol("T");
        let display = arena.intern_symbol("Display");
        let param = arena.intern_symbol("x");
        let body_expr = arena.alloc_expr(Expr::Var(param));
        let body = arena.alloc_stmt(Stmt::Return(Some(body_expr)));
        let func = Function {
            name,
            type_params: vec![t_param],
            trait_bounds: vec![TraitBound {
                param: t_param,
                bound: display,
            }],
            params: vec![(param, Type::TypeVar(t_param))],
            param_defaults: vec![None],
            requires: vec![],
            ensures: vec![],
            invariants: vec![],
            ret: Type::Unit,
            body: vec![body],
        };
        assert_eq!(func.trait_bounds.len(), 1);
        assert_eq!(func.trait_bounds[0].bound, display);
        assert!(func.type_params.contains(&t_param));
    }

    #[test]
    fn iterable_loop_desugaring_owner_layer_is_stable() {
        let mut arena = AstArena::default();
        let iterable_trait = arena.intern_symbol("Iterable");
        let desugaring = IterableLoopDesugaring {
            trait_name: iterable_trait,
        };
        assert_eq!(desugaring.trait_name, iterable_trait);
    }

    #[test]
    fn for_each_statement_owner_layer_is_stable() {
        let stmt = Stmt::ForEach {
            name: SymbolId(1),
            iterable: ExprId(2),
            body: vec![StmtId(3)],
            desugaring: IterableLoopDesugaring {
                trait_name: SymbolId(4),
            },
        };
        let Stmt::ForEach {
            name,
            iterable,
            body,
            desugaring,
        } = stmt
        else {
            panic!("expected ForEach");
        };
        assert_eq!(name, SymbolId(1));
        assert_eq!(iterable, ExprId(2));
        assert_eq!(body, vec![StmtId(3)]);
        assert_eq!(desugaring.trait_name, SymbolId(4));
    }

    #[test]
    fn kw_trait_and_kw_impl_lex_to_reserved_tokens() {
        use crate::lexer::lex_tokens;
        let tokens = lex_tokens("trait Display { }").unwrap();
        assert!(
            tokens.iter().any(|t| t.kind == TokenKind::KwTrait),
            "expected KwTrait token from 'trait'"
        );
        let tokens2 = lex_tokens("impl Display for MyRecord { }").unwrap();
        assert!(
            tokens2.iter().any(|t| t.kind == TokenKind::KwImpl),
            "expected KwImpl token from 'impl'"
        );
        assert!(
            tokens2.iter().any(|t| t.kind == TokenKind::KwFor),
            "expected KwFor token from 'for'"
        );
    }

    // M9.4 Wave 1 — richer pattern surface owner layer

    #[test]
    fn nested_tuple_pattern_item_owner_layer_is_stable() {
        let inner = vec![
            TuplePatternItem::Bind {
                name: SymbolId(0),
                capture: CaptureMode::Move,
            },
            TuplePatternItem::Discard,
        ];
        let nested = TuplePatternItem::Nested(inner);
        assert!(matches!(nested, TuplePatternItem::Nested(ref items) if items.len() == 2));
    }

    #[test]
    fn wildcard_match_pattern_owner_layer_is_stable() {
        let pat = MatchPattern::Wildcard;
        assert!(matches!(pat, MatchPattern::Wildcard));
    }

    #[test]
    fn or_pattern_owner_layer_is_stable() {
        let mut arena = AstArena::default();
        let adt_a = AdtMatchPattern {
            adt_name: arena.intern_symbol("Color"),
            variant_name: arena.intern_symbol("Red"),
            items: vec![],
        };
        let adt_b = AdtMatchPattern {
            adt_name: arena.intern_symbol("Color"),
            variant_name: arena.intern_symbol("Blue"),
            items: vec![],
        };
        let or_pat = MatchPattern::Or(vec![MatchPattern::Adt(adt_a), MatchPattern::Adt(adt_b)]);
        assert!(matches!(&or_pat, MatchPattern::Or(alts) if alts.len() == 2));
    }

    #[test]
    fn int_range_pattern_owner_layer_is_stable() {
        let range_pat = MatchPattern::IntRange(IntRangePattern {
            start: 1,
            end: 5,
            inclusive: true,
        });
        assert!(
            matches!(&range_pat, MatchPattern::IntRange(r) if r.start == 1 && r.end == 5 && r.inclusive)
        );
    }

    #[test]
    fn if_let_expr_owner_layer_is_stable() {
        let mut arena = AstArena::default();
        let value_id = arena.alloc_expr(Expr::BoolLiteral(true));
        let unit_id = arena.alloc_expr(Expr::QuadLiteral(QuadVal::N));
        let then_block = BlockExpr {
            statements: vec![],
            tail: unit_id,
        };
        let else_block = BlockExpr {
            statements: vec![],
            tail: unit_id,
        };
        let if_let = IfLetExpr {
            pattern: MatchPattern::Wildcard,
            value: value_id,
            then_block,
            else_block,
        };
        assert!(matches!(if_let.pattern, MatchPattern::Wildcard));
        assert_eq!(if_let.value, value_id);
    }

    // M9.5 Wave A — capture mode owner layer

    #[test]
    fn capture_mode_move_and_borrow_are_distinct() {
        assert_ne!(CaptureMode::Move, CaptureMode::Borrow);
        assert_eq!(CaptureMode::Move, CaptureMode::Move);
        assert_eq!(CaptureMode::Borrow, CaptureMode::Borrow);
    }

    #[test]
    fn tuple_pattern_bind_carries_capture_mode() {
        let item_move = TuplePatternItem::Bind {
            name: SymbolId(1),
            capture: CaptureMode::Move,
        };
        let item_borrow = TuplePatternItem::Bind {
            name: SymbolId(1),
            capture: CaptureMode::Borrow,
        };
        assert!(matches!(
            item_move,
            TuplePatternItem::Bind {
                capture: CaptureMode::Move,
                ..
            }
        ));
        assert!(matches!(
            item_borrow,
            TuplePatternItem::Bind {
                capture: CaptureMode::Borrow,
                ..
            }
        ));
        // Two bindings of same name but different capture mode are distinct.
        assert_ne!(item_move, item_borrow);
    }

    #[test]
    fn adt_pattern_bind_carries_capture_mode() {
        let item_move = AdtPatternItem::Bind {
            name: SymbolId(2),
            capture: CaptureMode::Move,
        };
        let item_borrow = AdtPatternItem::Bind {
            name: SymbolId(2),
            capture: CaptureMode::Borrow,
        };
        assert!(matches!(
            item_move,
            AdtPatternItem::Bind {
                capture: CaptureMode::Move,
                ..
            }
        ));
        assert!(matches!(
            item_borrow,
            AdtPatternItem::Bind {
                capture: CaptureMode::Borrow,
                ..
            }
        ));
        assert_ne!(item_move, item_borrow);
    }

    #[test]
    fn tuple_pattern_default_is_move() {
        // Default capture in parser-generated nodes is Move; Borrow requires explicit `ref`.
        let item = TuplePatternItem::Bind {
            name: SymbolId(3),
            capture: CaptureMode::Move,
        };
        let TuplePatternItem::Bind { capture, .. } = item else {
            panic!("expected Bind")
        };
        assert_eq!(
            capture,
            CaptureMode::Move,
            "default tuple binding capture must be Move"
        );
    }

    #[test]
    fn adt_pattern_default_is_move() {
        let item = AdtPatternItem::Bind {
            name: SymbolId(4),
            capture: CaptureMode::Move,
        };
        let AdtPatternItem::Bind { capture, .. } = item else {
            panic!("expected Bind")
        };
        assert_eq!(
            capture,
            CaptureMode::Move,
            "default ADT binding capture must be Move"
        );
    }

    #[test]
    fn record_pattern_bind_carries_capture_mode() {
        let item_move = RecordPatternTarget::Bind {
            name: SymbolId(5),
            capture: CaptureMode::Move,
        };
        let item_borrow = RecordPatternTarget::Bind {
            name: SymbolId(5),
            capture: CaptureMode::Borrow,
        };
        assert!(matches!(
            item_move,
            RecordPatternTarget::Bind {
                capture: CaptureMode::Move,
                ..
            }
        ));
        assert!(matches!(
            item_borrow,
            RecordPatternTarget::Bind {
                capture: CaptureMode::Borrow,
                ..
            }
        ));
        assert_ne!(item_move, item_borrow);
    }

    #[test]
    fn record_pattern_default_is_move() {
        let item = RecordPatternTarget::Bind {
            name: SymbolId(6),
            capture: CaptureMode::Move,
        };
        let RecordPatternTarget::Bind { capture, .. } = item else {
            panic!("expected Bind")
        };
        assert_eq!(
            capture,
            CaptureMode::Move,
            "default record binding capture must be Move"
        );
    }

    // M9.5 Wave B — KwRef token owner layer

    #[test]
    fn kw_ref_lexes_to_reserved_token() {
        use crate::lexer::lex_tokens;
        let tokens = lex_tokens("ref x").unwrap();
        assert!(
            tokens.iter().any(|t| t.kind == TokenKind::KwRef),
            "expected KwRef token from 'ref'"
        );
    }

    // M9.5 Wave C — PatternPath / BindingPlan owner layer

    #[test]
    fn pattern_path_root_is_empty() {
        let p = PatternPath::root();
        assert!(p.elems.is_empty());
    }

    #[test]
    fn pattern_path_tuple_index_appends() {
        let p = PatternPath::root().tuple_index(2);
        assert_eq!(p.elems, vec![PatternPathElem::TupleIndex(2)]);
    }

    #[test]
    fn pattern_path_nested_build() {
        let p = PatternPath::root().tuple_index(1).variant_field(0);
        assert_eq!(p.elems.len(), 2);
        assert!(matches!(p.elems[0], PatternPathElem::TupleIndex(1)));
        assert!(matches!(p.elems[1], PatternPathElem::VariantField(0)));
    }

    #[test]
    fn pattern_path_record_field_appends() {
        let field = SymbolId(7);
        let p = PatternPath::root().record_field(field);
        assert_eq!(p.elems, vec![PatternPathElem::RecordField(field)]);
    }

    #[test]
    fn binding_plan_default_is_empty() {
        let plan = BindingPlan::default();
        assert!(plan.items.is_empty());
    }

    // M9.7 — PathAvailability / ValuePathState owner layer

    #[test]
    fn path_availability_variants_distinct() {
        assert_ne!(PathAvailability::Available, PathAvailability::Moved);
        assert_ne!(PathAvailability::Available, PathAvailability::Borrowed);
        assert_ne!(PathAvailability::Moved, PathAvailability::Borrowed);
    }

    #[test]
    fn value_path_state_default_is_empty() {
        let s = crate::types::ValuePathState::default();
        assert!(s.paths.is_empty());
    }

    #[test]
    fn scrutinee_use_consumed_if_any_move() {
        let mut plan = BindingPlan::default();
        plan.push(BindingPlanItem {
            name: SymbolId(1),
            capture: CaptureMode::Move,
            path: PatternPath::root().tuple_index(0),
            ty: Type::I32,
        });
        assert_eq!(crate::types::ScrutineeUse::Consumed, {
            if plan.items.iter().any(|it| it.capture == CaptureMode::Move) {
                crate::types::ScrutineeUse::Consumed
            } else {
                crate::types::ScrutineeUse::Preserved
            }
        });
    }

    // ------------------------------------------------------------------
    // Decision F (2026-09-14): canonical `resolve_surface_authority`
    // direct unit tests, migrated verbatim from `sm-sema`'s former
    // private copy (`#1670` Stage 2A) - this is the only reliable way to
    // exercise every cell of the frozen two-stage table deterministically;
    // several combinations (`Exclusive(Err)` vs `Shared(Ok)`,
    // `Shared(Err)` vs `Shared(Err)`) are difficult or impossible to
    // reliably reconstruct from real source text given the two grammars'
    // own non-symmetric scan mechanics. End-to-end regressions using real
    // source text remain in `sm-sema`'s `check_source_with_profile` tests
    // and `smc-cli`'s own suites - this crate owns only the classification
    // law itself, never diagnostic rendering.

    fn synth_err(msg: &str) -> Result<i32, FrontendError> {
        Err(FrontendError::syntax(0, msg))
    }
    fn synth_ok(v: i32) -> Result<i32, FrontendError> {
        Ok(v)
    }

    #[test]
    fn resolver_exclusive_beats_noclaim_both_orders() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Exclusive(synth_ok(1)),
                GrammarAdmission::<i32>::NoClaim
            ),
            SurfaceAuthority::LogosOwns(Ok(1))
        ));
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::<i32>::NoClaim,
                GrammarAdmission::Exclusive(synth_ok(2))
            ),
            SurfaceAuthority::RustLikeOwns(Ok(2))
        ));
    }

    #[test]
    fn resolver_exclusive_beats_shared_both_orders() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Exclusive(synth_ok(1)),
                GrammarAdmission::Shared(synth_ok(9))
            ),
            SurfaceAuthority::LogosOwns(Ok(1))
        ));
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_ok(9)),
                GrammarAdmission::Exclusive(synth_ok(2))
            ),
            SurfaceAuthority::RustLikeOwns(Ok(2))
        ));
    }

    #[test]
    fn resolver_exclusive_err_beats_shared_ok_both_orders() {
        // The fail-closed invariant this whole decision exists to
        // establish: a stronger grammar's Err is authoritative even
        // against the weaker grammar's Ok - never discarded in favor of
        // the weaker side succeeding.
        match resolve_surface_authority(
            GrammarAdmission::Exclusive(synth_err("logos exclusive failure")),
            GrammarAdmission::Shared(synth_ok(9)),
        ) {
            SurfaceAuthority::LogosOwns(Err(e)) => {
                assert_eq!(e.message, "logos exclusive failure")
            }
            _ => panic!("Exclusive(Err) must beat Shared(Ok) and stay authoritative"),
        }
        match resolve_surface_authority(
            GrammarAdmission::Shared(synth_ok(9)),
            GrammarAdmission::Exclusive(synth_err("rustlike exclusive failure")),
        ) {
            SurfaceAuthority::RustLikeOwns(Err(e)) => {
                assert_eq!(e.message, "rustlike exclusive failure")
            }
            _ => panic!("Exclusive(Err) must beat Shared(Ok) and stay authoritative"),
        }
    }

    #[test]
    fn resolver_exclusive_vs_exclusive_is_always_ambiguous_regardless_of_ok_err() {
        for (logos, rustlike) in [
            (synth_ok(1), synth_ok(2)),
            (synth_ok(1), synth_err("r")),
            (synth_err("l"), synth_ok(2)),
            (synth_err("l"), synth_err("r")),
        ] {
            assert!(
                matches!(
                    resolve_surface_authority(
                        GrammarAdmission::Exclusive(logos),
                        GrammarAdmission::Exclusive(rustlike)
                    ),
                    SurfaceAuthority::Ambiguous { .. }
                ),
                "Exclusive vs Exclusive must always be ambiguous, regardless of Ok/Err"
            );
        }
    }

    #[test]
    fn resolver_shared_beats_noclaim_both_orders() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_ok(1)),
                GrammarAdmission::<i32>::NoClaim
            ),
            SurfaceAuthority::LogosOwns(Ok(1))
        ));
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::<i32>::NoClaim,
                GrammarAdmission::Shared(synth_ok(2))
            ),
            SurfaceAuthority::RustLikeOwns(Ok(2))
        ));
    }

    #[test]
    fn resolver_noclaim_vs_noclaim_is_no_surface_claim() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::<i32>::NoClaim,
                GrammarAdmission::<i32>::NoClaim
            ),
            SurfaceAuthority::NoSurfaceClaim
        ));
    }

    #[test]
    fn resolver_shared_vs_shared_ok_ok_is_ambiguous() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_ok(1)),
                GrammarAdmission::Shared(synth_ok(2))
            ),
            SurfaceAuthority::Ambiguous { .. }
        ));
    }

    #[test]
    fn resolver_shared_vs_shared_ok_err_logos_owns() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_ok(1)),
                GrammarAdmission::Shared(synth_err("r"))
            ),
            SurfaceAuthority::LogosOwns(Ok(1))
        ));
    }

    #[test]
    fn resolver_shared_vs_shared_err_ok_rustlike_owns() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_err("l")),
                GrammarAdmission::Shared(synth_ok(2))
            ),
            SurfaceAuthority::RustLikeOwns(Ok(2))
        ));
    }

    #[test]
    fn resolver_shared_vs_shared_err_err_is_ambiguous() {
        assert!(matches!(
            resolve_surface_authority(
                GrammarAdmission::Shared(synth_err("l")),
                GrammarAdmission::Shared(synth_err("r"))
            ),
            SurfaceAuthority::Ambiguous { .. }
        ));
    }
}

/// SEP-W4 (`semantic.compiler.int_widths/0.1`): integer families beyond
/// the original i32/u32. Values are exact; arithmetic traps on overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntKind {
    I8,
    I16,
    I64,
    U8,
    U16,
    U64,
}

impl IntKind {
    pub const ALL: [IntKind; 6] = [
        IntKind::I8,
        IntKind::I16,
        IntKind::I64,
        IntKind::U8,
        IntKind::U16,
        IntKind::U64,
    ];

    pub fn name(self) -> &'static str {
        match self {
            IntKind::I8 => "i8",
            IntKind::I16 => "i16",
            IntKind::I64 => "i64",
            IntKind::U8 => "u8",
            IntKind::U16 => "u16",
            IntKind::U64 => "u64",
        }
    }

    pub fn from_name(name: &str) -> Option<IntKind> {
        IntKind::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The portable width code shared with SemCode `$int_*` calls
    /// (1 i8, 2 i16, 3 i32, 4 i64, 5 u8, 6 u16, 7 u32, 8 u64).
    pub fn code(self) -> u32 {
        match self {
            IntKind::I8 => 1,
            IntKind::I16 => 2,
            IntKind::I64 => 4,
            IntKind::U8 => 5,
            IntKind::U16 => 6,
            IntKind::U64 => 8,
        }
    }

    pub fn range(self) -> (i128, i128) {
        match self {
            IntKind::I8 => (i8::MIN as i128, i8::MAX as i128),
            IntKind::I16 => (i16::MIN as i128, i16::MAX as i128),
            IntKind::I64 => (i64::MIN as i128, i64::MAX as i128),
            IntKind::U8 => (0, u8::MAX as i128),
            IntKind::U16 => (0, u16::MAX as i128),
            IntKind::U64 => (0, u64::MAX as i128),
        }
    }

    pub fn is_signed(self) -> bool {
        matches!(self, IntKind::I8 | IntKind::I16 | IntKind::I64)
    }

    pub fn contains(self, value: i128) -> bool {
        let (lo, hi) = self.range();
        (lo..=hi).contains(&value)
    }
}

/// SEP-W4: the integer value of a literal-like expression (`5`, `-5`,
/// `300u16`, `-128i8`) and its suffix family, if any. `None` for every
/// other expression, including i32/u32-suffixed literals.
pub fn int_literal_value(expr_id: ExprId, arena: &AstArena) -> Option<(Option<IntKind>, i128)> {
    match arena.expr(expr_id) {
        Expr::NumericLiteral(NumericLiteral::I32(n)) => Some((None, i128::from(*n))),
        Expr::NumericLiteral(NumericLiteral::Unsuffixed(n)) => Some((None, *n)),
        Expr::NumericLiteral(NumericLiteral::Int(kind, n)) => Some((Some(*kind), *n)),
        Expr::Unary(UnaryOp::Neg, inner) => {
            int_literal_value(*inner, arena).map(|(kind, n)| (kind, -n))
        }
        Expr::Unary(UnaryOp::Pos, inner) => int_literal_value(*inner, arena),
        _ => None,
    }
}

/// SEP-W4: `$as_T` / `$try_as_T` → (checked, target).
pub fn int_cast_target(name: &str) -> Option<(bool, Type)> {
    let (checked, target) = match name.strip_prefix("$try_as_") {
        Some(target) => (true, target),
        None => (false, name.strip_prefix("$as_")?),
    };
    let ty = match target {
        "i32" => Type::I32,
        "u32" => Type::U32,
        other => Type::Int(IntKind::from_name(other)?),
    };
    Some((checked, ty))
}

#[cfg(test)]
mod unit_exponent_tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn parse_unit_rejects_exponent_overflow_and_i32_min() {
        assert!(parse_unit("m^-2147483648").is_err());
        assert!(parse_unit("1/m^-2147483648").is_err());
        assert!(parse_unit("m*m^-2147483648").is_err());
        assert!(parse_unit("m^-2147483648*m").is_err());
        assert!(parse_unit("m^2000000000*m^2000000000").is_err());
        assert!(parse_unit("m^-2000000000/m^2000000000").is_err());
        let ok = parse_unit("kg*m/s^2").unwrap();
        assert_eq!(render_unit(&ok), "kg*m/s^2");
        assert_eq!(parse_unit(&render_unit(&ok)).unwrap(), ok);
    }

    #[test]
    fn render_unit_never_panics_on_i32_min() {
        let mut u = UnitExponents::new();
        u.insert("m".to_string(), i32::MIN);
        assert_eq!(render_unit(&u), "1/m^2147483648");
    }
}
