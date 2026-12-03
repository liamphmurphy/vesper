package packs

import (
	"encoding/json"
	"fmt"
	"regexp"
	"sort"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/capprofile"
	"github.com/liamphmurphy/vesper/server/internal/ingestguard"
)

const SchemaVersionV1 = "vesper-pack/v1"

var slugRe = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)

// Pack is a git-friendly bundle of Vesper capabilities (Custom Apps, Knowledge
// Bases, Workflows/Triggers, and SKILL.md modules) designed for declarative
// dotfiles versioning and static pre-install safety inspection.
type Pack struct {
	SchemaVersion     string          `json:"schema_version"`
	Slug              string          `json:"slug"`
	Name              string          `json:"name"`
	Version           string          `json:"version"`
	Description       string          `json:"description,omitempty"`
	Author            string          `json:"author,omitempty"`
	CapabilityProfile string          `json:"capability_profile,omitempty"`
	CustomApps        []PackCustomApp `json:"custom_apps,omitempty"`
	Bases             []PackBase      `json:"bases,omitempty"`
	Workflows         []PackWorkflow  `json:"workflows,omitempty"`
	Skills            []PackSkill     `json:"skills,omitempty"`
}

type PackCustomApp struct {
	Slug         string   `json:"slug"`
	Name         string   `json:"name"`
	Description  string   `json:"description,omitempty"`
	FrontendCode string   `json:"frontend_code,omitempty"`
	SchemaSQL    string   `json:"schema_sql,omitempty"`
	BackendMode  string   `json:"backend_mode,omitempty"` // "none" | "sqlite" | "nix"
	Permissions  []string `json:"permissions,omitempty"`
}

type PackBase struct {
	Name     string          `json:"name"`
	Folder   string          `json:"folder,omitempty"`
	View     string          `json:"view,omitempty"` // "table" | "board" | "gallery"
	SpecJSON json.RawMessage `json:"spec_json,omitempty"`
}

type PackWorkflow struct {
	Name           string          `json:"name"`
	Description    string          `json:"description,omitempty"`
	TriggerEvent   string          `json:"trigger_event,omitempty"`
	DefinitionJSON json.RawMessage `json:"definition_json,omitempty"`
}

type PackSkill struct {
	Name         string `json:"name"`
	Description  string `json:"description,omitempty"`
	Body         string `json:"body"`
	TargetHandle string `json:"target_handle,omitempty"`
}

// ExistingInventory captures what is already installed in the target workspace
// so Inspect can produce an accurate pre-install diff.
type ExistingInventory struct {
	CustomAppSlugs map[string]bool
	BaseNames      map[string]bool
	WorkflowNames  map[string]bool
	SkillNames     map[string]bool
}

// DiffItem describes a single planned change when installing a pack.
type DiffItem struct {
	Kind    string `json:"kind"`   // "custom_app" | "base" | "workflow" | "skill"
	Name    string `json:"name"`
	Action  string `json:"action"` // "create" | "update" | "stage_proposal"
	Summary string `json:"summary"`
}

// InspectionReport is returned before any pack installation takes place.
type InspectionReport struct {
	Valid             bool                  `json:"valid"`
	SafeToInstall     bool                  `json:"safe_to_install"`
	GuardBlocked      bool                  `json:"guard_blocked"`
	ValidationErrors  []string              `json:"validation_errors"`
	GuardFindings     []ingestguard.Finding `json:"guard_findings"`
	Permissions       []string              `json:"permissions"`
	CapabilityProfile string                `json:"capability_profile"`
	Diff              []DiffItem            `json:"diff"`
}

// Inspect validates a Pack, runs static ingestguard safety scanning over all
// bundled code/specs/skills, infers required permissions, and computes a
// pre-install diff against existing workspace items.
func Inspect(p Pack, existing ExistingInventory) InspectionReport {
	rep := InspectionReport{
		Valid:            true,
		SafeToInstall:    true,
		ValidationErrors: []string{},
		GuardFindings:    []ingestguard.Finding{},
		Permissions:      []string{},
		Diff:             []DiffItem{},
	}

	if p.SchemaVersion == "" {
		p.SchemaVersion = SchemaVersionV1
	}
	if p.SchemaVersion != SchemaVersionV1 {
		rep.ValidationErrors = append(rep.ValidationErrors, fmt.Sprintf("unsupported schema_version %q (expected %q)", p.SchemaVersion, SchemaVersionV1))
	}
	if !slugRe.MatchString(p.Slug) {
		rep.ValidationErrors = append(rep.ValidationErrors, fmt.Sprintf("invalid pack slug %q (must match ^[a-z0-9][a-z0-9-]{0,63}$)", p.Slug))
	}
	if strings.TrimSpace(p.Name) == "" {
		rep.ValidationErrors = append(rep.ValidationErrors, "pack name is required")
	}

	profile := strings.TrimSpace(p.CapabilityProfile)
	if profile == "" {
		profile = string(capprofile.ProposeOnly)
	}
	if !capprofile.Valid(profile) {
		rep.ValidationErrors = append(rep.ValidationErrors, fmt.Sprintf("unknown capability_profile %q", profile))
	}
	rep.CapabilityProfile = profile

	permSet := map[string]struct{}{}
	addPerm := func(perm string) {
		if perm != "" {
			permSet[perm] = struct{}{}
		}
	}

	var scanTexts []string
	scanTexts = append(scanTexts, p.Name, p.Description)

	for _, app := range p.CustomApps {
		if !slugRe.MatchString(app.Slug) {
			rep.ValidationErrors = append(rep.ValidationErrors, fmt.Sprintf("invalid custom app slug %q", app.Slug))
		}
		scanTexts = append(scanTexts, app.Name, app.Description, app.FrontendCode, app.SchemaSQL)
		addPerm("custom_app:ui")
		if strings.TrimSpace(app.SchemaSQL) != "" {
			addPerm("custom_app:sqlite")
		}
		if strings.EqualFold(app.BackendMode, "nix") {
			addPerm("custom_app:nix_backend")
		}
		for _, extra := range app.Permissions {
			addPerm(strings.TrimSpace(extra))
		}
		action := "create"
		if existing.CustomAppSlugs[app.Slug] {
			action = "update"
		}
		rep.Diff = append(rep.Diff, DiffItem{
			Kind:    "custom_app",
			Name:    app.Slug,
			Action:  action,
			Summary: fmt.Sprintf("Custom App /apps/%s (%s)", app.Slug, app.Name),
		})
	}

	for _, b := range p.Bases {
		if strings.TrimSpace(b.Name) == "" {
			rep.ValidationErrors = append(rep.ValidationErrors, "base name is required")
		}
		scanTexts = append(scanTexts, b.Name, b.Folder, string(b.SpecJSON))
		addPerm("knowledge:base")
		action := "create"
		if existing.BaseNames[b.Name] {
			action = "update"
		}
		rep.Diff = append(rep.Diff, DiffItem{
			Kind:    "base",
			Name:    b.Name,
			Action:  action,
			Summary: fmt.Sprintf("Knowledge Base %q (%s)", b.Name, b.Folder),
		})
	}

	for _, wf := range p.Workflows {
		if strings.TrimSpace(wf.Name) == "" {
			rep.ValidationErrors = append(rep.ValidationErrors, "workflow name is required")
		}
		scanTexts = append(scanTexts, wf.Name, wf.Description, wf.TriggerEvent, string(wf.DefinitionJSON))
		addPerm("workflow:define")
		if strings.TrimSpace(wf.TriggerEvent) != "" {
			addPerm("trigger:" + strings.TrimSpace(wf.TriggerEvent))
		}
		action := "create"
		if existing.WorkflowNames[wf.Name] {
			action = "update"
		}
		rep.Diff = append(rep.Diff, DiffItem{
			Kind:    "workflow",
			Name:    wf.Name,
			Action:  action,
			Summary: fmt.Sprintf("Workflow %q", wf.Name),
		})
	}

	for _, sk := range p.Skills {
		if !slugRe.MatchString(sk.Name) {
			rep.ValidationErrors = append(rep.ValidationErrors, fmt.Sprintf("invalid skill name %q", sk.Name))
		}
		scanTexts = append(scanTexts, sk.Name, sk.Description, sk.Body)
		addPerm("skill:proposal")
		// Skills from packs are always staged as proposals rather than written directly.
		rep.Diff = append(rep.Diff, DiffItem{
			Kind:    "skill",
			Name:    sk.Name,
			Action:  "stage_proposal",
			Summary: fmt.Sprintf("Stage SKILL.md proposal %q for human approval", sk.Name),
		})
	}

	guardRes := ingestguard.Scan(ingestguard.SurfacePack, scanTexts...)
	rep.GuardFindings = guardRes.Findings
	rep.GuardBlocked = guardRes.Blocked

	for perm := range permSet {
		rep.Permissions = append(rep.Permissions, perm)
	}
	sort.Strings(rep.Permissions)

	rep.Valid = len(rep.ValidationErrors) == 0
	rep.SafeToInstall = rep.Valid && !rep.GuardBlocked
	return rep
}
