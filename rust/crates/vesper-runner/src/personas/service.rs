//! A person's Assistant personas, ported from
//! `server/internal/personas/personas.go` (wiki: Architecture/ADR -
//! Assistant personas). Personas are private: every call takes the
//! [`Owner`] and every query filters on it, so another person's persona is
//! [`AppError::NotFound`].

use std::sync::LazyLock;

use regex::Regex;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secretscan::detect_secret;
use vesper_harness::agentdef::{EFFORTS, HARNESSES, IMAGE_HARNESSES};

use super::character::check_character_svg;
use super::prgates_policy::Policy;
use super::repos::normalize_repos;
use super::store::{self, Persona};
use crate::vmdeps::{PersonaConfig, validate_persona_config};

pub const MAX_PER_PERSON: i32 = 40;
pub const MAX_NAME_RUNES: usize = 60;
pub const MAX_INSTRUCTIONS: usize = 2000;
pub const DEFAULT_COLOR: &str = "#64748b";
pub const DEFAULT_TONE: &str = "neutral";

/// The accepted tone values; each maps to one fixed prompt sentence.
pub const TONES: [&str; 5] = ["neutral", "friendly", "concise", "formal", "playful"];

/// The accepted voice modes.
pub const VOICE_MODES: [&str; 3] = ["off", "popout", "always"];

/// Bounds a voice's delivery direction.
pub const MAX_VOICE_STYLE_RUNES: usize = 200;

const STALE: &str = "the persona changed since you loaded it";
const NAME_TAKEN: &str = "you already have a persona with this name";

// The pattern is a literal; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
static COLOR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").expect("static color regex"));

/// The person whose personas a call may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
}

/// The persona service (Go `personas.Service`).
#[derive(Debug, Clone)]
pub struct Service {
    pub pool: PgPool,
}

/// Creates a persona; `None` fields take the defaults.
#[derive(Debug, Clone, Default)]
pub struct NewInput {
    pub name: String,
    pub tone: Option<String>,
    pub color: Option<String>,
    pub instructions: Option<String>,
    pub is_default: bool,
    /// The structured settings that widen what the persona's chats may do
    /// (`runs.ChatSpec`); `None` is off. `personas` is whether it may propose
    /// new personas, `svg` whether its replies may show SVG images,
    /// `workflows` whether it may propose workflows and edits to them.
    pub code: Option<bool>,
    pub images: Option<bool>,
    pub personas: Option<bool>,
    pub svg: Option<bool>,
    pub workflows: Option<bool>,
    pub connectors: Option<bool>,
    pub repos: Option<Vec<String>>,
    /// The harness that makes this persona's images; `""` (or `None`)
    /// inherits the workspace's choice.
    pub image_engine: Option<String>,
    /// Override Auto for new chats and set the primary model for work
    /// definitions.
    pub default_harness: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    /// An optional sanitized 64×64 animated SVG character.
    pub character_svg: Option<String>,
    /// Whether it may offer up to 3 clickable follow-up prompts after
    /// replies (`None` is true).
    pub suggest_followups: Option<bool>,
    /// Whether its chats get `run_script` (`None` is true).
    pub code_mode: Option<bool>,
    /// Persona-level check-listable PR quality gates.
    pub pr_gates: Option<Policy>,
    /// Persona-level microVM Nix package and runtime capability policy.
    pub vm_deps: Option<PersonaConfig>,
}

/// Edits a persona at `revision`; `None` fields are unchanged.
#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub revision: i32,
    pub name: Option<String>,
    pub tone: Option<String>,
    pub color: Option<String>,
    pub instructions: Option<String>,
    pub code: Option<bool>,
    pub images: Option<bool>,
    pub personas: Option<bool>,
    pub svg: Option<bool>,
    pub workflows: Option<bool>,
    pub connectors: Option<bool>,
    /// Replaces the whole list; existing chats keep the repo they chose.
    pub repos: Option<Vec<String>>,
    /// `""` inherits the workspace's image engine.
    pub image_engine: Option<String>,
    /// Whether it's offered in the chat switcher and the @ menu.
    pub in_chat_list: Option<bool>,
    pub suggest_followups: Option<bool>,
    /// Turns `run_script` on or off for its chats.
    pub code_mode: Option<bool>,
    /// Empty or "auto" clears back to Auto.
    pub default_harness: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    /// How its replies are spoken: off, popout (only in Live Voice) or
    /// always; a provider voice (`""` for the default); a short delivery
    /// direction.
    pub voice_mode: Option<String>,
    pub voice_name: Option<String>,
    pub voice_style: Option<String>,
    pub pr_gates: Option<Policy>,
    pub vm_deps: Option<PersonaConfig>,
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// sqlc's `:one` on a missing row is `pgx.ErrNoRows`, a 500 where the row
/// must exist.
fn must<T>(row: Option<T>) -> Result<T, AppError> {
    row.ok_or_else(|| AppError::internal("no rows in result set"))
}

/// The result of [`resolve_default_model`]: the next harness, model and
/// effort, and whether any of them changed.
struct DefaultModel {
    harness: String,
    model: String,
    effort: String,
    changed: bool,
}

fn resolve_default_model(
    cur_harness: &str,
    cur_model: &str,
    cur_effort: &str,
    in_harness: Option<&str>,
    in_model: Option<&str>,
    in_effort: Option<&str>,
) -> Result<DefaultModel, AppError> {
    let (mut harness, mut model, mut effort) = (
        cur_harness.to_owned(),
        cur_model.to_owned(),
        cur_effort.to_owned(),
    );
    if in_harness.is_some() || in_model.is_some() {
        let h = in_harness.map_or("", str::trim);
        let m = in_model.map_or("", str::trim);
        if m.is_empty() && h.is_empty() {
            harness.clear();
            model.clear();
        } else if m == "auto" {
            if !h.is_empty() {
                return Err(AppError::invalid(
                    "default_model",
                    "cannot combine auto with a specific default_harness",
                ));
            }
            harness.clear();
            model.clear();
        } else if h.is_empty() {
            if cur_harness.is_empty() {
                return Err(AppError::invalid(
                    "default_harness",
                    "is required with default_model",
                ));
            }
            harness = cur_harness.to_owned();
            model = m.to_owned();
        } else if m.is_empty() {
            return Err(AppError::invalid(
                "default_model",
                "is required with default_harness",
            ));
        } else {
            harness = h.to_owned();
            model = m.to_owned();
        }
        if !harness.is_empty() && !HARNESSES.contains(&harness.as_str()) {
            return Err(AppError::invalid(
                "default_harness",
                format!("must be one of {}", HARNESSES.join(", ")),
            ));
        }
        if model.chars().count() > 100 {
            return Err(AppError::invalid(
                "default_model",
                "must be at most 100 characters",
            ));
        }
    }
    if let Some(e) = in_effort {
        let e = e.trim();
        if e.is_empty() || e == "default" {
            effort.clear();
        } else if EFFORTS.contains(&e) {
            effort = e.to_owned();
        } else {
            return Err(AppError::invalid(
                "default_effort",
                format!("must be default, {}", EFFORTS.join(", ")),
            ));
        }
    }
    let changed = harness != cur_harness || model != cur_model || effort != cur_effort;
    Ok(DefaultModel {
        harness,
        model,
        effort,
        changed,
    })
}

/// Accepts `""` (inherit), "auto", an image-capable harness, or "gemini".
fn check_image_engine(engine: Option<&str>) -> Result<(), AppError> {
    match engine {
        None | Some("" | "auto" | "gemini") => Ok(()),
        Some(e) if IMAGE_HARNESSES.contains(&e) => Ok(()),
        Some(_) => Err(AppError::invalid(
            "capabilities.image_engine",
            "must be empty, auto, codex, antigravity or gemini",
        )),
    }
}

fn norm_name(s: &str) -> Result<String, AppError> {
    let s = s.trim();
    let n = s.chars().count();
    if !(1..=MAX_NAME_RUNES).contains(&n) {
        return Err(AppError::invalid(
            "name",
            format!("must be 1–{MAX_NAME_RUNES} characters"),
        ));
    }
    Ok(s.to_owned())
}

fn check_tone(s: &str) -> Result<(), AppError> {
    if !TONES.contains(&s) {
        return Err(AppError::invalid(
            "tone",
            format!("must be one of {}", TONES.join(", ")),
        ));
    }
    Ok(())
}

fn norm_color(s: &str) -> Result<String, AppError> {
    if !COLOR_RE.is_match(s) {
        return Err(AppError::invalid("color", "must be a #rrggbb colour"));
    }
    Ok(s.to_lowercase())
}

fn check_instructions(s: &str) -> Result<(), AppError> {
    if s.chars().count() > MAX_INSTRUCTIONS {
        return Err(AppError::invalid(
            "custom_instructions",
            format!("must be at most {MAX_INSTRUCTIONS} characters"),
        ));
    }
    let kind = detect_secret(&[s]);
    if !kind.is_empty() {
        return Err(AppError::invalid(
            "custom_instructions",
            format!("looks like it contains a {kind}; remove it"),
        ));
    }
    Ok(())
}

/// Maps a lost race on `personas_name` to the 422 the pre-check gives.
fn name_taken(err: sqlx::Error) -> AppError {
    if let Some(pe) = err.as_database_error()
        && pe.code().as_deref() == Some("23505")
        && pe.constraint() == Some("personas_name")
    {
        return AppError::invalid("name", NAME_TAKEN);
    }
    db(err)
}

async fn check_name_free(
    conn: &mut PgConnection,
    o: Owner,
    name: &str,
    except: Option<Uuid>,
) -> Result<(), AppError> {
    if store::persona_name_taken(conn, o.workspace_id, o.user_id, name, except)
        .await
        .map_err(db)?
    {
        return Err(AppError::invalid("name", NAME_TAKEN));
    }
    Ok(())
}

async fn get(conn: &mut PgConnection, o: Owner, id: Uuid) -> Result<Persona, AppError> {
    store::get_persona(conn, id, o.workspace_id, o.user_id)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)
}

/// Takes the owner's persona lock in the caller's transaction, for
/// [`create_locked`]. Take it before any chat row lock: `delete` holds it
/// while it locks the persona's chats.
pub async fn lock_owner(conn: &mut PgConnection, o: Owner) -> Result<(), AppError> {
    store::lock_persona_owner(conn, o.workspace_id, o.user_id)
        .await
        .map_err(db)
}

impl Service {
    /// Opens a transaction holding the owner's persona lock, so default
    /// swaps, the per-person cap and name checks never race.
    async fn begin(
        &self,
        o: Owner,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_owner(&mut tx, o).await?;
        Ok(tx)
    }

    /// The owner's personas: the default first, then most recently used,
    /// then by name.
    pub async fn list(&self, o: Owner) -> Result<Vec<Persona>, AppError> {
        store::list_personas(&self.pool, o.workspace_id, o.user_id)
            .await
            .map_err(db)
    }

    /// One of the owner's personas, or not found.
    pub async fn get(&self, o: Owner, id: Uuid) -> Result<Persona, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        get(&mut conn, o, id).await
    }

    /// The owner's default persona, or `None` for the built-in Assistant.
    pub async fn default(&self, o: Owner) -> Result<Option<Persona>, AppError> {
        store::default_persona(&self.pool, o.workspace_id, o.user_id)
            .await
            .map_err(db)
    }

    /// Adds a persona. With `is_default` it replaces the current default.
    pub async fn create(&self, o: Owner, input: &NewInput) -> Result<Persona, AppError> {
        let mut tx = self.begin(o).await?;
        let out = create_locked(&mut tx, o, input).await?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Edits a persona, checking the revision (stale is a 409). A change to
    /// the name, colour or capabilities re-renders the summary embedded in
    /// its chats, so those chats get `chat.updated`.
    pub async fn update(&self, o: Owner, id: Uuid, p: &Patch) -> Result<Persona, AppError> {
        let mut p = p.clone();
        check_image_engine(p.image_engine.as_deref())?;
        if let Some(mode) = &p.voice_mode
            && !VOICE_MODES.contains(&mode.as_str())
        {
            return Err(AppError::invalid(
                "voice_mode",
                format!("use one of {}", VOICE_MODES.join(", ")),
            ));
        }
        if let Some(name) = &p.voice_name {
            let v = name.trim();
            if v.len() > 60
                || v.chars()
                    .any(|r| !(r.is_ascii_alphanumeric() || r == '-' || r == '_'))
            {
                return Err(AppError::invalid(
                    "voice_name",
                    "pick a voice from the list",
                ));
            }
            p.voice_name = Some(v.to_owned());
        }
        if let Some(style) = &p.voice_style {
            let v = style.trim();
            if v.chars().count() > MAX_VOICE_STYLE_RUNES {
                return Err(AppError::invalid(
                    "voice_style",
                    format!("at most {MAX_VOICE_STYLE_RUNES} characters"),
                ));
            }
            p.voice_style = Some(v.to_owned());
        }
        if let Some(name) = &p.name {
            p.name = Some(norm_name(name)?);
        }
        if let Some(tone) = &p.tone {
            check_tone(tone)?;
        }
        if let Some(color) = &p.color {
            p.color = Some(norm_color(color)?);
        }
        if let Some(instr) = &p.instructions {
            check_instructions(instr)?;
        }
        let pr_gates = p
            .pr_gates
            .as_ref()
            .map(Policy::marshal_json_value)
            .transpose()?;
        // None leaves the list alone; an empty list clears it.
        let repos = p.repos.as_deref().map(normalize_repos).transpose()?;

        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        if cur.revision != p.revision {
            return Err(AppError::conflict(STALE));
        }
        if let Some(name) = &p.name {
            check_name_free(&mut tx, o, name, Some(id)).await?;
        }
        let def = resolve_default_model(
            &cur.default_harness,
            &cur.default_model,
            &cur.default_effort,
            p.default_harness.as_deref(),
            p.default_model.as_deref(),
            p.default_effort.as_deref(),
        )?;
        let (next_harness, next_model, next_effort) = if def.changed {
            (Some(def.harness), Some(def.model), Some(def.effort))
        } else {
            (None, None, None)
        };
        let vm_deps = match &p.vm_deps {
            Some(cfg) => {
                let can_code = p.code.unwrap_or(cur.can_code);
                let clean = validate_persona_config(cfg.clone(), can_code)?;
                Some(serde_json::to_value(clean).map_err(AppError::internal)?)
            }
            None => None,
        };
        let mut out = store::update_persona(
            &mut *tx,
            &store::UpdatePersonaParams {
                id,
                workspace_id: o.workspace_id,
                user_id: o.user_id,
                revision: p.revision,
                name: p.name.clone(),
                tone: p.tone.clone(),
                color: p.color.clone(),
                custom_instructions: p.instructions.clone(),
                can_code: p.code,
                can_generate_images: p.images,
                can_create_personas: p.personas,
                can_create_svgs: p.svg,
                can_create_workflows: p.workflows,
                can_create_connectors: p.connectors,
                repos: repos.clone(),
                in_chat_list: p.in_chat_list,
                suggest_followups: p.suggest_followups,
                code_mode: p.code_mode,
                default_harness: next_harness,
                default_model: next_model,
                default_effort: next_effort,
                voice_mode: p.voice_mode.clone(),
                voice_name: p.voice_name.clone(),
                voice_style: p.voice_style.clone(),
                pr_gates,
                vm_deps,
            },
        )
        .await
        .map_err(name_taken)?
        .ok_or_else(|| AppError::conflict(STALE))?;
        if let Some(engine) = &p.image_engine
            && *engine != out.image_engine
        {
            out = must(
                store::set_persona_image_engine(&mut *tx, id, o.workspace_id, o.user_id, engine)
                    .await
                    .map_err(db)?,
            )?;
        }
        for repo in repos.iter().flatten() {
            store::add_repository_source(&mut *tx, o.workspace_id, o.user_id, "repository", repo)
                .await
                .map_err(db)?;
        }
        if out.name != cur.name
            || out.color != cur.color
            || out.can_code != cur.can_code
            || out.can_generate_images != cur.can_generate_images
            || out.can_create_personas != cur.can_create_personas
            || out.can_create_svgs != cur.can_create_svgs
            || out.can_create_workflows != cur.can_create_workflows
            || out.code_mode != cur.code_mode
        {
            notify_chats(&mut tx, id).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Makes a persona the owner's default (idempotent). The old default is
    /// cleared before the new one is set, in one transaction.
    pub async fn set_default(&self, o: Owner, id: Uuid) -> Result<Persona, AppError> {
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        if cur.is_default {
            tx.commit().await.map_err(db)?;
            return Ok(cur);
        }
        store::clear_default_persona(&mut *tx, o.workspace_id, o.user_id, id)
            .await
            .map_err(db)?;
        let out = must(
            store::mark_default_persona(&mut *tx, id, o.workspace_id, o.user_id)
                .await
                .map_err(db)?,
        )?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Removes a persona and returns the deleted row (its avatar blob is the
    /// caller's to remove). A `Some` revision must match (409 when stale).
    /// Its chats fall back to the built-in Assistant through `ON DELETE SET
    /// NULL`, which fires `chat.updated`. Deleting the default promotes the
    /// most recently used remaining persona; with none left, the built-in
    /// Assistant is the default.
    pub async fn delete(
        &self,
        o: Owner,
        id: Uuid,
        revision: Option<i32>,
    ) -> Result<Persona, AppError> {
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        if revision.is_some_and(|r| r != cur.revision) {
            return Err(AppError::conflict(STALE));
        }
        store::lock_persona_chats(&mut *tx, id).await.map_err(db)?;
        let out = must(
            store::delete_persona(&mut *tx, id, o.workspace_id, o.user_id)
                .await
                .map_err(db)?,
        )?;
        if out.is_default {
            store::promote_default_persona(&mut *tx, o.workspace_id, o.user_id)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Points the persona at an avatar already stored under `key` with the
    /// sniffed content type, or clears it when `key` is `None` (a no-op
    /// without an avatar, so removing is idempotent). Returns the row and
    /// the key it replaced: that blob is the caller's to delete once this
    /// has committed. The owner lock serializes concurrent uploads, so each
    /// replaced key goes to exactly one caller. Its chats get
    /// `chat.updated`, since their embedded summary carries the avatar URL.
    pub async fn set_avatar(
        &self,
        o: Owner,
        id: Uuid,
        key: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<(Persona, Option<String>), AppError> {
        if key.is_none() != content_type.is_none() {
            return Err(AppError::internal(
                "personas: avatar key and content type go together",
            ));
        }
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        if key.is_none() && cur.avatar_key.is_none() && cur.character_svg.is_none() {
            tx.commit().await.map_err(db)?;
            return Ok((cur, None));
        }
        let out = must(
            store::set_persona_avatar(&mut *tx, id, o.workspace_id, o.user_id, key, content_type)
                .await
                .map_err(db)?,
        )?;
        notify_chats(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok((out, cur.avatar_key))
    }

    /// Validates and stores a persona's animated SVG character and updates
    /// or clears its fallback raster avatar (both `key` and `content_type`
    /// `None` clears any old avatar blob). Returns the updated persona and
    /// any replaced avatar blob key for the caller to delete post-commit.
    pub async fn set_character(
        &self,
        o: Owner,
        id: Uuid,
        raw_svg: &str,
        key: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<(Persona, Option<String>), AppError> {
        if key.is_none() != content_type.is_none() {
            return Err(AppError::internal(
                "personas: avatar key and content type go together",
            ));
        }
        let checked = check_character_svg(raw_svg)?;
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        let out = must(
            store::set_persona_character(
                &mut *tx,
                &store::SetPersonaCharacterParams {
                    id,
                    workspace_id: o.workspace_id,
                    user_id: o.user_id,
                    character_svg: checked,
                    set_avatar: true,
                    avatar_key: key.map(str::to_owned),
                    avatar_content_type: content_type.map(str::to_owned),
                },
            )
            .await
            .map_err(db)?,
        )?;
        notify_chats(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok((out, cur.avatar_key))
    }

    /// Attaches a rasterized PNG fallback avatar to a persona that already
    /// has a character SVG, returning any replaced avatar blob key.
    pub async fn set_character_fallback(
        &self,
        o: Owner,
        id: Uuid,
        key: &str,
        content_type: &str,
    ) -> Result<(Persona, Option<String>), AppError> {
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        let Some(svg) = cur.character_svg.clone() else {
            tx.commit().await.map_err(db)?;
            return Ok((cur, None));
        };
        let out = must(
            store::set_persona_character(
                &mut *tx,
                &store::SetPersonaCharacterParams {
                    id,
                    workspace_id: o.workspace_id,
                    user_id: o.user_id,
                    character_svg: svg,
                    set_avatar: true,
                    avatar_key: Some(key.to_owned()),
                    avatar_content_type: Some(content_type.to_owned()),
                },
            )
            .await
            .map_err(db)?,
        )?;
        notify_chats(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok((out, cur.avatar_key))
    }

    /// Removes a persona's animated SVG character and its fallback raster
    /// avatar (idempotent when the persona has no SVG character, leaving any
    /// uploaded photo untouched).
    pub async fn clear_character(
        &self,
        o: Owner,
        id: Uuid,
    ) -> Result<(Persona, Option<String>), AppError> {
        let mut tx = self.begin(o).await?;
        let cur = get(&mut tx, o, id).await?;
        if cur.character_svg.is_none() {
            tx.commit().await.map_err(db)?;
            return Ok((cur, None));
        }
        let out = must(
            store::clear_persona_character(&mut *tx, id, o.workspace_id, o.user_id)
                .await
                .map_err(db)?,
        )?;
        notify_chats(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok((out, cur.avatar_key))
    }
}

/// [`Service::create`] inside the caller's transaction, which must already
/// hold the owner's persona lock ([`lock_owner`]).
pub async fn create_locked(
    conn: &mut PgConnection,
    o: Owner,
    input: &NewInput,
) -> Result<Persona, AppError> {
    check_image_engine(input.image_engine.as_deref())?;
    let def = resolve_default_model(
        "",
        "",
        "",
        input.default_harness.as_deref(),
        input.default_model.as_deref(),
        input.default_effort.as_deref(),
    )?;
    let char_svg = match &input.character_svg {
        Some(svg) if !svg.trim().is_empty() => Some(check_character_svg(svg)?),
        _ => None,
    };
    let name = norm_name(&input.name)?;
    let tone = input.tone.as_deref().unwrap_or(DEFAULT_TONE);
    check_tone(tone)?;
    let color = match &input.color {
        Some(c) => norm_color(c)?,
        None => DEFAULT_COLOR.to_owned(),
    };
    let instr = input.instructions.as_deref().unwrap_or("");
    check_instructions(instr)?;
    let repos = match &input.repos {
        Some(r) => normalize_repos(r)?,
        None => Vec::new(),
    };
    let n = store::count_personas(&mut *conn, o.workspace_id, o.user_id)
        .await
        .map_err(db)?;
    if n >= MAX_PER_PERSON {
        return Err(AppError::invalid(
            "personas",
            format!("you can have at most {MAX_PER_PERSON} personas"),
        ));
    }
    check_name_free(conn, o, &name, None).await?;
    if input.is_default {
        store::clear_default_persona(&mut *conn, o.workspace_id, o.user_id, Uuid::nil())
            .await
            .map_err(db)?;
    }
    let pr_gates = input
        .pr_gates
        .as_ref()
        .map(Policy::marshal_json_value)
        .transpose()?;
    let can_code = input.code == Some(true);
    let vm_deps = match &input.vm_deps {
        Some(cfg) => {
            let clean = validate_persona_config(cfg.clone(), can_code)?;
            Some(serde_json::to_value(clean).map_err(AppError::internal)?)
        }
        None => None,
    };
    let mut out = store::create_persona(
        &mut *conn,
        &store::CreatePersonaParams {
            workspace_id: o.workspace_id,
            user_id: o.user_id,
            name,
            tone: tone.to_owned(),
            color,
            custom_instructions: instr.to_owned(),
            is_default: input.is_default,
            can_code,
            can_generate_images: input.images == Some(true),
            repos: repos.clone(),
            can_create_personas: input.personas == Some(true),
            can_create_svgs: input.svg == Some(true),
            can_create_workflows: input.workflows == Some(true),
            can_create_connectors: input.connectors == Some(true),
            default_harness: def.harness,
            default_model: def.model,
            default_effort: def.effort,
            suggest_followups: input.suggest_followups,
            pr_gates,
            code_mode: input.code_mode,
            vm_deps,
        },
    )
    .await
    .map_err(name_taken)?;
    for repo in &repos {
        store::add_repository_source(&mut *conn, o.workspace_id, o.user_id, "repository", repo)
            .await
            .map_err(name_taken)?;
    }
    if let Some(engine) = input.image_engine.as_deref().filter(|e| !e.is_empty()) {
        out = must(
            store::set_persona_image_engine(&mut *conn, out.id, o.workspace_id, o.user_id, engine)
                .await
                .map_err(name_taken)?,
        )?;
    }
    if let Some(svg) = char_svg {
        out = must(
            store::set_persona_character(
                &mut *conn,
                &store::SetPersonaCharacterParams {
                    id: out.id,
                    workspace_id: o.workspace_id,
                    user_id: o.user_id,
                    character_svg: svg,
                    set_avatar: false,
                    avatar_key: None,
                    avatar_content_type: None,
                },
            )
            .await
            .map_err(name_taken)?,
        )?;
    }
    Ok(out)
}

/// A persona another persona proposes: only the voice, never capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub tone: String,
    pub color: String,
    pub instructions: String,
}

/// Validates and normalizes a proposed persona the way `create` would;
/// empty tone and colour take the defaults.
pub fn check_draft(mut d: Draft) -> Result<Draft, AppError> {
    d.name = norm_name(&d.name)?;
    if d.tone.is_empty() {
        d.tone = DEFAULT_TONE.to_owned();
    }
    check_tone(&d.tone)?;
    if d.color.is_empty() {
        d.color = DEFAULT_COLOR.to_owned();
    }
    d.color = norm_color(&d.color)?;
    d.instructions = d.instructions.trim().to_owned();
    check_instructions(&d.instructions)?;
    Ok(d)
}

/// Keeps each payload well under `pg_notify`'s 8000 byte limit.
const NOTIFY_BATCH: usize = 50;

/// Sends `chat.updated` for every chat using the persona, for changes that
/// alter the embedded summary without writing `chat_sessions` (rename,
/// colour, avatar). Run it inside the writing transaction: NOTIFY is
/// delivered on commit.
pub async fn notify_chats(conn: &mut PgConnection, persona: Uuid) -> Result<(), AppError> {
    let ids = store::persona_chat_ids(&mut *conn, persona)
        .await
        .map_err(db)?;
    for batch in ids.chunks(NOTIFY_BATCH) {
        let batch: Vec<String> = batch.iter().map(Uuid::to_string).collect();
        store::notify_chats_updated(&mut *conn, &batch)
            .await
            .map_err(db)?;
    }
    Ok(())
}

/// Gives a new person the built-in "Assistant" default persona. Does
/// nothing when they already have a default.
pub async fn seed_default(conn: &mut PgConnection, ws: Uuid, user: Uuid) -> Result<(), AppError> {
    store::seed_default_persona(conn, ws, user)
        .await
        .map(|_| ())
        .map_err(db)
}
