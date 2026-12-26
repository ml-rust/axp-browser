//! Recursive-descent parser for XPath 1.0 expressions.

use super::ast::{Axis, BinaryOp, Expr, LocationPath, NodeTest, Step, XPathError};
use super::lexer::{Token, tokenize};

const MAX_PARSE_DEPTH: usize = 128;

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    fn advance(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &Token, label: &str) -> Result<(), XPathError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(XPathError::syntax(format!("expected {label}")))
        }
    }

    fn enter_depth(&mut self) -> Result<(), XPathError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            Err(XPathError::syntax("XPath expression nesting too deep"))
        } else {
            Ok(())
        }
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> Result<Expr, XPathError> {
        self.enter_depth()?;
        let res = self.parse_or();
        self.leave_depth();
        res
    }

    fn parse_or(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Name(s)) if s == "or") {
            self.pos += 1;
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_equality()?;
        while matches!(self.peek(), Some(Token::Name(s)) if s == "and") {
            self.pos += 1;
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => BinaryOp::Eq,
                Some(Token::Neq) => BinaryOp::Neq,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => BinaryOp::Lt,
                Some(Token::Lte) => BinaryOp::Lte,
                Some(Token::Gt) => BinaryOp::Gt,
                Some(Token::Gte) => BinaryOp::Gte,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinaryOp::Add,
                Some(Token::Minus) => BinaryOp::Sub,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinaryOp::Mul,
                Some(Token::Name(s)) if s == "div" => BinaryOp::Div,
                Some(Token::Name(s)) if s == "mod" => BinaryOp::Mod,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, XPathError> {
        if self.eat(&Token::Minus) {
            let inner = self.parse_unary()?;
            Ok(Expr::Neg(Box::new(inner)))
        } else {
            self.parse_union()
        }
    }

    fn parse_union(&mut self) -> Result<Expr, XPathError> {
        let mut left = self.parse_path_expr()?;
        while self.eat(&Token::Pipe) {
            let right = self.parse_path_expr()?;
            left = Expr::Union(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_path_expr(&mut self) -> Result<Expr, XPathError> {
        if matches!(self.peek(), Some(Token::Slash | Token::DoubleSlash)) {
            return Ok(Expr::Path(self.parse_abs_location_path()?));
        }
        if self.starts_primary_non_step() {
            let base = self.parse_primary()?;
            let predicates = self.parse_predicates()?;
            let steps = self.parse_trailing_steps()?;
            if predicates.is_empty() && steps.is_empty() {
                return Ok(base);
            }
            return Ok(Expr::Filter {
                base: Box::new(base),
                predicates,
                steps,
            });
        }
        Ok(Expr::Path(LocationPath {
            absolute: false,
            steps: self.parse_rel_steps()?,
        }))
    }

    fn starts_primary_non_step(&self) -> bool {
        match self.peek() {
            Some(Token::LParen | Token::Str(_) | Token::Number(_) | Token::VarRef(_)) => true,
            Some(Token::Name(name)) => {
                matches!(self.peek_at(1), Some(Token::LParen)) && !is_node_type_test(name)
            }
            _ => false,
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, XPathError> {
        match self.peek().cloned() {
            Some(Token::LParen) => {
                self.pos += 1;
                let expr = self.parse_expr()?;
                self.expect(&Token::RParen, "')'")?;
                Ok(expr)
            }
            Some(Token::Str(s)) => {
                self.pos += 1;
                Ok(Expr::StringLit(s))
            }
            Some(Token::Number(n)) => {
                self.pos += 1;
                Ok(Expr::NumberLit(n))
            }
            Some(Token::Name(name)) if matches!(self.peek_at(1), Some(Token::LParen)) => {
                self.pos += 2;
                let mut args = Vec::new();
                if !self.eat(&Token::RParen) {
                    loop {
                        args.push(self.parse_expr()?);
                        if self.eat(&Token::Comma) {
                            continue;
                        }
                        self.expect(&Token::RParen, "')' in function call")?;
                        break;
                    }
                }
                Ok(Expr::FunctionCall { name, args })
            }
            Some(Token::VarRef(name)) => Err(XPathError::syntax(format!(
                "variable '${name}' is not supported"
            ))),
            _ => Err(XPathError::syntax("expected primary expression")),
        }
    }

    fn parse_abs_location_path(&mut self) -> Result<LocationPath, XPathError> {
        let mut steps = Vec::new();
        if self.eat(&Token::DoubleSlash) {
            steps.push(descendant_or_self_step());
            steps.extend(self.parse_rel_steps()?);
        } else if self.eat(&Token::Slash) {
            if self.starts_step() {
                steps.extend(self.parse_rel_steps()?);
            }
        } else {
            return Err(XPathError::syntax("expected '/' or '//'"));
        }
        Ok(LocationPath {
            absolute: true,
            steps,
        })
    }

    fn parse_trailing_steps(&mut self) -> Result<Vec<Step>, XPathError> {
        let mut steps = Vec::new();
        loop {
            if self.eat(&Token::DoubleSlash) {
                steps.push(descendant_or_self_step());
                steps.push(self.parse_step()?);
            } else if self.eat(&Token::Slash) {
                steps.push(self.parse_step()?);
            } else {
                break;
            }
        }
        Ok(steps)
    }

    fn parse_rel_steps(&mut self) -> Result<Vec<Step>, XPathError> {
        let mut steps = vec![self.parse_step()?];
        steps.extend(self.parse_trailing_steps()?);
        Ok(steps)
    }

    fn starts_step(&self) -> bool {
        matches!(
            self.peek(),
            Some(Token::Dot | Token::DoubleDot | Token::At | Token::Star | Token::Name(_))
        )
    }

    fn parse_step(&mut self) -> Result<Step, XPathError> {
        match self.peek() {
            Some(Token::Dot) => {
                self.pos += 1;
                return Ok(Step {
                    axis: Axis::SelfNode,
                    node_test: NodeTest::Node,
                    predicates: Vec::new(),
                });
            }
            Some(Token::DoubleDot) => {
                self.pos += 1;
                return Ok(Step {
                    axis: Axis::Parent,
                    node_test: NodeTest::Node,
                    predicates: Vec::new(),
                });
            }
            _ => {}
        }
        let axis = self.parse_axis()?;
        let node_test = self.parse_node_test()?;
        let predicates = self.parse_predicates()?;
        Ok(Step {
            axis,
            node_test,
            predicates,
        })
    }

    fn parse_axis(&mut self) -> Result<Axis, XPathError> {
        if self.eat(&Token::At) {
            return Ok(Axis::Attribute);
        }
        if let Some(Token::Name(name)) = self.peek().cloned()
            && self.peek_at(1) == Some(&Token::DoubleColon)
        {
            let axis = Axis::from_name(&name)
                .ok_or_else(|| XPathError::syntax(format!("unknown XPath axis '{name}'")))?;
            self.pos += 2;
            return Ok(axis);
        }
        Ok(Axis::Child)
    }

    fn parse_node_test(&mut self) -> Result<NodeTest, XPathError> {
        match self.advance() {
            Some(Token::Star) => Ok(NodeTest::Any),
            Some(Token::Name(name)) => {
                if self.peek() == Some(&Token::LParen) && is_node_type_test(&name) {
                    self.parse_node_type_test(&name)
                } else if let Some(prefix) = name.strip_suffix(":*") {
                    Ok(NodeTest::PrefixWildcard(prefix.to_owned()))
                } else {
                    Ok(NodeTest::Name(name))
                }
            }
            _ => Err(XPathError::syntax("expected node test in XPath step")),
        }
    }

    fn parse_node_type_test(&mut self, name: &str) -> Result<NodeTest, XPathError> {
        self.expect(&Token::LParen, "'('")?;
        let test = match name {
            "node" => NodeTest::Node,
            "text" => NodeTest::Text,
            "comment" => NodeTest::Comment,
            "processing-instruction" => {
                let target = if let Some(Token::Str(s)) = self.peek().cloned() {
                    self.pos += 1;
                    Some(s)
                } else {
                    None
                };
                NodeTest::ProcessingInstruction(target)
            }
            _ => return Err(XPathError::syntax(format!("unknown node test '{name}'"))),
        };
        self.expect(&Token::RParen, "')'")?;
        Ok(test)
    }

    fn parse_predicates(&mut self) -> Result<Vec<Expr>, XPathError> {
        let mut preds = Vec::new();
        while self.eat(&Token::LBracket) {
            preds.push(self.parse_expr()?);
            self.expect(&Token::RBracket, "']'")?;
        }
        Ok(preds)
    }
}

fn is_node_type_test(name: &str) -> bool {
    matches!(name, "node" | "text" | "comment" | "processing-instruction")
}

fn descendant_or_self_step() -> Step {
    Step {
        axis: Axis::DescendantOrSelf,
        node_test: NodeTest::Node,
        predicates: Vec::new(),
    }
}

/// Parse an XPath 1.0 expression string into an AST [`Expr`].
pub(crate) fn parse_xpath(input: &str) -> Result<Expr, XPathError> {
    if input.trim().is_empty() {
        return Err(XPathError::syntax("empty XPath expression"));
    }
    let tokens = tokenize(input)?;
    let mut parser = Parser::new(tokens);
    let expr = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        return Err(XPathError::syntax("unexpected trailing token in XPath"));
    }
    Ok(expr)
}
