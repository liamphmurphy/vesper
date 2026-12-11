//! The self-contained, strict-CSP page WebKit used to animate characters (the reference
//! `PersonaCharacterWebKitParityTests` renders), with the exact `.persona-character` keyframes
//! from `web/app/globals.css`.

use super::{
    SVG_NAMESPACE, ScAttr, ScCharacterState, ScSvgNode, resolve_node_style, safe_hex_color,
    sanitize::sanitize,
};

pub(super) fn render(
    svg: &str,
    color: &str,
    state: ScCharacterState,
    clipped: bool,
    reduce_motion: bool,
) -> Option<String> {
    let tree = sanitize(svg, "pc-").tree?;
    let safe_color = safe_hex_color(color);
    let effective = if reduce_motion {
        ScCharacterState::StaticState
    } else {
        state
    };
    let rendered = serialize_node(&tree, effective);
    let clipped_attr = if clipped {
        " data-pc-clipped=\"true\""
    } else {
        ""
    };
    let reduced_attr = if reduce_motion {
        " data-pc-reduced-motion=\"true\""
    } else {
        ""
    };
    let state_attr = escape_xml(effective.raw_value());
    Some(format!(
        "<!doctype html>
<html>
<head>
<meta charset=\"utf-8\">
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; script-src 'none'; connect-src 'none'; frame-src 'none';\">
<style>
html, body {{ margin: 0; padding: 0; width: 100%; height: 100%; background: transparent; overflow: hidden; }}
.persona-character {{ display: grid; place-items: center; width: 100%; height: 100%; color: {safe_color}; }}
{CHARACTER_CSS}
.persona-character[data-pc-reduced-motion=\"true\"] svg * {{ animation: none !important; transition: none !important; }}
</style>
</head>
<body>
<span aria-hidden=\"true\" class=\"persona-character\" data-pc-state=\"{state_attr}\"{clipped_attr}{reduced_attr}>{rendered}</span>
</body>
</html>"
    ))
}

fn set(attrs: &mut Vec<ScAttr>, name: &str, value: &str) {
    match attrs.iter_mut().find(|a| a.name == name) {
        Some(a) => a.value = value.to_owned(),
        None => attrs.push(ScAttr {
            name: name.to_owned(),
            value: value.to_owned(),
        }),
    }
}

fn serialize_node(node: &ScSvgNode, state: ScCharacterState) -> String {
    if node.tag == "#text" {
        return escape_xml(node.text.as_deref().unwrap_or(""));
    }
    let mut attrs = node.attrs.clone();
    let mut extra_style: Vec<String> = Vec::new();

    if node.path.is_empty() {
        set(&mut attrs, "xmlns", SVG_NAMESPACE);
        set(&mut attrs, "viewBox", "0 0 64 64");
        attrs.retain(|a| a.name != "width" && a.name != "height");
        set(&mut attrs, "aria-hidden", "true");
    } else {
        let resolved = resolve_node_style(&node.attrs, state);
        if let Some(motion) = &resolved.motion {
            set(&mut attrs, "data-pc-motion", motion);
        }
        if resolved.hidden {
            set(&mut attrs, "data-pc-hidden", "true");
            extra_style.push("opacity:0".to_owned());
            extra_style.push("pointer-events:none".to_owned());
        }
        if let Some(origin) = &resolved.transform_origin {
            extra_style.push(format!("transform-origin:{origin}"));
        }
        if let Some(delay) = &resolved.animation_delay {
            extra_style.push(format!("animation-delay:{delay}"));
        }
        if let Some(speed) = &resolved.speed_multiplier {
            extra_style.push(format!("--pc-speed:{speed}"));
        }
    }

    attrs.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = format!("<{}", node.tag);
    for a in &attrs {
        out.push_str(&format!(" {}=\"{}\"", a.name, escape_xml(&a.value)));
    }
    if !extra_style.is_empty() {
        out.push_str(&format!(
            " style=\"{}\"",
            escape_xml(&extra_style.join(";"))
        ));
    }
    if node.children.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        for child in &node.children {
            out.push_str(&serialize_node(child, state));
        }
        out.push_str(&format!("</{}>", node.tag));
    }
    out
}

/// Escapes per character. (The Swift escaped per grapheme, so `"` or `<` followed by a
/// combining mark went out raw; escaping every scalar closes that hole.)
pub(super) fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// `web/app/globals.css`'s `.persona-character` rules, verbatim.
pub(super) const CHARACTER_CSS: &str = r##".persona-character svg { display: block; width: 100%; height: 100%; overflow: visible; }
.persona-character[data-pc-clipped="true"] svg { overflow: hidden; }
.persona-character svg * {
  transform-box: view-box;
  transform-origin: 32px 34px;
  transition: opacity 180ms ease;
}
.persona-character[data-pc-state="static"] svg * { animation: none !important; }
.persona-character [data-pc-motion="breathe"] { animation: pc-breathe calc(4.2s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="float"] { animation: pc-float calc(3.8s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="blink"] { animation: pc-blink calc(5.5s * var(--pc-speed, 1)) infinite; }
.persona-character [data-pc-motion="glance"] { animation: pc-glance calc(2.6s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="tilt"] { animation: pc-tilt calc(3.2s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="nod"] { animation: pc-nod calc(1.8s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="sway"] { animation: pc-sway calc(3.4s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="wag"] { animation: pc-wag calc(2.4s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="wag-fast"] { animation: pc-wag-fast calc(0.65s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="tap"] { animation: pc-tap calc(0.7s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="type"] { animation: pc-type calc(0.42s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="bounce"] { animation: pc-bounce calc(0.95s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="wave"] { animation: pc-wave calc(1.1s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="scan"] { animation: pc-scan calc(1.7s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="orbit"] { animation: pc-orbit calc(2.4s * var(--pc-speed, 1)) linear infinite; }
.persona-character [data-pc-motion="spark"] { animation: pc-spark calc(1.2s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="pulse"] { animation: pc-pulse calc(1.8s * var(--pc-speed, 1)) ease-in-out infinite; }
.persona-character [data-pc-motion="shadow"] { animation: pc-shadow calc(4.2s * var(--pc-speed, 1)) ease-in-out infinite; }
@keyframes pc-breathe { 50% { transform: translateY(-1.2px) scaleY(1.02); } }
@keyframes pc-float { 50% { transform: translateY(-3px) rotate(1.5deg); } }
@keyframes pc-blink { 0%, 44%, 48%, 100% { transform: scaleY(1); opacity: 1; } 46% { transform: scaleY(0.12); opacity: 0.25; } }
@keyframes pc-glance { 0%, 100% { transform: translateX(0); } 25% { transform: translateX(-2px); } 70% { transform: translateX(2px); } }
@keyframes pc-tilt { 0%, 100% { transform: rotate(0deg); } 40%, 60% { transform: rotate(-7deg) translateY(-1px); } }
@keyframes pc-nod { 0%, 100% { transform: translateY(0) rotate(0deg); } 35% { transform: translateY(1.8px) rotate(4deg); } 65% { transform: translateY(-0.5px) rotate(-1deg); } }
@keyframes pc-sway { 0%, 100% { transform: rotate(0deg); } 35% { transform: rotate(-4deg); } 75% { transform: rotate(4deg); } }
@keyframes pc-wag { 0%, 100% { transform: rotate(-6deg); } 50% { transform: rotate(8deg); } }
@keyframes pc-wag-fast { 0%, 100% { transform: rotate(-14deg); } 50% { transform: rotate(16deg); } }
@keyframes pc-tap { 25%, 75% { transform: translateY(-2px) rotate(-2deg); } 50% { transform: translateY(0) rotate(2deg); } }
@keyframes pc-type { 0%, 100% { transform: translateY(0); } 25% { transform: translateY(-1.6px) rotate(-1.5deg); } 75% { transform: translateY(-1.2px) rotate(1.5deg); } }
@keyframes pc-bounce { 0%, 100% { transform: translateY(0) scale(1); } 45% { transform: translateY(-3.5px) scale(1.03); } }
@keyframes pc-wave { 0%, 100% { transform: rotate(0deg); } 25% { transform: rotate(-14deg); } 65% { transform: rotate(10deg); } }
@keyframes pc-scan { 0%, 100% { transform: translateX(-2.5px); } 50% { transform: translateX(2.5px); } }
@keyframes pc-orbit { to { transform: rotate(360deg); } }
@keyframes pc-spark { 0%, 100% { opacity: 1; transform: scale(1); } 50% { opacity: 0.35; transform: scale(0.75) rotate(15deg); } }
@keyframes pc-pulse { 0%, 100% { opacity: 1; transform: scale(1); } 50% { opacity: 0.65; transform: scale(1.07); } }
@keyframes pc-shadow { 50% { opacity: 0.3; transform: scaleX(0.84); } }
@media (prefers-reduced-motion: reduce) {
  .persona-character *, .persona-character svg * { animation: none !important; transition: none !important; }
}"##;
