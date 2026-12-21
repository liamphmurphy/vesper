//! Narrow local recovery for an explicitly adjustable monthly savings
//! forecast. Never infer an account balance or a promised rate of return.
use super::{LazyLock, Regex, allowed, each_fence};
use vesper_proto::composition::parse;

fn example(q: &str) -> Option<String> {
    static PAYMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:invest|save|deposit|contribute)\s+\$([1-9][0-9]{0,5})\s+(?:a month|per month|monthly)\b").ok()
    });
    if q.len() > 400 || !allowed(q) || q.contains(['`', '%', '/', '@']) {
        return None;
    }
    let amount = PAYMENT.as_ref()?.captures(q)?.get(1)?.as_str();
    // With other figures (including specific rates or years), leave the
    // original assumptions and any custom presentation alone.
    if q.replacen(amount, "", 1).chars().any(|c| c.is_numeric()) {
        return None;
    }
    let lower = q.to_lowercase();
    if ![
        "adjust",
        "slider",
        "interactive",
        "change the time",
        "change the return",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    let max = amount.parse::<u32>().ok()?.checked_mul(4)?.max(2000);
    let guide = include_str!("../../../../../protocol/composable_replies.md");
    let body = guide
        .split_once("For an interactive estimate")?
        .1
        .split_once("```ui\n")?
        .1
        .split_once("\n```")?
        .0;
    let source = body
        .replace("value={500}", &format!("value={{{amount}}}"))
        .replace("max={2000}", &format!("max={{{max}}}"))
        .replace(
            "step={25}",
            if amount.parse::<u32>().ok()?.is_multiple_of(25) {
                "step={25}"
            } else {
                "step={1}"
            },
        );
    Some(format!("```ui\n{source}\n```"))
}

/// Keep the model's working layout. Replace only a broken standalone ui
/// block, or supply the requested controls if the answer was prose only.
pub fn recover_estimate(q: &str, reply: &str) -> Option<String> {
    if reply.trim().is_empty() || reply.len() > 64 * 1024 {
        return None;
    }
    let fallback = example(q)?;
    let lines: Vec<_> = reply.split('\n').collect();
    let mut fences = vec![];
    each_fence(&lines, |info, start, end| {
        fences.push((info[0].eq_ignore_ascii_case("ui"), start, end))
    });
    match fences.as_slice() {
        [] if !reply.contains("```") && !reply.contains("~~~") && !reply.contains("<Slider") => {
            Some(format!("{fallback}\n\n{reply}"))
        }
        [(true, start, end)] => {
            let source = lines[start + 1..*end].join("\n");
            if parse(&source, false).is_ok() {
                return None;
            }
            let mut out = lines;
            out.splice(*start..=*end, [fallback.as_str()]);
            Some(out.join("\n"))
        }
        _ => None,
    }
}

#[test]
fn preserve_assumptions_prose_opt_out_and_other_fences() {
    let q = "What happens if I invest $730 a month? Let me adjust the time and return.";
    let recovered = recover_estimate(q, "An illustration.").unwrap();
    assert!(
        recovered.contains("value={730}")
            && recovered.contains("step={1}")
            && recovered.ends_with("An illustration.")
    );
    assert!(recover_estimate(q, &recovered).is_none());
    let invalid = "Example\n```ui\n<InvestmentCalculator />\n```\nTerms";
    let repaired = recover_estimate(q, invalid).unwrap();
    assert!(
        repaired.starts_with("Example\n")
            && repaired.ends_with("Terms")
            && repaired.contains("<Slider")
    );
    for suffix in [" No graphics", " At 7%", " For 10 years", " text only"] {
        assert!(recover_estimate(&format!("{q}{suffix}"), "Some text").is_none());
    }
    assert!(recover_estimate(q, "```python\nprint(1)\n```").is_none());
}
