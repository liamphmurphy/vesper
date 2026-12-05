package capprofile

import (
	"fmt"
	"strings"
)

// ProfileID identifies a named capability profile.
type ProfileID string

const (
	ReadOnly      ProfileID = "read_only"
	ProposeOnly   ProfileID = "propose_only"
	SandboxedRepo ProfileID = "sandboxed_repo"
	FullWorkbench ProfileID = "full_workbench"
)

// Profile unifies tool-prefix policies, ticket edit rules, and Knowledge page
// controls into a single auditable capability tier for Spaces, Triggers, and
// external Messaging Bridges.
type Profile struct {
	ID                  ProfileID `json:"id"`
	Name                string    `json:"name"`
	Summary             string    `json:"summary"`
	Rank                int       `json:"rank"` // 1 = most restrictive, 4 = full workbench
	TicketEdits         string    `json:"ticket_edits"`
	PageControl         string    `json:"page_control"`
	AllowShell          bool      `json:"allow_shell"`
	AllowExternalWrites bool      `json:"allow_external_writes"`
	BlockedPrefixes     []string  `json:"blocked_prefixes"`
	AllowedPrefixes     []string  `json:"allowed_prefixes,omitempty"`
}

var catalog = []Profile{
	{
		ID:                  ReadOnly,
		Name:                "Read-Only",
		Summary:             "Inspect, search, and read only. Blocks all mutations, pushes, and external side effects.",
		Rank:                1,
		TicketEdits:         "off",
		PageControl:         "paused",
		AllowShell:          false,
		AllowExternalWrites: false,
		AllowedPrefixes: []string{
			"read_", "list_", "get_", "search_", "query_", "code_", "codegraph_",
			"db_inspect_", "db_run_readonly_", "page_outline", "knowledge_graph",
			"find_free_slots", "whoami", "recall_context", "playground_status",
			"browser_snapshot", "browser_observe", "mail_list_", "mail_read_",
			"mail_search", "sheet_list", "sheet_read", "sheet_evaluate_",
			"design_list", "design_read", "design_outline", "design_inspect",
			"canvas_list", "canvas_read", "http_list_", "http_get_",
		},
		BlockedPrefixes: []string{
			"create_", "update_", "delete_", "write_", "patch_", "move_",
			"propose_", "request_push", "request_packages", "custom_app_sql", "send_", "mail_move_",
			"mail_create_", "mail_delete_", "browser_act", "run_",
		},
	},
	{
		ID:                  ProposeOnly,
		Name:                "Propose-Only",
		Summary:             "Read/search plus human-gated proposals, inbox captures, and drafts. No direct destructive writes or pushes.",
		Rank:                2,
		TicketEdits:         "ask",
		PageControl:         "review",
		AllowShell:          false,
		AllowExternalWrites: false,
		BlockedPrefixes: []string{
			"delete_", "move_", "request_push", "request_packages", "custom_app_sql",
			"mail_move_", "mail_delete_", "mail_create_rule", "mail_create_mailbox",
			"send_channel_notification", "browser_act", "start_playground",
			"sync_custom_app_nix_profile", "update_custom_app", "create_custom_app",
		},
	},
	{
		ID:                  SandboxedRepo,
		Name:                "Sandboxed Repo",
		Summary:             "Full coding, tests, and approval-gated pushes inside sandboxed workspaces; blocks outbound mail/channel mutations.",
		Rank:                3,
		TicketEdits:         "ask",
		PageControl:         "review",
		AllowShell:          true,
		AllowExternalWrites: false,
		BlockedPrefixes: []string{
			"mail_move_", "mail_delete_", "delete_custom_app",
			"delete_folder", "delete_page", "send_channel_notification",
		},
	},
	{
		ID:                  FullWorkbench,
		Name:                "Full Workbench",
		Summary:             "All workspace tools enabled under normal per-page and persona approval gates.",
		Rank:                4,
		TicketEdits:         "allow",
		PageControl:         "direct",
		AllowShell:          true,
		AllowExternalWrites: true,
		BlockedPrefixes:     []string{},
	},
}

// List returns all built-in capability profiles in ascending permissiveness order.
func List() []Profile {
	out := make([]Profile, len(catalog))
	copy(out, catalog)
	return out
}

// Lookup resolves a profile by ID (case-insensitive).
func Lookup(id string) (Profile, bool) {
	norm := ProfileID(strings.ToLower(strings.TrimSpace(id)))
	for _, p := range catalog {
		if p.ID == norm {
			return p, true
		}
	}
	return Profile{}, false
}

// Valid reports whether id is a recognized capability profile ID.
func Valid(id string) bool {
	_, ok := Lookup(id)
	return ok
}

// EffectiveProfile composes multiple capability profile layers (for example,
// Space + Trigger + Messaging Bridge) and returns the most restrictive profile.
// Unrecognized or empty IDs are ignored; if none are valid, FullWorkbench is returned.
func EffectiveProfile(ids ...string) Profile {
	best, _ := Lookup(string(FullWorkbench))
	for _, raw := range ids {
		if p, ok := Lookup(raw); ok && p.Rank < best.Rank {
			best = p
		}
	}
	return best
}

// AllowsTool checks whether toolName is permitted under profileID.
// When disallowed, it returns false and an explanatory reason string.
func AllowsTool(profileID, toolName string) (bool, string) {
	p, ok := Lookup(profileID)
	if !ok {
		return true, ""
	}
	tool := strings.ToLower(strings.TrimSpace(toolName))
	if tool == "" {
		return true, ""
	}
	for _, prefix := range p.BlockedPrefixes {
		if strings.HasPrefix(tool, prefix) || tool == prefix {
			return false, fmt.Sprintf("tool %q is blocked by capability profile %q (%s)", toolName, p.Name, p.ID)
		}
	}
	if len(p.AllowedPrefixes) > 0 {
		for _, prefix := range p.AllowedPrefixes {
			if strings.HasPrefix(tool, prefix) || tool == prefix {
				return true, ""
			}
		}
		return false, fmt.Sprintf("tool %q is not permitted by capability profile %q (%s)", toolName, p.Name, p.ID)
	}
	return true, ""
}
