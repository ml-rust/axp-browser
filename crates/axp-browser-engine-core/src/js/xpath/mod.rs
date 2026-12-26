//! XPath 1.0 parser, evaluator over [`crate::dom::SlabDom`], and Web IDL JS bindings.

mod ast;
mod eval;
mod functions;
mod js_api;
mod lexer;
mod parser;
#[cfg(test)]
mod tests;

pub(crate) use js_api::{
    document_create_expression, document_create_ns_resolver, document_evaluate,
    install_xpath_globals, xpath_evaluator_ctor,
};
