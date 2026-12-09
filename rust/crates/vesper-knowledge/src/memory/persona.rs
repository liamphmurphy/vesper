//! Always-loaded persona memory context and markdown rendering, ported from
//! `server/internal/memory/persona.go`.

use std::fmt::Write as _;

use vesper_core::error::AppError;
use vesper_db::models::Memory;

use super::{Owner, Query, Service, TYPE_MOMENT};

/// A persona's own memory loads in full every turn, up to `PERSONA_BUDGET`
/// characters: who it is first, with bodies, then its newest moments as one
/// line each (at most `PERSONA_MOMENTS`, in `PERSONA_MOMENT_BUDGET` bytes).
pub const PERSONA_BUDGET: usize = 12_000;
const PERSONA_MOMENT_BUDGET: usize = 3_000;
const PERSONA_MOMENTS: usize = 30;
const PERSONA_FETCH: i64 = 200;

impl Service {
    /// Returns the live entries of `owner.persona_id`'s own memory to load
    /// into a chat (who it is first, then moments newest first) and how many
    /// live entries it has in all.
    pub async fn persona_context(&self, owner: &Owner) -> Result<(Vec<Memory>, usize), AppError> {
        let Some(persona_id) = owner.persona_id else {
            return Ok((Vec::new(), 0));
        };
        let o = owner.persona(persona_id);
        let rows: Vec<Memory> = sqlx::query_as(
            "SELECT * FROM memories
             WHERE workspace_id = $1 AND user_id = $2 AND persona_id = $3 AND superseded_by IS NULL
             ORDER BY (type = 'moment'), CASE WHEN type = 'moment' THEN created_at ELSE updated_at END DESC, id DESC
             LIMIT $4",
        )
        .bind(o.workspace_id)
        .bind(o.user_id)
        .bind(persona_id)
        .bind(PERSONA_FETCH)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let total = self.count(&o, &Query::default()).await?;
        Ok((rows, total))
    }
}

/// Renders a persona's own memory for its chat's context, within
/// [`PERSONA_BUDGET`], saying how many entries didn't fit. `entries` come from
/// [`Service::persona_context`].
pub fn persona_markdown(entries: &[Memory], total: usize) -> String {
    if total == 0 {
        return "Nothing remembered yet.\n".to_string();
    }

    let mut moments = String::new();
    let mut shown = 0usize;
    for m in entries {
        if m.r#type != TYPE_MOMENT || shown >= PERSONA_MOMENTS {
            continue;
        }
        let date = m.created_at.format("%Y-%m-%d");
        let mut line = format!("- {date} `{}` {}", m.id, m.title);
        if !m.summary.is_empty() {
            line.push_str(": ");
            line.push_str(&m.summary);
        }
        line.push('\n');
        if moments.len() + line.len() > PERSONA_MOMENT_BUDGET {
            break;
        }
        moments.push_str(&line);
        shown += 1;
    }

    let mut self_buf = String::new();
    let mut left = PERSONA_BUDGET.saturating_sub(moments.len());
    for m in entries {
        if m.r#type == TYPE_MOMENT {
            continue;
        }
        let mut head = format!("#### {}\n\n`{}` [{}]", m.title, m.id, m.r#type);
        if !m.summary.is_empty() {
            head.push(' ');
            head.push_str(&m.summary);
        }
        let mut block = if m.body.is_empty() {
            format!("{head}\n\n")
        } else {
            format!("{head}\n\n{}\n\n", m.body)
        };
        if block.len() > left {
            // Too long to load whole: the title and summary still say it's there.
            block = format!("{head} (body not loaded: read_memory)\n\n");
            if block.len() > left {
                continue;
            }
        }
        self_buf.push_str(&block);
        left -= block.len();
        shown += 1;
    }

    let mut out = String::new();
    if !self_buf.is_empty() {
        out.push_str("### Who you are\n\n");
        out.push_str(&self_buf);
    }
    if !moments.is_empty() {
        out.push_str(
            "### Shared moments\n\nNewest first, title and summary only; read_memory(id) opens one.\n\n",
        );
        out.push_str(&moments);
        out.push('\n');
    }
    if total > shown {
        let _ = writeln!(
            out,
            "{} more of your entries aren't loaded here; search_memory with about: \"persona\" finds them.",
            total - shown
        );
    }
    out
}
