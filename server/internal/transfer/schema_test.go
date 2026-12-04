package transfer

import "testing"

func TestLoadOrderBreaksSourceCycleBeforeDownstreamLeaves(t *testing.T) {
	tables := map[string]Table{
		"workspaces":    {Name: "workspaces"},
		"chat_spaces":   {Name: "chat_spaces"},
		"chat_sessions": {Name: "chat_sessions"},
		"projects":      {Name: "projects"},
		"tickets":       {Name: "tickets"},
		"comments":      {Name: "comments"},
	}
	// chat_spaces <-> chat_sessions form a source cycle; comments is a leaf
	// whose name sorts alphabetically before projects and tickets.
	fks := []foreignKey{
		{Name: "chat_spaces_workspace_id_fkey", Child: "chat_spaces", Parent: "workspaces"},
		{Name: "chat_spaces_coordinator_chat_id_fkey", Child: "chat_spaces", Parent: "chat_sessions"},
		{Name: "chat_sessions_space_id_fkey", Child: "chat_sessions", Parent: "chat_spaces"},
		{Name: "projects_space_id_fkey", Child: "projects", Parent: "chat_spaces"},
		{Name: "tickets_project_id_fkey", Child: "tickets", Parent: "projects"},
		{Name: "comments_ticket_id_fkey", Child: "comments", Parent: "tickets"},
	}

	order, deferred := loadOrder(tables, fks)
	pos := map[string]int{}
	for i, n := range order {
		pos[n] = i
	}
	if pos["workspaces"] > pos["projects"] || pos["projects"] > pos["tickets"] || pos["tickets"] > pos["comments"] {
		t.Fatalf("downstream tables emitted before parents: %v", order)
	}
	if len(deferred) != 1 {
		t.Fatalf("expected exactly 1 deferred FK in the cycle, got %v", deferred)
	}
	if deferred[0].Table != "chat_sessions" && deferred[0].Table != "chat_spaces" {
		t.Fatalf("expected deferred FK inside cycle, got %v", deferred[0])
	}
}
