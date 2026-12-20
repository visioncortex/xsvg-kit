//! XPath 1.0 element queries over the authored DOM in document order.
mod view;

use std::fmt;
use view::{Budget, View};
use xpath_eval::{
    evaluate, parse_with_prefixes, EvalError, EvaluationContext, Node, NodeKind, Value,
};
use xsvg_dom::{Dom, NodeId};

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const DEFAULT_WORK: usize = 250_000;
const MAX_EXPRESSION_BYTES: usize = 8192;

fn binding(prefix: &str) -> Option<&'static str> {
    match prefix {
        "svg" => Some("http://www.w3.org/2000/svg"),
        "x" => Some("https://xsvg.visioncortex.org"),
        "xml" => Some(XML),
        "xlink" => Some("http://www.w3.org/1999/xlink"),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
pub enum QueryError {
    InvalidExpression(String),
    InvalidContext(NodeId),
    Evaluation(String),
    ExpectedElements,
    QueryLimitExceeded,
}
impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExpression(msg) | Self::Evaluation(msg) => f.write_str(msg),
            Self::InvalidContext(id) => write!(f, "unknown or detached context node {id:?}"),
            Self::ExpectedElements => f.write_str("query must select elements"),
            Self::QueryLimitExceeded => f.write_str("XPath query work limit exceeded"),
        }
    }
}
impl std::error::Error for QueryError {}

pub fn query_elements(
    dom: &Dom,
    xpath: &str,
    context: Option<NodeId>,
) -> Result<Vec<NodeId>, QueryError> {
    query_elements_with_budget(dom, xpath, context, DEFAULT_WORK)
}

/// A fresh work allowance covers indexing, tree navigation, predicates and
/// node-set comparisons. Exhaustion discards the entire result.
pub fn query_elements_with_budget(
    dom: &Dom,
    xpath: &str,
    context: Option<NodeId>,
    work: usize,
) -> Result<Vec<NodeId>, QueryError> {
    if xpath.len() > MAX_EXPRESSION_BYTES {
        return Err(QueryError::QueryLimitExceeded);
    }
    let expr = parse_with_prefixes(xpath, |p| binding(p).is_some())
        .map_err(|e| QueryError::InvalidExpression(e.to_string()))?;
    let view = View::new(dom, Budget::new(work))?;
    let id = context.unwrap_or(dom.doc_node());
    let node = view.node(id).ok_or(QueryError::InvalidContext(id))?;
    let resolve = |p: &str| binding(p).map(str::to_owned);
    let mut ctx = EvaluationContext::new(node);
    ctx.namespaces = Some(&resolve);
    let result = evaluate(&expr, &ctx);
    if !view.budget.spend(0) {
        return Err(QueryError::QueryLimitExceeded);
    }
    let value = result.map_err(|e| match e {
        EvalError::QueryLimitExceeded => QueryError::QueryLimitExceeded,
        e => QueryError::Evaluation(e.to_string()),
    })?;
    let Value::NodeSet(nodes) = value else {
        return Err(QueryError::ExpectedElements);
    };
    nodes
        .into_iter()
        .map(|n| {
            if n.kind() == NodeKind::Element {
                Ok(n.id())
            } else {
                Err(QueryError::ExpectedElements)
            }
        })
        .collect()
}

// Preserve xpath-eval's MIT attribution in distributed Wasm modules as well as
// sources: the evaluator is linked in, from xsvg-xpath-eval.
#[cfg(target_arch = "wasm32")]
#[used]
#[link_section = "license.xpath-eval"]
static XPATH_LICENSE: [u8; include_bytes!("../LICENSE-xpath-eval").len()] =
    *include_bytes!("../LICENSE-xpath-eval");
