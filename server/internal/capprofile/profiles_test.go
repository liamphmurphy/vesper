package capprofile

import "testing"

func TestEffectiveProfileTakesMostRestrictive(t *testing.T) {
	eff := EffectiveProfile("full_workbench", "sandboxed_repo", "propose_only")
	if eff.ID != ProposeOnly {
		t.Fatalf("expected propose_only, got %s", eff.ID)
	}
	eff2 := EffectiveProfile("propose_only", "read_only")
	if eff2.ID != ReadOnly {
		t.Fatalf("expected read_only, got %s", eff2.ID)
	}
}

func TestAllowsToolEnforcement(t *testing.T) {
	if ok, _ := AllowsTool("read_only", "search_knowledge"); !ok {
		t.Fatal("expected read_only to allow search_knowledge")
	}
	if ok, _ := AllowsTool("read_only", "write_note"); ok {
		t.Fatal("expected read_only to block write_note")
	}
	if ok, _ := AllowsTool("propose_only", "propose_skill"); !ok {
		t.Fatal("expected propose_only to allow propose_skill")
	}
	if ok, _ := AllowsTool("propose_only", "request_push"); ok {
		t.Fatal("expected propose_only to block request_push")
	}
	if ok, _ := AllowsTool("sandboxed_repo", "request_push"); !ok {
		t.Fatal("expected sandboxed_repo to allow request_push")
	}
	if ok, _ := AllowsTool("sandboxed_repo", "send_channel_notification"); ok {
		t.Fatal("expected sandboxed_repo to block send_channel_notification")
	}
	if ok, _ := AllowsTool("full_workbench", "send_channel_notification"); !ok {
		t.Fatal("expected full_workbench to allow all tools")
	}
}
