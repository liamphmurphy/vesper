//! Local controls share the parent card's numeric state. No action leaves the reply.
use super::*;

impl View<'_> {
    pub(super) fn input(&self, n: &Part) -> Div {
        let id = n.id;
        let label = n.get("label");
        if n.tag == "Reset" {
            let text = if label.is_empty() { "Reset" } else { label };
            return row().child(
                chip(("reset", id), text.to_owned(), false, self.state, |s| {
                    s.ui_values.clear();
                    s.ui_reset = s.ui_reset.wrapping_add(1);
                })
                .ghost()
                .debug_selector(move || format!("ui-reset-{id}")),
            );
        }
        let key = n.get("bind");
        let Some(&current) = self.values.get(key) else {
            return self.unavailable(label, "Control");
        };
        let set = |value: f64| {
            let key = key.to_owned();
            move |s: &mut State| {
                s.ui_values.insert(key.clone(), value);
            }
        };
        let name = if label.is_empty() { key } else { label };
        let base = row().justify_between().child(muted(name.to_owned()));
        match n.tag.as_str() {
            "Toggle" => {
                let active = current == 1.;
                let text = if active { "✓ On" } else { "Off" };
                base.child(
                    chip(
                        ("toggle", id),
                        text,
                        active,
                        self.state,
                        set(if active { 0. } else { 1. }),
                    )
                    .accessibility_label(format!("{name}, {text}"))
                    .debug_selector(move || format!("ui-toggle-{id}")),
                )
            }
            "Choice" => {
                let mut choices = row().gap_1();
                for (i, opt) in n.children.iter().enumerate() {
                    let Some(v) = ui::option_value(opt) else {
                        continue;
                    };
                    let text = opt.get("label");
                    let selected = v == current;
                    let status = if selected { ", selected" } else { "" };
                    let button = chip(
                        ("choice", i),
                        if selected {
                            format!("✓ {text}")
                        } else {
                            text.into()
                        },
                        selected,
                        self.state,
                        set(v),
                    )
                    .accessibility_label(format!("{name}, {text}{status}"))
                    .tooltip(text.to_owned())
                    .debug_selector(move || format!("ui-choice-{id}-{i}"));
                    choices = choices.child(button);
                }
                base.child(choices)
            }
            _ => {
                let Some(range) = ui::Range::read(n) else {
                    return self.unavailable(label, "Stepper");
                };
                let button = |by: f64, text: &'static str, action: &'static str| {
                    let next = range.snap(current + by * range.step);
                    let hint = format!("{action} {name}");
                    chip((action, id), text, false, self.state, set(next))
                        .disabled(next == current)
                        .accessibility_label(hint.clone())
                        .tooltip(hint)
                        .debug_selector(move || format!("ui-step-{id}-{action}"))
                };
                base.child(
                    row()
                        .child(button(-1., "−", "Decrease"))
                        .child(strong(formatted(n, current)).min_w(px(36.)).text_center())
                        .child(button(1., "+", "Increase")),
                )
            }
        }
    }
}
