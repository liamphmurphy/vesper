//! Port of `server/internal/semantic/rrf.go`: Reciprocal Rank Fusion plus the
//! heading-aware and chat-turn-aware chunkers.
//!
//! Go slices strings at byte offsets and may split a UTF-8 sequence; here every
//! cut moves to the nearest character boundary so the chunks stay valid
//! strings (an ASCII text chunks exactly as in Go).

use std::cmp::Ordering;

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The standard Reciprocal Rank Fusion constant (Cormack et al., 2009).
pub const DEFAULT_RRF_K: f64 = 60.0;

/// One candidate ranked by either lexical search or semantic similarity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RankedId {
    pub id: Uuid,
    pub score: f64,
}

/// One candidate after Reciprocal Rank Fusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FusedId {
    pub id: Uuid,
    pub fused_score: f64,
    /// 1-based, 0 if absent from the lexical results.
    pub lexical_rank: usize,
    /// 1-based, 0 if absent from the semantic results.
    pub semantic_rank: usize,
    pub lexical_score: f64,
    pub semantic_score: f64,
}

/// Compares two floats the way Go's `cmp.Compare` does (NaN sorts first).
pub(crate) fn cmp_f64(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

/// Combines lexical and semantic rankings using Reciprocal Rank Fusion:
/// `RRF(d) = sum_i 1 / (k + rank_i(d))`. Items appearing in both lists
/// naturally outrank single-signal hits, while strong semantic matches with
/// zero lexical overlap still surface cleanly. `k <= 0` means
/// [`DEFAULT_RRF_K`].
///
/// The ranking itself is [`vesper_search::fuse`], the one RRF implementation;
/// this adds the scores the callers show and a deterministic tie order
/// (semantic score, then lexical score, then id).
pub fn fuse_rrf(lexical: &[RankedId], semantic: &[RankedId], k: f64) -> Vec<FusedId> {
    let k = if k <= 0.0 { DEFAULT_RRF_K } else { k };
    let lex_ids: Vec<Uuid> = lexical.iter().map(|r| r.id).collect();
    let sem_ids: Vec<Uuid> = semantic.iter().map(|r| r.id).collect();
    // `fuse` keeps an id's first rank in each list; the score is the one at
    // that rank.
    let score_at = |list: &[RankedId], rank: usize| {
        rank.checked_sub(1)
            .and_then(|i| list.get(i))
            .map_or(0.0, |r| r.score)
    };
    let part = |rank: usize| {
        if rank == 0 {
            0.0
        } else {
            1.0 / (k + rank as f64)
        }
    };
    let mut out: Vec<FusedId> = vesper_search::fuse(&lex_ids, &sem_ids)
        .into_iter()
        .map(|f| FusedId {
            id: f.key,
            // Equals `f.score` at the default k; recomputed for any other.
            fused_score: part(f.keyword_rank) + part(f.semantic_rank),
            lexical_rank: f.keyword_rank,
            semantic_rank: f.semantic_rank,
            lexical_score: score_at(lexical, f.keyword_rank),
            semantic_score: score_at(semantic, f.semantic_rank),
        })
        .collect();
    out.sort_by(|a, b| {
        cmp_f64(b.fused_score, a.fused_score)
            .then_with(|| cmp_f64(b.semantic_score, a.semantic_score))
            .then_with(|| cmp_f64(b.lexical_score, a.lexical_score))
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });
    out
}

/// One embeddable text slice of a document with a human-readable snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub index: usize,
    pub text: String,
    pub snippet: String,
}

/// Largest char boundary at or below `i` (and at most `s.len()`).
fn floor_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Smallest char boundary at or above `i` (and at most `s.len()`).
fn ceil_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

struct Section {
    heading: String,
    text: String,
}

/// Splits a Knowledge page into heading-aware chunks capped at `max_chars`
/// (default 1200) with mild overlap so long documents remain searchable at
/// section granularity without losing title/heading context.
pub fn chunk_markdown(title: &str, body: &str, max_chars: usize, overlap: i64) -> Vec<Chunk> {
    let max_chars = if max_chars == 0 { 1200 } else { max_chars };
    let overlap = if overlap < 0 || overlap as usize >= max_chars / 2 {
        max_chars / 8
    } else {
        overlap as usize
    };
    let title = title.trim();
    let body = body.replace("\r\n", "\n");
    let body = body.trim();
    if body.is_empty() {
        if title.is_empty() {
            return Vec::new();
        }
        return vec![Chunk {
            index: 0,
            text: title.to_owned(),
            snippet: clip_snippet(title, 220),
        }];
    }

    // Split into heading-prefixed sections first.
    let mut sections: Vec<Section> = Vec::new();
    let mut cur_heading = String::new();
    let mut cur_buf = String::new();
    let flush = |sections: &mut Vec<Section>, heading: &str, buf: &mut String| {
        let txt = buf.trim();
        if !txt.is_empty() {
            sections.push(Section {
                heading: heading.to_owned(),
                text: txt.to_owned(),
            });
        }
        buf.clear();
    };
    for line in body.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('#') && trimmed.contains(' ') {
            flush(&mut sections, &cur_heading, &mut cur_buf);
            cur_heading = trimmed.trim_start_matches('#').trim().to_owned();
        }
        cur_buf.push_str(line);
        cur_buf.push('\n');
    }
    flush(&mut sections, &cur_heading, &mut cur_buf);

    let mut chunks: Vec<Chunk> = Vec::new();
    for sec in &sections {
        let mut prefix = title.to_owned();
        if !sec.heading.is_empty() && sec.heading.to_lowercase() != title.to_lowercase() {
            if prefix.is_empty() {
                prefix = sec.heading.clone();
            } else {
                prefix.push_str(" — ");
                prefix.push_str(&sec.heading);
            }
        }
        let text = sec.text.as_str();
        let with_prefix = |t: &str| {
            if prefix.is_empty() {
                t.to_owned()
            } else {
                format!("{prefix}\n{t}")
            }
        };
        if text.len() <= max_chars {
            chunks.push(Chunk {
                index: chunks.len(),
                text: with_prefix(text),
                snippet: clip_snippet(text, 220),
            });
            continue;
        }

        // Split oversized sections on paragraph/line boundaries with overlap.
        let mut start = 0usize;
        while start < text.len() {
            let mut end = floor_boundary(text, start + max_chars);
            if end <= start {
                end = ceil_boundary(text, start + 1);
            }
            if end < text.len() {
                let window = &text[start..end];
                if let Some(br) = window.rfind("\n\n").filter(|&b| b > max_chars / 2) {
                    end = start + br;
                } else if let Some(br) = window.rfind('\n').filter(|&b| b > max_chars / 2) {
                    end = start + br;
                } else if let Some(sp) = window.rfind(' ').filter(|&b| b > max_chars / 2) {
                    end = start + sp;
                }
            }
            let slice = text[start..end].trim();
            if !slice.is_empty() {
                chunks.push(Chunk {
                    index: chunks.len(),
                    text: with_prefix(slice),
                    snippet: clip_snippet(slice, 220),
                });
            }
            if end >= text.len() {
                break;
            }
            let mut next = ceil_boundary(text, end.saturating_sub(overlap));
            if next <= start {
                next = end;
            }
            start = next;
        }
    }
    chunks
}

/// A stable SHA-256 fingerprint combining the model id and the content.
pub fn content_hash(model: &str, text: &str) -> String {
    let mut h = Sha256::new();
    h.update(model.as_bytes());
    h.update([0u8]);
    h.update(text.as_bytes());
    hex::encode(h.finalize())
}

/// One message in a chat transcript fed into [`chunk_chat_transcript`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurnSlice {
    pub seq: i64,
    pub role: String,
    pub body: String,
}

/// Splits a full multi-turn chat transcript into overlapping turn-aware
/// chunks capped at `max_chunks` (default 40) so decisions, debugging details
/// and story/lore discussions across long conversations are searchable.
pub fn chunk_chat_transcript(
    title: &str,
    turns: &[ChatTurnSlice],
    max_chars: usize,
    overlap: i64,
    max_chunks: usize,
) -> Vec<Chunk> {
    let max_chars = if max_chars == 0 { 1200 } else { max_chars };
    let overlap = if overlap < 0 || overlap as usize >= max_chars / 2 {
        max_chars / 8
    } else {
        overlap as usize
    };
    let max_chunks = if max_chunks == 0 { 40 } else { max_chunks };
    let title = title.trim();
    let mut entries: Vec<String> = Vec::new();
    for t in turns {
        let body = t.body.replace("\r\n", "\n");
        let mut body = body.trim().to_owned();
        if body.is_empty() {
            continue;
        }
        let role = if t.role == "assistant" {
            "Assistant"
        } else {
            "User"
        };
        // Keep each message bounded so one massive code dump doesn't crowd out
        // the transcript.
        if body.len() > max_chars * 2 {
            let cut = floor_boundary(&body, max_chars * 2);
            body.truncate(cut);
            body.push('…');
        }
        entries.push(format!("{role}: {body}"));
    }
    if entries.is_empty() {
        if title.is_empty() {
            return Vec::new();
        }
        return vec![Chunk {
            index: 0,
            text: title.to_owned(),
            snippet: clip_snippet(title, 220),
        }];
    }

    let mut chunks: Vec<Chunk> = Vec::new();
    let mut cur = String::new();
    let mut last_entry = String::new();
    let flush = |chunks: &mut Vec<Chunk>, cur: &mut String| {
        let raw = cur.trim().to_owned();
        cur.clear();
        if raw.is_empty() {
            return;
        }
        let full = if title.is_empty() {
            raw.clone()
        } else {
            format!("{title}\n{raw}")
        };
        chunks.push(Chunk {
            index: chunks.len(),
            text: full,
            snippet: clip_snippet(&raw, 220),
        });
    };
    for entry in &entries {
        if !cur.is_empty() && cur.len() + entry.len() + 2 > max_chars {
            flush(&mut chunks, &mut cur);
            if chunks.len() >= max_chunks {
                break;
            }
            // Carry a short tail of the previous entry for conversational
            // continuity across chunks.
            if overlap > 0 && !last_entry.is_empty() {
                let tail = if last_entry.len() > overlap {
                    &last_entry[ceil_boundary(&last_entry, last_entry.len() - overlap)..]
                } else {
                    last_entry.as_str()
                };
                cur.push_str(tail.trim());
            }
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(entry);
        last_entry.clone_from(entry);
    }
    if chunks.len() < max_chunks {
        flush(&mut chunks, &mut cur);
    }
    chunks
}

/// Collapses whitespace and cuts `s` to at most `max_len` bytes at a word
/// boundary, appending an ellipsis when it was shortened.
pub(crate) fn clip_snippet(s: &str, max_len: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() <= max_len {
        return collapsed;
    }
    let mut cut = &collapsed[..floor_boundary(&collapsed, max_len)];
    if let Some(sp) = cut.rfind(' ').filter(|&sp| sp > max_len / 2) {
        cut = &cut[..sp];
    }
    format!("{}…", cut.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `TestFuseRRFRanksDualMatchesFirstAndKeepsSemanticOnlyHits`.
    #[test]
    fn fuse_rrf_ranks_dual_matches_first_and_keeps_semantic_only_hits() {
        let both = Uuid::new_v4();
        let lex_only = Uuid::new_v4();
        let sem_only = Uuid::new_v4();
        let fused = fuse_rrf(
            &[
                RankedId {
                    id: lex_only,
                    score: 1.0,
                },
                RankedId {
                    id: both,
                    score: 0.8,
                },
            ],
            &[
                RankedId {
                    id: sem_only,
                    score: 0.9,
                },
                RankedId {
                    id: both,
                    score: 0.7,
                },
            ],
            DEFAULT_RRF_K,
        );
        assert_eq!(fused.len(), 3);
        assert_eq!(fused[0].id, both, "dual-match item first");
        assert_eq!((fused[0].lexical_rank, fused[0].semantic_rank), (2, 2));
        assert!(
            fused
                .iter()
                .any(|f| f.id == sem_only && f.lexical_rank == 0 && f.semantic_rank == 1),
            "semantic-only hit must survive fusion: {fused:?}"
        );
    }

    /// Port of `TestChunkMarkdownSplitsByHeadings`.
    #[test]
    fn chunk_markdown_splits_by_headings() {
        let body = format!(
            "# Overview\nShort intro.\n\n## Authentication\n{}\n\n## Rollout\nShip gradually.",
            "OAuth token rotation details. ".repeat(50)
        );
        let chunks = chunk_markdown("Security Spec", &body, 400, 60);
        assert!(chunks.len() >= 3, "got {} chunks", chunks.len());
        assert!(
            chunks[0].text.contains("Security Spec"),
            "{}",
            chunks[0].text
        );
    }

    #[test]
    fn chunk_markdown_edge_cases() {
        assert!(chunk_markdown("", "  \n", 0, 0).is_empty());
        let only_title = chunk_markdown(" Title ", "", 0, 0);
        assert_eq!(only_title.len(), 1);
        assert_eq!(only_title[0].text, "Title");
        // Multi-byte text splits on character boundaries.
        let body = "é".repeat(900);
        let chunks = chunk_markdown("T", &body, 400, 60);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.text.starts_with("T\n")));
    }

    #[test]
    fn clip_snippet_collapses_and_cuts_on_words() {
        assert_eq!(clip_snippet("  a \n b  ", 10), "a b");
        let long = "word ".repeat(100);
        let clipped = clip_snippet(&long, 22);
        assert!(clipped.ends_with('…'));
        assert!(clipped.len() <= 22 + '…'.len_utf8());
    }

    #[test]
    fn content_hash_is_stable_and_model_sensitive() {
        assert_eq!(content_hash("m", "x"), content_hash("m", "x"));
        assert_ne!(content_hash("m", "x"), content_hash("n", "x"));
        assert_eq!(content_hash("m", "x").len(), 64);
    }

    /// Port of `TestChunkChatTranscriptMultiTurn`.
    #[test]
    fn chunk_chat_transcript_multi_turn() {
        let turns: Vec<ChatTurnSlice> = (1..=20)
            .map(|i| ChatTurnSlice {
                seq: i,
                role: "user".into(),
                body: format!(
                    "Turn {i} discussing Kubernetes ingress routing and TLS certificates {}",
                    "detail ".repeat(30)
                ),
            })
            .collect();
        let chunks = chunk_chat_transcript("Infra debugging", &turns, 600, 80, 40);
        assert!(chunks.len() >= 3, "got {} chunks", chunks.len());
        assert!(
            chunks[0].text.starts_with("Infra debugging\n"),
            "{}",
            chunks[0].text
        );
    }
}
