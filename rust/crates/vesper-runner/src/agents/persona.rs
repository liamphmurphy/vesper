//! The agent palette and the persona of a work record, ported from
//! `server/internal/agents/persona.go`. Agents and personas are one actor
//! (migration 00134).

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

use super::service::current_spec;
use super::store::Agent;
use crate::personas::store as persona_store;

/// The agent palette (web/styles/tokens.css `--agent-*`, light theme) in
/// `color_index` order: the colour a work record's persona takes, and the
/// hue a persona's runs show.
pub const HUES: [&str; 8] = [
    "#4547c9", "#0b7a6e", "#b42f48", "#1d5fb0", "#8a6100", "#277538", "#a44a18", "#6c3bb8",
];

/// The palette colour for a `color_index` (any integer, wrapped).
pub fn hue_color(i: i32) -> &'static str {
    // HUES has 8 entries, so the index is in 0..8.
    HUES[i.rem_euclid(HUES.len() as i32) as usize]
}

/// Go's `fmt.Sscanf(h, "%02x%02x%02x", &r, &g, &b)`: up to two hex digits
/// per channel, stopping at the first that doesn't scan (the rest stay 0).
fn rgb(h: &str) -> (i32, i32, i32) {
    let mut rest = h.strip_prefix('#').unwrap_or(h);
    let mut out = [0i32; 3];
    for slot in &mut out {
        let n = rest
            .bytes()
            .take(2)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        if n == 0 {
            break;
        }
        *slot = i32::from_str_radix(&rest[..n], 16).unwrap_or(0);
        rest = &rest[n..];
    }
    (out[0], out[1], out[2])
}

/// The `color_index` whose colour is closest to a `#rrggbb` persona colour.
pub fn nearest_hue(color: &str) -> usize {
    let (r, g, b) = rgb(color);
    let mut best = 0;
    let mut best_d = 1i32 << 30;
    for (i, h) in HUES.iter().enumerate() {
        let (hr, hg, hb) = rgb(h);
        let d = (r - hr) * (r - hr) + (g - hg) * (g - hg) + (b - hb) * (b - hb);
        if d < best_d {
            best = i;
            best_d = d;
        }
    }
    best
}

/// Makes the persona of a work record created outside one (the demo seed),
/// owned by `owner`, with the record's id and name ("Name 2"… when the owner
/// already has a persona by that name).
pub async fn give_persona(conn: &mut PgConnection, a: &Agent, owner: Uuid) -> Result<(), AppError> {
    let db = AppError::internal;
    let mut name = a.name.clone();
    let mut n = 2;
    while persona_store::persona_name_taken(&mut *conn, a.workspace_id, owner, &name, None)
        .await
        .map_err(db)?
    {
        if n > 99 {
            return Err(AppError::internal(format!(
                "no free persona name for {}",
                go_quote(&a.name)
            )));
        }
        name = format!("{} {n}", a.name);
        n += 1;
    }
    let (harness, model, effort) = match current_spec(conn, a).await {
        Ok((spec, _)) => {
            let effort = spec.effort().to_owned();
            (spec.harness, spec.model, effort)
        }
        Err(_) => (String::new(), String::new(), String::new()),
    };
    persona_store::create_persona_for_agent(
        &mut *conn,
        a.id,
        a.workspace_id,
        owner,
        &name,
        hue_color(a.color_index),
        &harness,
        &model,
        &effort,
    )
    .await
    .map(|_| ())
    .map_err(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_hue_color_wraps() {
        assert_eq!(hue_color(0), "#4547c9");
        assert_eq!(hue_color(9), "#0b7a6e");
        assert_eq!(hue_color(-1), "#6c3bb8");
    }

    #[test]
    fn agents_nearest_hue() {
        for (i, h) in HUES.iter().enumerate() {
            assert_eq!(nearest_hue(h), i, "{h}");
        }
        assert_eq!(nearest_hue("#b42f49"), 2);
        assert_eq!(rgb("#abc"), (0xab, 0xc, 0));
        assert_eq!(rgb("zz"), (0, 0, 0));
    }
}
