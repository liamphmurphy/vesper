//! A persona's PR quality gate policy: a partial port of
//! `server/internal/prgates/policy.go`, just the `Policy` type with its JSON
//! shape, presets and `Normalize`, which personas run before storing a policy
//! (`MarshalJSONBytes`). The gate catalog, evaluators, repo configuration and
//! prompt rendering stay in Go until `prgates` itself is ported.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use vesper_core::error::AppError;

pub const PRESET_OFF: &str = "off";
pub const PRESET_FAST: &str = "fast";
pub const PRESET_STANDARD: &str = "standard";
pub const PRESET_STRICT: &str = "strict";
pub const PRESET_CUSTOM: &str = "custom";

pub const DEFAULT_MAX_TITLE_LENGTH: i64 = 72;
pub const DEFAULT_MAX_CHANGED_LINES: i64 = 600;
pub const DEFAULT_MAX_CHANGED_FILES: i64 = 15;
pub const DEFAULT_MAX_REMEDIATION_ATTEMPTS: i64 = 2;

pub const MIN_TITLE_LENGTH: i64 = 20;
pub const MAX_TITLE_LENGTH: i64 = 200;
pub const MIN_CHANGED_LINES: i64 = 20;
pub const MAX_CHANGED_LINES: i64 = 20000;
pub const MIN_CHANGED_FILES: i64 = 1;
pub const MAX_CHANGED_FILES: i64 = 500;
pub const MIN_REMEDIATION_ATTEMPTS: i64 = 1;
pub const MAX_REMEDIATION_ATTEMPTS_LIMIT: i64 = 5;

/// Checked in PR bodies when `pr_contract` is on and `required_sections` is
/// omitted.
pub const DEFAULT_REQUIRED_SECTIONS: [&str; 4] = ["Problem", "Change", "Verification", "Risk"];

/// Run modes: whether a persona runs its gates without asking first. Empty
/// means [`RUN_MODE_ALWAYS`].
pub const RUN_MODE_ALWAYS: &str = "always";
pub const RUN_MODE_ASK: &str = "ask";

/// The accepted preset names.
pub const VALID_PRESETS: [&str; 5] = [
    PRESET_OFF,
    PRESET_FAST,
    PRESET_STANDARD,
    PRESET_STRICT,
    PRESET_CUSTOM,
];

/// The number of check-listable gates (Go `TotalGates`).
pub const TOTAL_GATES: usize = 10;

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// A persona's check-listable PR quality gate configuration (Go
/// `prgates.Policy`). Fields serialize in Go's order with Go's `omitempty`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Policy {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preset: String,

    // Tier 1: structural & scope gates.
    #[serde(skip_serializing_if = "is_false")]
    pub pr_contract: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required_sections: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_title_length: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub clean_worktree: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub diff_budget: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_changed_lines: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_changed_files: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_exempt: Option<bool>,
    #[serde(skip_serializing_if = "is_false")]
    pub test_paired: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub no_secrets_and_patterns: bool,

    // Tier 2: independent runner verification gates.
    #[serde(skip_serializing_if = "is_false")]
    pub build: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub lint: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub tests: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub codegen_sync: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub no_unwired_exports: bool,

    // Enforcement & automatic remediation on gate failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_auto_push: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_override: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_remediate: Option<bool>,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_remediation_attempts: i64,

    /// [`RUN_MODE_ASK`] when the persona asks before running `run_pr_gates`;
    /// empty or [`RUN_MODE_ALWAYS`] runs them unless the person says to skip.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub run_mode: String,
}

fn default_sections() -> Vec<String> {
    DEFAULT_REQUIRED_SECTIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

/// The canonical policy for a named preset (Go `PresetPolicy`); unknown
/// names give the Off policy.
pub fn preset_policy(preset: &str) -> Policy {
    let base = Policy {
        required_sections: default_sections(),
        max_title_length: DEFAULT_MAX_TITLE_LENGTH,
        max_changed_lines: DEFAULT_MAX_CHANGED_LINES,
        max_changed_files: DEFAULT_MAX_CHANGED_FILES,
        draft_exempt: Some(true),
        block_auto_push: Some(true),
        require_override: Some(true),
        auto_remediate: Some(true),
        max_remediation_attempts: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
        ..Policy::default()
    };
    match preset.trim().to_lowercase().as_str() {
        PRESET_FAST => Policy {
            preset: PRESET_FAST.to_owned(),
            pr_contract: true,
            clean_worktree: true,
            no_secrets_and_patterns: true,
            ..base
        },
        PRESET_STANDARD => Policy {
            preset: PRESET_STANDARD.to_owned(),
            pr_contract: true,
            clean_worktree: true,
            diff_budget: true,
            test_paired: true,
            no_secrets_and_patterns: true,
            build: true,
            lint: true,
            tests: true,
            ..base
        },
        PRESET_STRICT => Policy {
            preset: PRESET_STRICT.to_owned(),
            pr_contract: true,
            clean_worktree: true,
            diff_budget: true,
            max_changed_lines: 400,
            max_changed_files: 12,
            test_paired: true,
            no_secrets_and_patterns: true,
            build: true,
            lint: true,
            tests: true,
            codegen_sync: true,
            no_unwired_exports: true,
            ..base
        },
        _ => Policy {
            preset: PRESET_OFF.to_owned(),
            ..base
        },
    }
}

/// Go's `UnmarshalJSON`: when a built-in preset (fast, standard, strict) is
/// named alongside a subset of fields, the preset is expanded first and only
/// the keys present in the JSON are overlaid. Keys match case-insensitively,
/// as `encoding/json` does; a `null` clears a pointer or slice field and
/// leaves any other field alone.
impl<'de> Deserialize<'de> for Policy {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let obj = match Value::deserialize(d)? {
            Value::Null => return Ok(Policy::default()),
            Value::Object(m) => m,
            other => {
                return Err(D::Error::custom(format!(
                    "json: cannot unmarshal {} into Go value of type prgates.Policy",
                    json_kind(&other)
                )));
            }
        };
        let preset = match field(&obj, "preset") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => {
                return Err(D::Error::custom(format!(
                    "json: cannot unmarshal {} into Go struct field .preset of type string",
                    json_kind(other)
                )));
            }
        };
        let mut p = match preset.trim().to_lowercase().as_str() {
            PRESET_FAST | PRESET_STANDARD | PRESET_STRICT => preset_policy(&preset),
            _ => Policy::default(),
        };
        p.overlay(&obj).map_err(D::Error::custom)?;
        Ok(p)
    }
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The value for a struct field: an exact key wins, else a case-insensitive
/// match, like `encoding/json`.
fn field<'a>(obj: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    obj.get(name).or_else(|| {
        obj.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    })
}

impl Policy {
    fn overlay(&mut self, obj: &Map<String, Value>) -> Result<(), String> {
        fn val<T: serde::de::DeserializeOwned>(name: &str, v: &Value) -> Result<T, String> {
            serde_json::from_value(v.clone()).map_err(|e| format!("pr_gates.{name}: {e}"))
        }
        macro_rules! plain {
            ($($name:ident),*) => {$(
                if let Some(v) = field(obj, stringify!($name)) {
                    if !v.is_null() {
                        self.$name = val(stringify!($name), v)?;
                    }
                }
            )*};
        }
        macro_rules! nullable {
            ($($name:ident),*) => {$(
                if let Some(v) = field(obj, stringify!($name)) {
                    self.$name = if v.is_null() { Default::default() } else { val(stringify!($name), v)? };
                }
            )*};
        }
        plain!(
            preset,
            pr_contract,
            max_title_length,
            clean_worktree,
            diff_budget,
            max_changed_lines,
            max_changed_files,
            test_paired,
            no_secrets_and_patterns,
            build,
            lint,
            tests,
            codegen_sync,
            no_unwired_exports,
            max_remediation_attempts,
            run_mode
        );
        nullable!(
            draft_exempt,
            block_auto_push,
            require_override,
            auto_remediate
        );
        match field(obj, "required_sections") {
            None => {}
            Some(Value::Null) => self.required_sections.clear(),
            Some(Value::Array(items)) => {
                // Go decodes a JSON null element of a []string as "".
                self.required_sections = items
                    .iter()
                    .map(|v| match v {
                        Value::Null => Ok(String::new()),
                        Value::String(s) => Ok(s.clone()),
                        other => Err(format!(
                            "pr_gates.required_sections: cannot unmarshal {} into string",
                            json_kind(other)
                        )),
                    })
                    .collect::<Result<_, _>>()?;
            }
            Some(other) => {
                return Err(format!(
                    "pr_gates.required_sections: cannot unmarshal {} into []string",
                    json_kind(other)
                ));
            }
        }
        Ok(())
    }

    /// Normalizes and marshals the policy for the `pr_gates` jsonb column
    /// (Go `MarshalJSONBytes`).
    pub fn marshal_json_value(&self) -> Result<Value, AppError> {
        let mut p = self.clone();
        p.normalize()?;
        serde_json::to_value(&p).map_err(AppError::internal)
    }

    /// Fills defaults, validates bounds and reconciles `preset` with the
    /// enabled checkboxes (Go `Normalize`).
    pub fn normalize(&mut self) -> Result<(), AppError> {
        self.run_mode = self.run_mode.trim().to_lowercase();
        if !self.run_mode.is_empty()
            && self.run_mode != RUN_MODE_ALWAYS
            && self.run_mode != RUN_MODE_ASK
        {
            return Err(AppError::invalid(
                "pr_gates.run_mode",
                format!("must be {RUN_MODE_ALWAYS} or {RUN_MODE_ASK}"),
            ));
        }
        let mut preset = self.preset.trim().to_lowercase();
        if preset.is_empty() {
            preset = if self.any_enabled() {
                PRESET_CUSTOM
            } else {
                PRESET_OFF
            }
            .to_owned();
        }
        if !VALID_PRESETS.contains(&preset.as_str()) {
            return Err(AppError::invalid(
                "pr_gates.preset",
                format!("must be one of {}", VALID_PRESETS.join(", ")),
            ));
        }

        // A built-in preset name with no explicit toggles expands to its
        // defaults, keeping any tuned limits.
        if preset != PRESET_OFF && preset != PRESET_CUSTOM && !self.any_enabled() {
            let mut expanded = preset_policy(&preset);
            if self.max_title_length > 0 {
                expanded.max_title_length = self.max_title_length;
            }
            if self.max_changed_lines > 0 {
                expanded.max_changed_lines = self.max_changed_lines;
            }
            if self.max_changed_files > 0 {
                expanded.max_changed_files = self.max_changed_files;
            }
            if !self.required_sections.is_empty() {
                expanded.required_sections = self.required_sections.clone();
            }
            if self.draft_exempt.is_some() {
                expanded.draft_exempt = self.draft_exempt;
            }
            if self.block_auto_push.is_some() {
                expanded.block_auto_push = self.block_auto_push;
            }
            if self.require_override.is_some() {
                expanded.require_override = self.require_override;
            }
            if self.auto_remediate.is_some() {
                expanded.auto_remediate = self.auto_remediate;
            }
            if self.max_remediation_attempts > 0 {
                expanded.max_remediation_attempts = self.max_remediation_attempts;
            }
            expanded.run_mode = std::mem::take(&mut self.run_mode);
            *self = expanded;
        }
        if preset == PRESET_OFF && !self.any_enabled() {
            *self = preset_policy(PRESET_OFF);
            return Ok(());
        }

        bound(
            &mut self.max_title_length,
            DEFAULT_MAX_TITLE_LENGTH,
            MIN_TITLE_LENGTH,
            MAX_TITLE_LENGTH,
            "pr_gates.max_title_length",
        )?;
        bound(
            &mut self.max_changed_lines,
            DEFAULT_MAX_CHANGED_LINES,
            MIN_CHANGED_LINES,
            MAX_CHANGED_LINES,
            "pr_gates.max_changed_lines",
        )?;
        bound(
            &mut self.max_changed_files,
            DEFAULT_MAX_CHANGED_FILES,
            MIN_CHANGED_FILES,
            MAX_CHANGED_FILES,
            "pr_gates.max_changed_files",
        )?;
        bound(
            &mut self.max_remediation_attempts,
            DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            MIN_REMEDIATION_ATTEMPTS,
            MAX_REMEDIATION_ATTEMPTS_LIMIT,
            "pr_gates.max_remediation_attempts",
        )?;

        if self.required_sections.is_empty() {
            self.required_sections = default_sections();
        } else {
            let mut clean: Vec<String> = Vec::with_capacity(self.required_sections.len());
            for sec in &self.required_sections {
                let s = sec.trim();
                if s.is_empty() {
                    continue;
                }
                if s.len() > 60 {
                    return Err(AppError::invalid(
                        "pr_gates.required_sections",
                        "each section name must be at most 60 characters",
                    ));
                }
                if !clean.iter().any(|e| eq_fold(e, s)) {
                    clean.push(s.to_owned());
                }
            }
            if clean.len() > 12 {
                return Err(AppError::invalid(
                    "pr_gates.required_sections",
                    "at most 12 required sections",
                ));
            }
            if clean.is_empty() {
                clean = default_sections();
            }
            self.required_sections = clean;
        }

        self.draft_exempt.get_or_insert(true);
        self.block_auto_push.get_or_insert(true);
        self.require_override.get_or_insert(true);
        self.auto_remediate.get_or_insert(true);

        // Recompute the canonical preset so badges reflect the checkboxes.
        self.preset = self.detected_preset().to_owned();
        Ok(())
    }

    fn detected_preset(&self) -> &'static str {
        if !self.any_enabled() {
            return PRESET_OFF;
        }
        for name in [PRESET_FAST, PRESET_STANDARD, PRESET_STRICT] {
            if self.same_checkboxes(&preset_policy(name)) {
                return name;
            }
        }
        PRESET_CUSTOM
    }

    fn same_checkboxes(&self, other: &Policy) -> bool {
        let sections_equal = self.required_sections.len() == other.required_sections.len()
            && self
                .required_sections
                .iter()
                .zip(&other.required_sections)
                .all(|(a, b)| eq_fold(a.trim(), b.trim()));
        self.pr_contract == other.pr_contract
            && self.clean_worktree == other.clean_worktree
            && self.diff_budget == other.diff_budget
            && self.test_paired == other.test_paired
            && self.no_secrets_and_patterns == other.no_secrets_and_patterns
            && self.build == other.build
            && self.lint == other.lint
            && self.tests == other.tests
            && self.codegen_sync == other.codegen_sync
            && self.no_unwired_exports == other.no_unwired_exports
            && (!self.pr_contract
                || (self.max_title_length == other.max_title_length && sections_equal))
            && (!self.diff_budget
                || (self.max_changed_lines == other.max_changed_lines
                    && self.max_changed_files == other.max_changed_files))
            && (!(self.pr_contract || self.diff_budget || self.tests)
                || self.is_draft_exempt() == other.is_draft_exempt())
            && self.blocks_auto_push() == other.blocks_auto_push()
            && self.requires_override() == other.requires_override()
            && self.auto_remediates() == other.auto_remediates()
            && (!self.auto_remediates()
                || self.effective_max_remediation_attempts()
                    == other.effective_max_remediation_attempts())
    }

    /// Whether at least one gate is on.
    pub fn any_enabled(&self) -> bool {
        self.enabled_count() > 0
    }

    /// How many of the [`TOTAL_GATES`] check-listable gates are on.
    pub fn enabled_count(&self) -> usize {
        [
            self.pr_contract,
            self.clean_worktree,
            self.diff_budget,
            self.test_paired,
            self.no_secrets_and_patterns,
            self.build,
            self.lint,
            self.tests,
            self.codegen_sync,
            self.no_unwired_exports,
        ]
        .iter()
        .filter(|on| **on)
        .count()
    }

    /// Whether draft PRs relax size/test gates.
    pub fn is_draft_exempt(&self) -> bool {
        self.draft_exempt.unwrap_or(true)
    }

    /// Whether failed gates block repository auto-push.
    pub fn blocks_auto_push(&self) -> bool {
        self.block_auto_push.unwrap_or(true)
    }

    /// Whether approving a push with failed gates needs an explicit override.
    pub fn requires_override(&self) -> bool {
        self.require_override.unwrap_or(true)
    }

    /// Whether Vesper queues a bounded follow-up turn to fix failed gates.
    pub fn auto_remediates(&self) -> bool {
        self.auto_remediate.unwrap_or(true)
    }

    /// The remediation attempt limit, defaulting to
    /// [`DEFAULT_MAX_REMEDIATION_ATTEMPTS`].
    pub fn effective_max_remediation_attempts(&self) -> i64 {
        if self.max_remediation_attempts <= 0 {
            DEFAULT_MAX_REMEDIATION_ATTEMPTS
        } else {
            self.max_remediation_attempts
        }
    }

    /// Combines a Space-level floor policy with a persona's own policy.
    ///
    /// Floor semantics: a Space sets the minimum rigor for every persona working
    /// in it. A persona can strengthen gates or tighten limits beyond the Space's
    /// floor, but can never weaken or disable a gate the Space requires.
    pub fn merge_floor(space: &Policy, persona: &Policy) -> Policy {
        if !space.any_enabled() {
            return persona.clone();
        }
        if !persona.any_enabled() {
            return space.clone();
        }

        let pr_contract = space.pr_contract || persona.pr_contract;
        let max_title_length = match (space.pr_contract, persona.pr_contract) {
            (true, true) => {
                let s = if space.max_title_length > 0 {
                    space.max_title_length
                } else {
                    DEFAULT_MAX_TITLE_LENGTH
                };
                let p = if persona.max_title_length > 0 {
                    persona.max_title_length
                } else {
                    DEFAULT_MAX_TITLE_LENGTH
                };
                s.min(p)
            }
            (true, false) => space.max_title_length,
            (false, true) => persona.max_title_length,
            (false, false) => DEFAULT_MAX_TITLE_LENGTH,
        };
        let required_sections = match (space.pr_contract, persona.pr_contract) {
            (true, true) => {
                let mut merged = Vec::new();
                let space_secs = if space.required_sections.is_empty() {
                    default_sections()
                } else {
                    space.required_sections.clone()
                };
                let persona_secs = if persona.required_sections.is_empty() {
                    default_sections()
                } else {
                    persona.required_sections.clone()
                };
                for sec in space_secs.into_iter().chain(persona_secs) {
                    let s = sec.trim();
                    if !s.is_empty()
                        && merged.len() < 12
                        && !merged.iter().any(|e: &String| eq_fold(e, s))
                    {
                        merged.push(s.to_owned());
                    }
                }
                merged
            }
            (true, false) => space.required_sections.clone(),
            (false, true) => persona.required_sections.clone(),
            (false, false) => default_sections(),
        };

        let diff_budget = space.diff_budget || persona.diff_budget;
        let (max_changed_lines, max_changed_files) = match (space.diff_budget, persona.diff_budget)
        {
            (true, true) => {
                let sl = if space.max_changed_lines > 0 {
                    space.max_changed_lines
                } else {
                    DEFAULT_MAX_CHANGED_LINES
                };
                let pl = if persona.max_changed_lines > 0 {
                    persona.max_changed_lines
                } else {
                    DEFAULT_MAX_CHANGED_LINES
                };
                let sf = if space.max_changed_files > 0 {
                    space.max_changed_files
                } else {
                    DEFAULT_MAX_CHANGED_FILES
                };
                let pf = if persona.max_changed_files > 0 {
                    persona.max_changed_files
                } else {
                    DEFAULT_MAX_CHANGED_FILES
                };
                (sl.min(pl), sf.min(pf))
            }
            (true, false) => (space.max_changed_lines, space.max_changed_files),
            (false, true) => (persona.max_changed_lines, persona.max_changed_files),
            (false, false) => (DEFAULT_MAX_CHANGED_LINES, DEFAULT_MAX_CHANGED_FILES),
        };

        let auto_remediate = space.auto_remediates() || persona.auto_remediates();
        let max_remediation_attempts = match (space.auto_remediates(), persona.auto_remediates()) {
            (true, true) => space
                .effective_max_remediation_attempts()
                .max(persona.effective_max_remediation_attempts()),
            (true, false) => space.effective_max_remediation_attempts(),
            (false, true) => persona.effective_max_remediation_attempts(),
            (false, false) => DEFAULT_MAX_REMEDIATION_ATTEMPTS,
        };

        let run_mode = if space.run_mode == RUN_MODE_ASK || persona.run_mode == RUN_MODE_ASK {
            RUN_MODE_ASK.to_owned()
        } else {
            String::new()
        };

        let mut merged = Policy {
            preset: String::new(),
            pr_contract,
            required_sections,
            max_title_length,
            clean_worktree: space.clean_worktree || persona.clean_worktree,
            diff_budget,
            max_changed_lines,
            max_changed_files,
            draft_exempt: Some(space.is_draft_exempt() && persona.is_draft_exempt()),
            test_paired: space.test_paired || persona.test_paired,
            no_secrets_and_patterns: space.no_secrets_and_patterns
                || persona.no_secrets_and_patterns,
            build: space.build || persona.build,
            lint: space.lint || persona.lint,
            tests: space.tests || persona.tests,
            codegen_sync: space.codegen_sync || persona.codegen_sync,
            no_unwired_exports: space.no_unwired_exports || persona.no_unwired_exports,
            block_auto_push: Some(space.blocks_auto_push() || persona.blocks_auto_push()),
            require_override: Some(space.requires_override() || persona.requires_override()),
            auto_remediate: Some(auto_remediate),
            max_remediation_attempts,
            run_mode,
        };
        let _ = merged.normalize();
        merged
    }
}

/// Decodes a stored policy (Go `ParsePolicy`): the Off policy for empty,
/// `{}`, `null` or undecodable input; otherwise normalized, ignoring a
/// normalization error as Go does.
pub fn parse_policy(raw: &Value) -> Policy {
    match raw {
        Value::Null => return preset_policy(PRESET_OFF),
        Value::Object(m) if m.is_empty() => return preset_policy(PRESET_OFF),
        _ => {}
    }
    match serde_json::from_value::<Policy>(raw.clone()) {
        Ok(mut p) => {
            let _ = p.normalize();
            p
        }
        Err(_) => preset_policy(PRESET_OFF),
    }
}

/// Zero takes `default`; anything else must lie in `[min, max]`.
fn bound(v: &mut i64, default: i64, min: i64, max: i64, field: &str) -> Result<(), AppError> {
    if *v == 0 {
        *v = default;
    }
    if *v < min || *v > max {
        return Err(AppError::invalid(
            field,
            format!("must be between {min} and {max}"),
        ));
    }
    Ok(())
}

/// Go's `strings.EqualFold` (simple Unicode case folding, approximated by
/// lower-casing both sides).
fn eq_fold(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from prgates_test.go TestPolicyPresetsAndNormalize.
    #[test]
    fn personas_prgates_presets_and_normalize() {
        let off = preset_policy(PRESET_OFF);
        assert!(!off.any_enabled() && off.enabled_count() == 0);

        let fast = preset_policy(PRESET_FAST);
        assert!(
            fast.enabled_count() == 3
                && fast.pr_contract
                && fast.clean_worktree
                && fast.no_secrets_and_patterns
                && !fast.tests
        );

        let std = preset_policy(PRESET_STANDARD);
        assert!(
            std.enabled_count() == 8 && std.build && std.lint && std.tests && !std.codegen_sync
        );

        let strict = preset_policy(PRESET_STRICT);
        assert_eq!(strict.enabled_count(), TOTAL_GATES);
        assert_eq!(
            (strict.max_changed_lines, strict.max_changed_files),
            (400, 12)
        );

        let mut p = Policy {
            preset: PRESET_STRICT.into(),
            ..Policy::default()
        };
        p.normalize().unwrap();
        assert!(p.no_unwired_exports && p.preset == PRESET_STRICT, "{p:?}");

        let mut custom = Policy {
            preset: PRESET_STANDARD.into(),
            pr_contract: true,
            tests: true,
            ..Policy::default()
        };
        custom.normalize().unwrap();
        assert_eq!(custom.preset, PRESET_CUSTOM);

        let mut bad = Policy {
            pr_contract: true,
            max_title_length: 5,
            ..Policy::default()
        };
        assert!(bad.normalize().is_err());

        for (raw, count, lines, title) in [
            (r#"{"preset":"standard","codegen_sync":true}"#, 9, 600, 72),
            (
                r#"{"preset":"strict","no_unwired_exports":false}"#,
                9,
                400,
                72,
            ),
            (
                r#"{"preset":"standard","max_title_length":100}"#,
                8,
                600,
                100,
            ),
        ] {
            let mut got: Policy = serde_json::from_str(raw).unwrap();
            got.normalize().unwrap();
            assert!(
                got.preset == PRESET_CUSTOM
                    && got.enabled_count() == count
                    && got.max_changed_lines == lines
                    && got.max_title_length == title,
                "{raw} -> {got:?}"
            );
        }
    }

    // Ported from the policy half of prgates_test.go
    // TestAutoRemediationPolicyAndPrompt (PromptMarkdown isn't ported).
    #[test]
    fn personas_prgates_auto_remediation_policy() {
        let legacy: Value = serde_json::from_str(
            r#"{"preset":"standard","pr_contract":true,"clean_worktree":true,"diff_budget":true,"test_paired":true,"no_secrets_and_patterns":true,"build":true,"lint":true,"tests":true}"#,
        )
        .unwrap();
        let legacy = parse_policy(&legacy);
        assert!(
            legacy.preset == PRESET_STANDARD
                && legacy.auto_remediates()
                && legacy.effective_max_remediation_attempts() == DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            "{legacy:?}"
        );

        for raw in [
            r#"{"preset":"standard","auto_remediate":false}"#,
            r#"{"preset":"standard","max_remediation_attempts":4}"#,
        ] {
            let mut p: Policy = serde_json::from_str(raw).unwrap();
            p.normalize().unwrap();
            assert_eq!(p.preset, PRESET_CUSTOM, "{raw}");
        }

        for bad_cap in [-1, 6] {
            let mut p = preset_policy(PRESET_STANDARD);
            p.max_remediation_attempts = bad_cap;
            assert!(p.normalize().is_err(), "{bad_cap}");
        }
    }

    #[test]
    fn personas_prgates_json_matches_go() {
        // Off normalizes to the full Off policy; omitempty drops false/zero.
        let v = Policy::default().marshal_json_value().unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "preset": "off", "required_sections": ["Problem", "Change", "Verification", "Risk"],
                "max_title_length": 72, "max_changed_lines": 600, "max_changed_files": 15,
                "draft_exempt": true, "block_auto_push": true, "require_override": true,
                "auto_remediate": true, "max_remediation_attempts": 2
            })
        );
        // Keys match case-insensitively; null clears a pointer field.
        let p: Policy =
            serde_json::from_str(r#"{"Preset":"fast","DRAFT_EXEMPT":null,"build":null}"#).unwrap();
        assert!(p.pr_contract && p.draft_exempt.is_none() && !p.build);
        assert!(serde_json::from_str::<Policy>("null").unwrap() == Policy::default());
        assert!(serde_json::from_str::<Policy>(r#"{"preset":1}"#).is_err());
        let err = Policy {
            run_mode: "sometimes".into(),
            ..Policy::default()
        }
        .marshal_json_value()
        .unwrap_err();
        assert_eq!(err.to_string(), "pr_gates.run_mode: must be always or ask");
    }

    #[test]
    fn merge_floor_enforces_space_minimum_and_persona_tightening() {
        let off = preset_policy(PRESET_OFF);
        let fast = preset_policy(PRESET_FAST);
        let std = preset_policy(PRESET_STANDARD);
        let strict = preset_policy(PRESET_STRICT);

        // Off Space leaves Persona unchanged.
        assert_eq!(Policy::merge_floor(&off, &fast), fast);
        // Off Persona inherits Space floor.
        assert_eq!(Policy::merge_floor(&std, &off), std);

        // Space Standard + Persona Strict => Strict (persona strengthens Space floor).
        assert_eq!(Policy::merge_floor(&std, &strict), strict);

        // Space Standard + Persona Custom (build=false, draft_exempt=false, tighter lines=250)
        // keeps build=true from Space floor while taking persona's stricter draft_exempt & line cap.
        let mut custom_persona = preset_policy(PRESET_STANDARD);
        custom_persona.build = false;
        custom_persona.draft_exempt = Some(false);
        custom_persona.max_changed_lines = 250;
        custom_persona.required_sections.push("Rollback".into());
        custom_persona.normalize().unwrap();

        let merged = Policy::merge_floor(&std, &custom_persona);
        assert!(merged.build, "Space floor must keep build enabled");
        assert!(merged.lint && merged.tests);
        assert!(
            !merged.is_draft_exempt(),
            "stricter draft_exempt=false must win"
        );
        assert_eq!(merged.max_changed_lines, 250);
        assert_eq!(merged.max_changed_files, 15);
        assert!(merged.required_sections.iter().any(|s| s == "Rollback"));
        assert_eq!(merged.preset, PRESET_CUSTOM);
    }
}
