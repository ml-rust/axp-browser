//! AST and value types for the XPath 1.0 parser and evaluator.

/// XPath 1.0 axis specifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    Child,
    Descendant,
    DescendantOrSelf,
    Parent,
    Ancestor,
    AncestorOrSelf,
    FollowingSibling,
    PrecedingSibling,
    Following,
    Preceding,
    SelfNode,
    Attribute,
    Namespace,
}

impl Axis {
    /// Return `true` if this axis numbers nodes in reverse document order.
    pub(crate) const fn is_reverse(self) -> bool {
        matches!(
            self,
            Self::Ancestor | Self::AncestorOrSelf | Self::PrecedingSibling | Self::Preceding
        )
    }

    /// Parse an axis name before `::`.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "child" => Some(Self::Child),
            "descendant" => Some(Self::Descendant),
            "descendant-or-self" => Some(Self::DescendantOrSelf),
            "parent" => Some(Self::Parent),
            "ancestor" => Some(Self::Ancestor),
            "ancestor-or-self" => Some(Self::AncestorOrSelf),
            "following-sibling" => Some(Self::FollowingSibling),
            "preceding-sibling" => Some(Self::PrecedingSibling),
            "following" => Some(Self::Following),
            "preceding" => Some(Self::Preceding),
            "self" => Some(Self::SelfNode),
            "attribute" => Some(Self::Attribute),
            "namespace" => Some(Self::Namespace),
            _ => None,
        }
    }
}

/// XPath 1.0 node test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeTest {
    Any,
    Name(String),
    PrefixWildcard(String),
    Node,
    Text,
    Comment,
    ProcessingInstruction(Option<String>),
}

/// A single step inside a location path.
#[derive(Debug, Clone)]
pub(crate) struct Step {
    pub(crate) axis: Axis,
    pub(crate) node_test: NodeTest,
    pub(crate) predicates: Vec<Expr>,
}

/// Relative or absolute location path.
#[derive(Debug, Clone)]
pub(crate) struct LocationPath {
    pub(crate) absolute: bool,
    pub(crate) steps: Vec<Step>,
}

/// Binary operator in an XPath 1.0 expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Or,
    And,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

/// XPath 1.0 expression AST node.
#[derive(Debug, Clone)]
pub(crate) enum Expr {
    Path(LocationPath),
    Filter {
        base: Box<Expr>,
        predicates: Vec<Expr>,
        steps: Vec<Step>,
    },
    Union(Box<Expr>, Box<Expr>),
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Neg(Box<Expr>),
    StringLit(String),
    NumberLit(f64),
    FunctionCall {
        name: String,
        args: Vec<Expr>,
    },
}

/// A node produced by XPath 1.0 evaluation over `SlabDom`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum XPathNode {
    /// A real DOM node slot index inside `SlabDom`.
    Slot(u32),
    /// An attribute belonging to `owner` element slot.
    Attr {
        owner: u32,
        name: String,
        value: String,
    },
}

/// Runtime value produced by evaluating an XPath 1.0 expression.
#[derive(Debug, Clone)]
pub(crate) enum XPathValue {
    NodeSet(Vec<XPathNode>),
    Boolean(bool),
    Number(f64),
    String(String),
}

/// Syntax or evaluation error from the XPath 1.0 engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XPathError {
    pub(crate) kind: &'static str,
    pub(crate) message: String,
}

impl XPathError {
    pub(crate) fn syntax(msg: impl Into<String>) -> Self {
        Self {
            kind: "SyntaxError",
            message: msg.into(),
        }
    }
}
