//! Graph and plot rich blocks: `graph` (a relationship graph of nodes and edges) and `plot`
//! (math functions of x with slider parameters), the Swift specs in `ChatGraphAndPlotLogic.swift`.
//!
//! Only parsing lives here, including the math expression parser a plot's functions go through.
//! Evaluating an expression runs once per sample while a plot draws, and the graph's force layout
//! is drawing geometry, so both stay with the Swift specs, which rebuild their `MathAST` from the
//! node arena this parser returns.

mod graph;
mod json;
mod math;
mod plot;

pub use graph::{RbGraphEdge, RbGraphNode, RbGraphSpec, parse_rb_graph};
pub use math::{RbMathBinaryOp, RbMathExpression, RbMathNode, parse_rb_math_expression};
pub use plot::{RbPlotFunction, RbPlotParameter, RbPlotSpec, parse_rb_plot};
