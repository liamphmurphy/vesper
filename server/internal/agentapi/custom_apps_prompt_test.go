package agentapi

import (
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
)

func TestAssistantCustomAppsSectionNamesTools(t *testing.T) {
	for _, tool := range []string{"list_custom_apps", "get_custom_app", "create_custom_app", "update_custom_app", "delete_custom_app", "custom_app_sql", "sync_custom_app_nix_profile"} {
		if !strings.Contains(agents.AssistantCustomAppsSection, tool) {
			t.Errorf("Custom Apps section doesn't mention %s", tool)
		}
		if !slices.Contains(chatTools, tool) {
			t.Errorf("Custom Apps section names %s, which chats don't have", tool)
		}
		if _, ok := ByName[tool]; !ok {
			t.Errorf("Custom Apps tool %s not registered in ByName", tool)
		}
	}
	for _, want := range []string{"manifest.dependencies", "manifest.nix_packages", "sqlBatch", "VESPER_RPC_URL", "VESPER_RPC_TOKEN", ".app/"} {
		if !strings.Contains(agents.AssistantCustomAppsSection, want) {
			t.Errorf("Custom Apps section missing %q", want)
		}
	}
	if !strings.Contains(agents.SkillCustomApps.Description, "sync_custom_app_nix_profile") {
		t.Errorf("SkillCustomApps description missing sync_custom_app_nix_profile")
	}
}

func TestValidateCustomAppSQLInput(t *testing.T) {
	if isBatch, err := validateCustomAppSQLInput(CustomAppSQLIn{Slug: "fin", Query: "SELECT 1"}); err != nil || isBatch {
		t.Fatalf("single query: isBatch=%v err=%v", isBatch, err)
	}
	if isBatch, err := validateCustomAppSQLInput(CustomAppSQLIn{
		Slug:       "fin",
		Statements: []customapps.SQLStatement{{Query: "SELECT 1"}},
	}); err != nil || !isBatch {
		t.Fatalf("batch statements: isBatch=%v err=%v", isBatch, err)
	}
	if _, err := validateCustomAppSQLInput(CustomAppSQLIn{Slug: "fin"}); err == nil {
		t.Fatalf("expected error when both query and statements are empty")
	}
	if _, err := validateCustomAppSQLInput(CustomAppSQLIn{
		Slug:       "fin",
		Query:      "SELECT 1",
		Statements: []customapps.SQLStatement{{Query: "SELECT 2"}},
	}); err == nil {
		t.Fatalf("expected error when both query and statements are set")
	}
	if _, err := validateCustomAppSQLInput(CustomAppSQLIn{
		Slug:       "fin",
		Params:     []any{1},
		Statements: []customapps.SQLStatement{{Query: "SELECT ?"}},
	}); err == nil {
		t.Fatalf("expected error when top-level params are passed with statements")
	}
}

func TestCustomAppMCPToolSchemas(t *testing.T) {
	sqlSchema := inputSchema[CustomAppSQLIn]()
	if _, ok := sqlSchema.Properties["statements"]; !ok {
		t.Fatalf("custom_app_sql schema missing statements property")
	}
	if slices.Contains(sqlSchema.Required, "query") {
		t.Fatalf("custom_app_sql schema marks query required, blocking statements-only batches")
	}
	syncSchema := inputSchema[SyncCustomAppNixProfileIn]()
	if _, ok := syncSchema.Properties["slug"]; !ok {
		t.Fatalf("sync_custom_app_nix_profile schema missing slug property")
	}
	manifestSchema := inputSchema[customapps.Manifest]()
	for _, prop := range []string{"dependencies", "nix_packages"} {
		if _, ok := manifestSchema.Properties[prop]; !ok {
			t.Fatalf("Manifest schema missing %q property", prop)
		}
	}
	// Ensure building every MCP profile server registers all tool schemas without panic.
	_ = MCPHandler(Deps{}, "test", nil)
	if slices.ContainsFunc(profileTools(profileLead), func(tl Tool) bool { return tl.Name == "sync_custom_app_nix_profile" }) {
		t.Fatalf("lead profile must not serve sync_custom_app_nix_profile")
	}
	if !slices.ContainsFunc(profileTools(profileChat), func(tl Tool) bool { return tl.Name == "sync_custom_app_nix_profile" }) {
		t.Fatalf("chat profile must serve sync_custom_app_nix_profile")
	}
	if slices.ContainsFunc(profileTools(profileAside), func(tl Tool) bool { return tl.Name == "sync_custom_app_nix_profile" }) {
		t.Fatalf("aside profile must not serve sync_custom_app_nix_profile")
	}
}
