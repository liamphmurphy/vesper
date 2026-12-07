//! `plot`: up to eight functions of x over a domain, with slider parameters they can use.

use serde_json::Value;

use super::json::{self, Object};
use super::math::{self, RbMathExpression};
use crate::rich_blocks::RbError;

/// Most functions a plot block may list.
const MAX_FUNCTIONS: usize = 8;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPlotSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub x_min: f64,
    pub x_max: f64,
    /// The y range when the block fixes one; None to fit the curves.
    pub y_min: Option<f64>,
    pub y_max: Option<f64>,
    pub functions: Vec<RbPlotFunction>,
    pub parameters: Vec<RbPlotParameter>,
}

/// One function; exactly one of `ast` and `error` is set, so a broken expression shows its
/// error while the block's other functions still draw.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPlotFunction {
    /// The function's position in the block's list.
    pub id: u32,
    pub expr: String,
    pub label: String,
    pub ast: Option<RbMathExpression>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPlotParameter {
    pub name: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

#[uniffi::export]
pub fn parse_rb_plot(source: String) -> Result<RbPlotSpec, RbError> {
    let obj = json::object(&source, "plot")?;
    let raw_funcs = match obj.get("functions").and_then(Value::as_array) {
        Some(a) if !a.is_empty() && a.len() <= MAX_FUNCTIONS => a,
        _ => {
            return Err(RbError::invalid(format!(
                "A plot block needs 1 to {MAX_FUNCTIONS} functions."
            )));
        }
    };

    // `xDomain` wins whenever it's an array, even an unusable one; `domain` is only its alias.
    let x_domain = obj
        .get("xDomain")
        .filter(|v| v.is_array())
        .or_else(|| obj.get("domain"));
    let (x_min, x_max) = domain(x_domain).unwrap_or((-6.0, 6.0));
    let (y_min, y_max) = domain(obj.get("yDomain")).unzip();

    let mut functions = Vec::new();
    for (idx, raw) in raw_funcs.iter().enumerate() {
        let (expr, label) = if let Some(s) = json::trimmed_string(Some(raw)) {
            (s.clone(), s)
        } else if let Some(e) = raw.as_object().and_then(|f| {
            json::trimmed_string(f.get("expr"))
                .or_else(|| json::trimmed_string(f.get("expression")))
        }) {
            let label = raw
                .as_object()
                .and_then(|f| json::trimmed_string(f.get("label")))
                .unwrap_or_else(|| e.clone());
            (e, label)
        } else {
            return Err(RbError::invalid(format!(
                "Function {} needs an 'expr' string.",
                idx + 1
            )));
        };
        let (ast, error) = match math::parse(&expr) {
            Ok(ast) => (Some(ast), None),
            Err(message) => (None, Some(message)),
        };
        functions.push(RbPlotFunction {
            id: idx as u32,
            expr,
            label,
            ast,
            error,
        });
    }

    // With no function left to draw, the block fails so the card shows the first error.
    if functions.iter().all(|f| f.ast.is_none()) {
        let first = functions
            .first()
            .and_then(|f| f.error.clone())
            .unwrap_or_else(|| "No valid mathematical functions.".into());
        return Err(RbError::invalid(first));
    }

    let parameters = obj
        .get("parameters")
        .and_then(Value::as_array)
        .map(|raws| {
            raws.iter()
                .filter_map(|raw| parameter(raw.as_object()?))
                .collect()
        })
        .unwrap_or_default();

    Ok(RbPlotSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        x_min,
        x_max,
        y_min,
        y_max,
        functions,
        parameters,
    })
}

/// A `[lo, hi]` pair of numbers with hi above lo.
fn domain(value: Option<&Value>) -> Option<(f64, f64)> {
    match value?.as_array()?.as_slice() {
        [lo, hi] => {
            let (lo, hi) = (json::double(Some(lo))?, json::double(Some(hi))?);
            (hi > lo).then_some((lo, hi))
        }
        _ => None,
    }
}

/// A slider: a name and a range (default -5…5, skipped unless max is above min), starting at
/// `value` clamped into the range (the middle by default), moving by `step` (at least 0.001,
/// a hundredth of the range by default).
fn parameter(p: &Object) -> Option<RbPlotParameter> {
    let name = json::trimmed_string(p.get("name"))?;
    let lo = json::double(p.get("min")).unwrap_or(-5.0);
    let hi = json::double(p.get("max")).unwrap_or(5.0);
    if hi <= lo {
        return None;
    }
    let value = json::double(p.get("value"))
        .unwrap_or((lo + hi) / 2.0)
        .clamp(lo, hi);
    let step = json::double(p.get("step"))
        .unwrap_or((hi - lo) / 100.0)
        .max(0.001);
    Some(RbPlotParameter {
        name,
        value,
        min: lo,
        max: hi,
        step,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plot(code: &str) -> Result<RbPlotSpec, String> {
        parse_rb_plot(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn isolates_a_bad_expression() {
        let spec = plot(
            r#"{
              "title": "Waves",
              "xDomain": [-6, 6],
              "functions": [
                {"expr": "a*sin(x)", "label": "sine"},
                {"expr": "2 + * 3", "label": "broken"}
              ],
              "parameters": [
                {"name": "a", "value": 1.5, "min": 0, "max": 5, "step": 0.1}
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(spec.title.as_deref(), Some("Waves"));
        assert_eq!(spec.functions.len(), 2);
        assert!(spec.functions[0].ast.is_some());
        assert_eq!(spec.functions[0].error, None);
        assert_eq!(spec.functions[0].label, "sine");
        assert_eq!(spec.functions[1].ast, None);
        assert_eq!(
            spec.functions[1].error.as_deref(),
            Some("Unexpected operator in expression.")
        );
        assert_eq!(spec.functions[1].id, 1);
        assert_eq!(
            spec.parameters,
            [RbPlotParameter {
                name: "a".into(),
                value: 1.5,
                min: 0.0,
                max: 5.0,
                step: 0.1
            }]
        );
    }

    #[test]
    fn reads_domains_strings_and_parameter_defaults() {
        let spec = plot(
            r#"{"domain":[0,10],"yDomain":[-1,1],"functions":[" x^2 ",{"expression":"x"}],
                "parameters":[{"name":"k"},{"name":"bad","min":2,"max":1},{"min":0},
                              {"name":"c","min":0,"max":0.01,"value":9,"step":0}, 3]}"#,
        )
        .unwrap();
        assert_eq!((spec.x_min, spec.x_max), (0.0, 10.0));
        assert_eq!((spec.y_min, spec.y_max), (Some(-1.0), Some(1.0)));
        assert_eq!(spec.functions[0].expr, "x^2");
        assert_eq!(spec.functions[0].label, "x^2");
        assert_eq!(spec.functions[1].label, "x");
        assert_eq!(
            spec.parameters,
            [
                RbPlotParameter {
                    name: "k".into(),
                    value: 0.0,
                    min: -5.0,
                    max: 5.0,
                    step: 0.1
                },
                RbPlotParameter {
                    name: "c".into(),
                    value: 0.01,
                    min: 0.0,
                    max: 0.01,
                    step: 0.001
                },
            ]
        );

        // An unusable xDomain array doesn't fall back to `domain`; a reversed one is ignored.
        let spec =
            plot(r#"{"xDomain":[1],"domain":[0,10],"yDomain":[2,1],"functions":["x"]}"#).unwrap();
        assert_eq!((spec.x_min, spec.x_max), (-6.0, 6.0));
        assert_eq!((spec.y_min, spec.y_max), (None, None));
        let spec = plot(r#"{"xDomain":"wide","domain":[0,10],"functions":["x"]}"#).unwrap();
        assert_eq!((spec.x_min, spec.x_max), (0.0, 10.0));
    }

    #[test]
    fn rejects_bad_blocks() {
        assert_eq!(
            plot(r#"{"functions":[{"expr":"1 + ;"}]}"#).unwrap_err(),
            "Unsupported character ';' in math expression."
        );
        assert_eq!(
            plot("not json").unwrap_err(),
            "This plot block isn't valid JSON."
        );
        assert_eq!(
            plot(r#"{"functions":[]}"#).unwrap_err(),
            "A plot block needs 1 to 8 functions."
        );
        assert_eq!(
            plot(&format!(r#"{{"functions":[{}]}}"#, [r#""x""#; 9].join(","))).unwrap_err(),
            "A plot block needs 1 to 8 functions."
        );
        assert_eq!(
            plot(r#"{"functions":["x",{"label":"no expr"}]}"#).unwrap_err(),
            "Function 2 needs an 'expr' string."
        );
    }
}
