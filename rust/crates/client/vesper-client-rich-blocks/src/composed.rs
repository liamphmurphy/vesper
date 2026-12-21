//! Local, per-reply interaction. The expression language has no general
//! function dispatch, object access, network or user-defined loops.
mod visuals;
use std::collections::BTreeMap;
pub use vesper_proto::composition::{Document, Node, Resource, parse};
pub use visuals::visual_source;

pub type Values = BTreeMap<String, f64>;

#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

impl Range {
    pub fn read(n: &Node) -> Option<Self> {
        let number = |name| finite(n.get(name).parse().ok()?);
        let (min, max) = (number("min")?, number("max")?);
        let step = if n.get("step").is_empty() {
            1.
        } else {
            number("step")?
        };
        (max > min
            && min.abs() <= 1e12
            && max.abs() <= 1e12
            && (min as f32) < (max as f32)
            && (step as f32) > 0.
            && step > 0.
            && step <= max - min
            && (max - min) / step <= 1e6)
            .then_some(Self { min, max, step })
    }

    pub fn snap(&self, v: f64) -> f64 {
        (self.min + ((v - self.min) / self.step).round() * self.step).clamp(self.min, self.max)
    }
}

/// A small model can substitute the starting number into every formula.
/// Never suggest that a control will update a result when nothing reads it.
pub fn unlinked_controls(doc: &Document) -> std::collections::BTreeSet<usize> {
    use std::collections::BTreeSet;
    let mut reads = BTreeSet::new();
    let mut controls = Vec::new();
    doc.root.walk(&mut |n| {
        let fields: &[&str] = match n.tag.as_str() {
            "Choice" | "Stepper" | "Toggle" | "Slider" => {
                controls.push((n.id, n.get("bind").to_owned()));
                return;
            }
            "When" => &["bind"],
            "Metric" => &["value"],
            "Rating" => &["value", "max"],
            "Chart" => &["data"],
            "Series" => &["values", "points"],
            _ => return,
        };
        for key in fields {
            for name in n
                .get(key)
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            {
                if name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                    reads.insert(name.to_owned());
                }
            }
        }
    });
    controls
        .into_iter()
        .filter_map(|(id, key)| (!reads.contains(&key)).then_some(id))
        .collect()
}

pub fn option_value(n: &Node) -> Option<f64> {
    finite(n.get("value").parse().ok()?)
}

pub fn initial(doc: &Document) -> Result<Values, String> {
    let mut values = Values::new();
    let mut controls = std::collections::BTreeSet::new();
    let mut bad = false;
    doc.root.walk(&mut |n| match n.tag.as_str() {
        "State" => {
            let name = n.get("name");
            if let Some(v) = option_value(n)
                && name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !matches!(name, "balance" | "projection")
            {
                bad |= values.insert(name.to_owned(), v).is_some();
            } else {
                bad = true;
            }
        }
        "Slider" | "Stepper" | "Toggle" | "Choice" => {
            bad |= !controls.insert(n.get("bind").to_owned());
        }
        _ => (),
    });
    if bad || controls.iter().any(|key| !values.contains_key(key)) {
        return Err("Declare each numeric state once and bind at most one control to it".into());
    }
    doc.root.walk(&mut |n| {
        if n.tag == "When" {
            bad |= !values.contains_key(n.get("bind"))
                || n.get("equals").parse().ok().and_then(finite).is_none();
            return;
        }
        let Some(v) = values.get_mut(n.get("bind")) else {
            return;
        };
        match n.tag.as_str() {
            "Slider" | "Stepper" => match Range::read(n) {
                Some(range) => *v = range.snap(*v),
                None => bad = true,
            },
            "Toggle" => bad |= !matches!(*v, 0. | 1.),
            "Choice" => {
                let mut seen = Vec::new();
                for opt in &n.children {
                    if let Some(value) = option_value(opt)
                        && !opt.get("label").trim().is_empty()
                        && !seen.contains(&value)
                    {
                        seen.push(value);
                    } else {
                        bad = true;
                    }
                }
                bad |= !(2..=8).contains(&seen.len()) || !seen.contains(v);
            }
            _ => (),
        }
    });
    if bad {
        Err("Check control bounds, toggle values, choice options and When conditions".into())
    } else {
        Ok(values)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub paid: f64,
    pub total: f64,
}

fn balance(d: f64, y: f64, r: f64) -> Option<f64> {
    if !(0.0..=1e6).contains(&d)
        || !(0.0..=100.).contains(&y)
        || y.fract() != 0.
        || !(0.0..=50.).contains(&r)
    {
        return None;
    }
    let rate = r / 1200.;
    finite(if rate == 0. {
        d * y * 12.
    } else {
        d * (12. * y * rate.ln_1p()).exp_m1() / rate
    })
}

struct Calc<'a> {
    input: &'a str,
    vars: &'a Values,
    budget: u8,
}

impl Calc<'_> {
    fn take(&mut self, s: &str) -> bool {
        if let Some(rest) = self.input.trim_start().strip_prefix(s) {
            self.input = rest;
            true
        } else {
            false
        }
    }

    fn arguments(&mut self) -> Option<(f64, f64, f64)> {
        self.take("(").then_some(())?;
        let d = self.expr(0)?;
        self.take(",").then_some(())?;
        let y = self.expr(0)?;
        self.take(",").then_some(())?;
        let r = self.expr(0)?;
        self.take(")").then_some((d, y, r))
    }

    fn expr(&mut self, precedence: u8) -> Option<f64> {
        self.budget = self.budget.checked_sub(1)?;
        self.input = self.input.trim_start();
        let mut value = if self.take("(") {
            let v = self.expr(0)?;
            self.take(")").then_some(v)?
        } else if self.take("-") {
            -self.expr(3)?
        } else {
            let len = self
                .input
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
                .count();
            let (word, rest) = self.input.split_at(len);
            self.input = rest;
            if word == "balance" {
                let (d, y, r) = self.arguments()?;
                balance(d, y, r)?
            } else if word.starts_with(|c: char| c.is_ascii_digit()) {
                finite(word.parse().ok()?)?
            } else {
                *self.vars.get(word)?
            }
        };
        loop {
            value = finite(if precedence < 2 && self.take("*") {
                value * self.expr(2)?
            } else if precedence < 2 && self.take("/") {
                value / self.expr(2)?
            } else if precedence < 1 && self.take("+") {
                value + self.expr(1)?
            } else if precedence < 1 && self.take("-") {
                value - self.expr(1)?
            } else {
                return finite(value);
            })?;
        }
    }
}

pub fn eval(input: &str, vars: &Values) -> Option<f64> {
    let mut calc = Calc {
        input,
        vars,
        budget: 64,
    };
    let value = calc.expr(0)?;
    calc.input.trim().is_empty().then_some(value)
}

pub fn projection(input: &str, vars: &Values) -> Option<Vec<Point>> {
    let mut calc = Calc {
        input,
        vars,
        budget: 64,
    };
    calc.take("projection").then_some(())?;
    let (d, y, r) = calc.arguments()?;
    balance(d, y, r)?;
    if !calc.input.trim().is_empty() || y < 1. {
        return None;
    }
    (0..=y as usize)
        .map(|year| {
            Some(Point {
                paid: d * 12. * year as f64,
                total: balance(d, year as f64, r)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_literal_or_similar_name_cannot_drive_a_stepper() {
        for (series, unlinked) in [("9*4", true), ("rides_extra*4", true), ("rides*4", false)] {
            let body = format!(
                r#"<State name="rides" value={{9}}/><Stepper bind="rides" min={{1}} max={{10}}/><Chart type="bar" categories="Tickets,Pass"><Series values="{series},48"/></Chart>"#
            );
            let doc = parse(&body, false).unwrap();
            assert_eq!(unlinked_controls(&doc).contains(&2), unlinked);
        }
    }

    #[test]
    fn controls_require_finite_distinct_values_and_an_unambiguous_binding() {
        let state = r#"<State name="n" value={1}/>"#;
        let check = |s: &str| initial(&parse(&format!("{state}{s}"), false).unwrap());
        assert_eq!(check(r#"<Choice bind="n"><Option label="One" value={1}/><Option label="Two" value={2}/></Choice><When bind="n" equals={1}>Yes</When>"#).unwrap()["n"],1.);
        for bad in [
            r#"<Choice bind="n"><Option label="One" value={1}/><Option label="Two" value={1}/></Choice>"#,
            r#"<Toggle bind="n"/><Stepper bind="n" min={0} max={10}/>"#,
            r#"<When bind="n" equals={inf}>x</When>"#,
            r#"<Toggle bind="unknown"/>"#,
            r#"<Stepper bind="n" min={0} max={10} step={0}/>"#,
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn updates_are_local_bounded_and_match_monthly_compounding() {
        let doc = parse(
            r#"<State name="d" value={500}/><Slider bind="d" min={0} max={2000} step={25}/>"#,
            false,
        )
        .unwrap();
        let mut v = initial(&doc).unwrap();
        let points = projection("projection(d,20,6)", &v).unwrap();
        assert_eq!(points[20].paid, 120000.);
        assert_eq!(points[20].total.round(), 231020.);
        assert_eq!(
            eval("balance(d,20,6) - d*20*12", &v).unwrap().round(),
            111020.
        );
        v.insert("d".into(), 100.);
        assert_eq!(eval("balance(d, (2+3)*4, 0)", &v), Some(24000.));
        assert_eq!(initial(&doc).unwrap()["d"], 500.);
        for bad in [
            "alert(1)",
            "1/0",
            "balance(d,1.5,0)",
            "1;d",
            "d.x",
            "1e999",
            "balance(1,101,0)",
            &"-".repeat(500),
        ] {
            assert_eq!(eval(bad, &v), None);
        }
    }
}
