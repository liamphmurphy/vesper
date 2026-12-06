package agentapi

import (
	"bytes"
	"encoding/json"
	"flag"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

var updateChatTools = flag.Bool("update", false, "rewrite protocol/activity-scenes/chat-tools.json")

// The Mac app pictures every tool call in a chat with an activity scene
// (ChatTurnActivity.statusOf), and its ChatToolSceneCoverageTests fail for a
// tool in chat-tools.json that falls through to the generic scene. This keeps
// that list equal to what a chat or Space Coordinator can actually call, so a
// new tool can't reach the chat without a scene of its own.
func TestChatToolsFixture(t *testing.T) {
	t.Parallel()
	tools := slices.Concat(chatTools, coordinatorTools)
	slices.Sort(tools)
	tools = slices.Compact(tools)
	want, err := json.MarshalIndent(struct {
		Tools []string `json:"tools"`
	}{tools}, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	want = append(want, '\n')

	path := filepath.Join("..", "..", "..", "protocol", "activity-scenes", "chat-tools.json")
	if *updateChatTools {
		if err := os.WriteFile(path, want, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Equal(got, want) {
		return
	}
	var listed struct {
		Tools []string `json:"tools"`
	}
	if err := json.Unmarshal(got, &listed); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
	var added, removed []string
	for _, name := range tools {
		if !slices.Contains(listed.Tools, name) {
			added = append(added, name)
		}
	}
	for _, name := range listed.Tools {
		if !slices.Contains(tools, name) {
			removed = append(removed, name)
		}
	}
	t.Fatalf("%s is out of date (new: %v, gone: %v): run go test ./internal/agentapi -run TestChatToolsFixture -update, then give each new tool a scene in ChatTurnActivity.statusOf (macos/Sources/VesperCore/Native/Chat/ChatTurnActivity.swift)",
		path, added, removed)
}
