package main

import (
	"bytes"
	"strings"
	"testing"
)

func TestUsageErrorsExitBeforeReachingTheVM(t *testing.T) {
	for _, tt := range []struct {
		name string
		args []string
		code int
		want string
	}{
		{"no command", nil, 2, "usage: mac"},
		{"help", []string{"-h"}, 0, "usage: mac"},
		{"bad env", []string{"-e", "NOEQUALS", "swift", "build"}, 2, "-e wants KEY=VALUE"},
		{"agent log with a command", []string{"--agent-log", "swift", "build"}, 2, "--agent-log takes no command"},
		{"agent log with a screenshot", []string{"--agent-log", "--screenshot", "a.png"}, 2, "--agent-log takes no command"},
		{"screenshot that isn't a png", []string{"--screenshot", "shot.jpg"}, 2, "name it .png"},
		{"pull without a command", []string{"--screenshot", "a.png", "--pull", "out.xml"}, 2, "need a COMMAND"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var out, errOut bytes.Buffer
			if code := run(tt.args, &out, &errOut); code != tt.code {
				t.Fatalf("exit %d, want %d (stderr %q)", code, tt.code, errOut.String())
			}
			if !strings.Contains(errOut.String(), tt.want) {
				t.Fatalf("stderr %q lacks %q", errOut.String(), tt.want)
			}
		})
	}
}
