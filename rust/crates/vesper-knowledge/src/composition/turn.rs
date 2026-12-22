//! Bind both streaming previews and settlement to the user message for
//! this turn. A newer question may already be queued in the same chat.
use super::{album_request, allowed, performer, public_term};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_proto::subject::Subject;

#[derive(sqlx::FromRow)]
pub struct VisualTurn {
    session_id: Uuid,
    seq: i64,
    pub question: String,
    web: bool,
}

impl VisualTurn {
    pub async fn load(
        pool: &PgPool,
        workspace: Uuid,
        chat: Uuid,
        turn: Uuid,
    ) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT m.session_id, m.seq, m.body_md AS question,
                (NOT s.local_only AND NOT s.temporary AND NOT s.hidden
                 AND NOT COALESCE(sp.local_only,false)
                 AND NOT EXISTS (SELECT 1 FROM personas p WHERE p.local_only
                    AND p.id IN (m.persona_id,s.speaker_persona_id,s.persona_id,sp.persona_id))
                 AND COALESCE(r.resolved_spec->'harness_options'->>'web_search'='true',false)) AS web
             FROM chat_messages m
             JOIN chat_sessions s ON s.id=m.session_id
             JOIN run_turns t ON t.id=m.run_turn_id
             JOIN runs r ON r.id=t.run_id AND r.workspace_id=s.workspace_id
             LEFT JOIN chat_spaces sp ON sp.id=s.space_id
             WHERE s.workspace_id=$1 AND s.id=$2 AND t.id=$3 AND m.role='user'
               AND m.context_refs='[]'::jsonb AND octet_length(m.body_md)<=1200
               AND NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.message_id=m.id)
             ORDER BY m.seq DESC LIMIT 1",
        )
        .bind(workspace)
        .bind(chat)
        .bind(turn)
        .fetch_optional(pool)
        .await
    }

    pub fn permits_lookup(&self) -> bool {
        self.web && allows_previews(&self.question)
    }

    pub async fn enrich(
        &self,
        pool: &PgPool,
        archive: Option<(&crate::photos::Service, Uuid)>,
        reply: &str,
    ) -> Option<String> {
        if !self.web || !eligible(&self.question) {
            return None;
        }
        let previous = if reply.contains("<Image")
            || reply.contains("<Tracks")
            || album_request(&self.question)
        {
            self.previous_subject(pool).await
        } else {
            None
        };
        super::enrich(archive, &self.question, reply, previous.as_deref()).await
    }

    // Extract one subject locally. Excluded turns break the chain, even
    // if an older question would otherwise have matched.
    async fn previous_subject(&self, pool: &PgPool) -> Option<String> {
        let earlier: Vec<String> = sqlx::query_scalar(
            "SELECT CASE WHEN m.context_refs='[]'::jsonb AND octet_length(m.body_md)<=1200
               AND NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.message_id=m.id)
               AND r.resolved_spec->'harness_options'->>'web_search'='true'
               THEN m.body_md ELSE '' END
             FROM chat_messages m
             LEFT JOIN runs r ON r.id=m.run_id
             WHERE m.session_id=$1 AND m.seq<$2 AND m.role='user'
             ORDER BY m.seq DESC LIMIT 10",
        )
        .bind(self.session_id)
        .bind(self.seq)
        .fetch_all(pool)
        .await
        .ok()?;
        recent_subject(&earlier)
    }
}

fn is_persona_mention(word: &str) -> bool {
    let trimmed = word.trim_start_matches('(').trim_end_matches(')');
    let Some(rest) = trimmed.strip_prefix('@') else {
        return false;
    };
    let handle = rest.trim_end_matches([',', ':', ';', '?', '!']);
    !handle.is_empty()
        && handle.len() <= 32
        && handle
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, '-' | '_'))
}

fn is_prose_slash_word(word: &str) -> bool {
    let token = word
        .trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | ':' | ';' | '?' | '!'))
        .to_ascii_lowercase();
    matches!(
        token.as_str(),
        "and/or" | "either/or" | "indoor/outdoor" | "day/night" | "am/pm" | "24/7" | "w/" | "w/o"
    )
}

// A person can supply an HTTPS page to illustrate. Do not treat words
// inside that URL as authorization for additional semantic searches.
fn allows_previews(q: &str) -> bool {
    !q.trim().is_empty()
        && q.len() <= 1200
        && !q.contains('`')
        && allowed(q)
        && q.split_whitespace().all(|word| {
            (!word.contains('@') || is_persona_mention(word))
                && (!word.contains('/')
                    || is_prose_slash_word(word)
                    || crate::linkpreview::public_image_url(word))
        })
}

pub(super) fn eligible(q: &str) -> bool {
    allows_previews(q)
        && q.split_whitespace()
            .all(|word| !word.contains('/') || is_prose_slash_word(word))
}

fn recent_subject(earlier: &[String]) -> Option<String> {
    earlier.iter().take_while(|q| eligible(q)).find_map(|q| {
        Subject::from_question(q)
            .map(|s| s.title)
            .or_else(|| {
                let name = performer(q).filter(|_| album_request(q))?;
                Subject::from_question(&format!("Who is {name}?")).map(|s| s.title)
            })
            .filter(|name| public_term(q, name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_supplied_web_page_does_not_authorize_automatic_searches() {
        let q = "Show the car from https://example.org/roadster";
        assert!(allows_previews(q));
        assert!(!eligible(q));
        for prompt in [
            "no web https://example.org",
            "open /home/file",
            "inspect rust/Cargo.toml",
            "email a@example.org",
            "check @example.org",
            "No images",
            "offline",
        ] {
            assert!(!allows_previews(prompt), "{prompt}");
        }
        for prompt in [
            "@Iris Tell me about Ashland, Oregon",
            "@Judy, compare Dua Lipa's albums",
            "Plan an indoor/outdoor weekend in Ashland",
            "Places open 24/7 and/or late",
        ] {
            assert!(allows_previews(prompt), "{prompt}");
            assert!(eligible(prompt), "{prompt}");
        }
    }

    #[test]
    fn history_stops_at_private_turns_and_ignores_incidental_names() {
        let earlier = |last: &str| recent_subject(&[last.into(), "Tell me about Dua Lipa".into()]);
        assert_eq!(earlier("When was she born?").as_deref(), Some("Dua Lipa"));
        assert_eq!(
            earlier("Who is Taylor Swift?").as_deref(),
            Some("Taylor Swift")
        );
        for q in [
            "",
            "No web",
            "My email is a@example.org",
            "Confidential notes",
        ] {
            assert_eq!(earlier(q), None);
        }
        for q in [
            "Tell me about my client",
            "I met Alice Jones",
            "compare her albums",
            "Tell me about Project Blue",
        ] {
            assert_eq!(recent_subject(&[q.into()]), None);
        }
    }
}
