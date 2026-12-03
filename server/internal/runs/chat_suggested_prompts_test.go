package runs

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestExtractSuggestedPrompts(t *testing.T) {
	t.Run("three-part pipe lines stripped cleanly", func(t *testing.T) {
		body := strings.Join([]string{
			"Found the root cause in `schema_migrator.go`.",
			"",
			"```followups",
			"- Fix hash & add test | Trim SQL before sha256 + boot test | Patch schema_migrator.go to trim whitespace and add a cold-boot regression test.",
			"- Audit other hashes | Scan store/ for raw SQL hashes | Check every other resource hash in store/ for the same whitespace bug.",
			"- Add drift warning | Log stored vs computed digest | Log both digests on mismatch so future drift shows up in boot logs.",
			"- Fourth item ignored | Should be dropped | Fourth prompt beyond the max of 3.",
			"```",
		}, "\n")

		clean, items := ExtractSuggestedPrompts(body)
		if clean != "Found the root cause in `schema_migrator.go`." {
			t.Fatalf("unexpected clean body: %q", clean)
		}
		if len(items) != 3 {
			t.Fatalf("got %d items, want 3: %+v", len(items), items)
		}
		if items[0].Label != "Fix hash & add test" ||
			items[0].Subtitle != "Trim SQL before sha256 + boot test" ||
			items[0].Prompt != "Patch schema_migrator.go to trim whitespace and add a cold-boot regression test." {
			t.Fatalf("unexpected item[0]: %+v", items[0])
		}
	})

	t.Run("two-part, one-part, numbered, and dedup", func(t *testing.T) {
		body := strings.Join([]string{
			"Here is the summary.",
			"",
			"~~~followups",
			"1. Show the diff | Show me the unified diff before committing.",
			"2. show the diff | Duplicate label should be dropped.",
			"* Run the migration tests",
			"~~~",
		}, "\n")

		clean, items := ExtractSuggestedPrompts(body)
		if clean != "Here is the summary." {
			t.Fatalf("unexpected clean body: %q", clean)
		}
		if len(items) != 2 {
			t.Fatalf("got %d items, want 2: %+v", len(items), items)
		}
		if items[0].Label != "Show the diff" || items[0].Subtitle != "" || items[0].Prompt != "Show me the unified diff before committing." {
			t.Fatalf("unexpected item[0]: %+v", items[0])
		}
		if items[1].Label != "Run the migration tests" || items[1].Prompt != "Run the migration tests" {
			t.Fatalf("unexpected item[1]: %+v", items[1])
		}
	})

	t.Run("json fallback", func(t *testing.T) {
		body := "Done.\n\n```followups\n[{\"title\":\"Check callers\",\"detail\":\"Trace store callers\",\"prompt\":\"Trace all callers of CheckHash.\"}]\n```"
		clean, items := ExtractSuggestedPrompts(body)
		if clean != "Done." {
			t.Fatalf("unexpected clean body: %q", clean)
		}
		if len(items) != 1 || items[0].Label != "Check callers" || items[0].Subtitle != "Trace store callers" || items[0].Prompt != "Trace all callers of CheckHash." {
			t.Fatalf("unexpected items: %+v", items)
		}
	})

	t.Run("suppressed when choices or ask card is present, but still stripped", func(t *testing.T) {
		for _, interactive := range []string{"choices", "ask"} {
			body := "Pick one:\n\n```" + interactive + "\nWhich way?\n- Option A\n- Option B\n```\n\n```followups\n- Go with A | Proceed with Option A\n```"
			clean, items := ExtractSuggestedPrompts(body)
			if len(items) != 0 {
				t.Fatalf("%s: expected 0 items, got %+v", interactive, items)
			}
			if strings.Contains(clean, "followups") {
				t.Fatalf("%s: followups fence was not stripped: %q", interactive, clean)
			}
			if !strings.Contains(clean, "```"+interactive) {
				t.Fatalf("%s: interactive fence should remain: %q", interactive, clean)
			}
		}
	})

	t.Run("does not strip followups mentioned inside another code block", func(t *testing.T) {
		body := "Example:\n\n````markdown\n```followups\n- Inside example\n```\n````"
		clean, items := ExtractSuggestedPrompts(body)
		if len(items) != 0 {
			t.Fatalf("expected 0 items, got %+v", items)
		}
		if clean != body {
			t.Fatalf("expected body unchanged, got %q", clean)
		}
	})

	t.Run("strips unclosed trailing followups fence", func(t *testing.T) {
		body := "Answer here.\n\n```followups\n- Next step | Run tests"
		clean, items := ExtractSuggestedPrompts(body)
		if clean != "Answer here." {
			t.Fatalf("unexpected clean body: %q", clean)
		}
		if len(items) != 1 || items[0].Label != "Next step" {
			t.Fatalf("unexpected items: %+v", items)
		}
	})
}

func TestGateAndExtractSuggestedPromptsRespectsPersonaToggle(t *testing.T) {
	f := newChatFixture(t)
	reply := "All set.\n\n```followups\n- Run tests | Verify the fix | Run go test ./internal/runs\n```"

	// Default persona (suggest_followups = true) extracts and returns JSON.
	enabledChat, err := f.rs.StartChat(f.ctx, f.ws, f.user, ChatInput{Title: "Enabled"})
	if err != nil {
		t.Fatalf("StartChat enabled: %v", err)
	}
	clean, raw, err := GateAndExtractSuggestedPrompts(f.ctx, f.q, enabledChat, reply)
	if err != nil {
		t.Fatalf("GateAndExtractSuggestedPrompts: %v", err)
	}
	if clean != "All set." {
		t.Fatalf("clean = %q", clean)
	}
	var decoded []SuggestedPrompt
	if err := json.Unmarshal(raw, &decoded); err != nil || len(decoded) != 1 {
		t.Fatalf("raw = %s, err = %v", string(raw), err)
	}

	// Built-in Assistant (nil speaker) also defaults to enabled.
	assistantChat := enabledChat
	assistantChat.PersonaID = nil
	assistantChat.SpeakerPersonaID = nil
	_, rawAssistant, err := GateAndExtractSuggestedPrompts(f.ctx, f.q, assistantChat, reply)
	if err != nil || len(rawAssistant) <= 2 {
		t.Fatalf("expected built-in assistant to allow suggestions, got raw=%q err=%v", string(rawAssistant), err)
	}

	// Persona with suggest_followups = false strips the fence and suppresses suggestions.
	disabled := false
	rpPersona, err := (&personas.Service{Pool: f.rs.Pool}).Create(f.ctx, personas.Owner{WorkspaceID: f.ws, UserID: f.user}, personas.NewInput{
		Name:             "Roleplay",
		SuggestFollowups: &disabled,
	})
	if err != nil {
		t.Fatalf("Create persona: %v", err)
	}
	rpChat, err := f.rs.StartChat(f.ctx, f.ws, f.user, ChatInput{Title: "RP chat", PersonaID: &rpPersona.ID})
	if err != nil {
		t.Fatalf("StartChat rp: %v", err)
	}
	clean, raw, err = GateAndExtractSuggestedPrompts(f.ctx, f.q, rpChat, reply)
	if err != nil {
		t.Fatalf("GateAndExtractSuggestedPrompts disabled: %v", err)
	}
	if clean != "All set." {
		t.Fatalf("clean should still be stripped when disabled, got %q", clean)
	}
	if len(raw) != 0 {
		t.Fatalf("expected suppressed suggestions when persona toggle is off, got %s", string(raw))
	}

	// Stored payload round-trips through ParseSuggestedPrompts.
	got := ParseSuggestedPrompts([]byte(`[{"label":"One","subtitle":"Sub","prompt":"Full prompt"}]`))
	if len(got) != 1 || got[0].Label != "One" || got[0].Subtitle != "Sub" || got[0].Prompt != "Full prompt" {
		t.Fatalf("ParseSuggestedPrompts = %+v", got)
	}
	_ = store.ChatMessage{}
}
