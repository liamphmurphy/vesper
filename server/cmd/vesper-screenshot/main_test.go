package main

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// fakeBrowser is a stand-in Chromium: it records its arguments beside itself
// and writes a file where --screenshot points, unless the URL says "blank".
const fakeBrowser = `#!/bin/sh
printf '%s\n' "$@" > "$0.args"
for a in "$@"; do
  case "$a" in
    --screenshot=*) out="${a#--screenshot=}" ;;
    *blank*) blank=1 ;;
  esac
done
[ -n "${blank:-}" ] || printf 'PNG' > "$out"
`

func writeBrowser(t *testing.T, path string) string {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(fakeBrowser), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

// testEnv is a machine with no Chromium anywhere and an installer that fails
// the test if it's reached.
func testEnv(t *testing.T) env {
	t.Helper()
	return env{
		getenv:   func(string) string { return "" },
		lookPath: func(string) (string, error) { return "", errors.New("not found") },
		homeDir:  t.TempDir(),
		imageDir: t.TempDir(),
		install: func(context.Context, string, io.Writer) error {
			t.Fatal("the browser was downloaded although one was available")
			return nil
		},
	}
}

func page(t *testing.T) string {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.Contains(r.URL.Path, "missing") {
			http.NotFound(w, r)
			return
		}
		io.WriteString(w, "<html></html>")
	}))
	t.Cleanup(srv.Close)
	return srv.URL
}

func TestCaptureRunsTheBrowserWithTheRequestedViewport(t *testing.T) {
	e := testEnv(t)
	browser := writeBrowser(t, filepath.Join(t.TempDir(), "chromium"))
	e.getenv = func(k string) string {
		if k == "VESPER_SCREENSHOT_BROWSER" {
			return browser
		}
		return ""
	}
	out := filepath.Join(t.TempDir(), "shots", "after.png")
	url := page(t) + "/settings"

	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"--size", "390x844", "--wait", "500", "--dark", "-o", out, url}, &stdout, &stderr, e)
	if code != 0 {
		t.Fatalf("exit %d, stderr %q", code, stderr.String())
	}
	if _, err := os.Stat(out); err != nil {
		t.Fatalf("no image at -o: %v", err)
	}
	if !strings.Contains(stdout.String(), "390x844") {
		t.Fatalf("stdout %q doesn't report the capture", stdout.String())
	}
	raw, err := os.ReadFile(browser + ".args")
	if err != nil {
		t.Fatal(err)
	}
	args := strings.Split(strings.TrimSpace(string(raw)), "\n")
	for _, want := range []string{
		"--headless", "--screenshot=" + out, "--window-size=390,844",
		"--virtual-time-budget=500", "--blink-settings=preferredColorScheme=0",
	} {
		if !contains(args, want) {
			t.Errorf("browser args %q lack %q", args, want)
		}
	}
	if last := args[len(args)-1]; last != url {
		t.Errorf("the URL must come last, got %q", last)
	}
}

func TestLightCaptureDoesNotForceAColorScheme(t *testing.T) {
	args := browserArgs(captureOpts{URL: "http://x/", Out: "/tmp/o.png", Width: 1280, Height: 800, WaitMS: 2000}, "/tmp/p")
	for _, a := range args {
		if strings.Contains(a, "preferredColorScheme") {
			t.Fatalf("a plain capture forced a color scheme: %q", args)
		}
	}
}

func TestBrowserLookupPrefersTheImageThenPathThenAProjectCache(t *testing.T) {
	e := testEnv(t)
	onPath := writeBrowser(t, filepath.Join(t.TempDir(), "chromium"))
	projectCache := t.TempDir()
	writeBrowser(t, filepath.Join(projectCache, "chromium_headless_shell-1200", "chrome-headless-shell-linux-arm64", "chrome-headless-shell"))
	newer := writeBrowser(t, filepath.Join(projectCache, "chromium_headless_shell-1255", "chrome-headless-shell-linux-arm64", "chrome-headless-shell"))
	writeBrowser(t, filepath.Join(projectCache, "chromium-1300", "chrome-linux", "chrome"))
	e.getenv = func(k string) string {
		if k == "PLAYWRIGHT_BROWSERS_PATH" {
			return projectCache
		}
		return ""
	}

	got, err := findOrInstallBrowser(context.Background(), e, io.Discard)
	if err != nil || got != newer {
		t.Fatalf("with only a project cache: got %q, %v; want the newest headless shell %q", got, err, newer)
	}

	e.lookPath = func(name string) (string, error) {
		if name == "chromium" {
			return onPath, nil
		}
		return "", errors.New("not found")
	}
	if got, _ := findOrInstallBrowser(context.Background(), e, io.Discard); got != onPath {
		t.Fatalf("a browser on PATH should win over a project's cache: got %q", got)
	}

	own := writeBrowser(t, filepath.Join(e.homeDir, ".cache", "vesper-screenshot", "chromium_headless_shell-1255", "chrome-headless-shell-linux-arm64", "chrome-headless-shell"))
	if got, _ := findOrInstallBrowser(context.Background(), e, io.Discard); got != own {
		t.Fatalf("screenshot's own download should win over PATH: got %q", got)
	}

	shipped := writeBrowser(t, filepath.Join(e.imageDir, "chromium_headless_shell-1255", "chrome-headless-shell-linux-arm64", "chrome-headless-shell"))
	if got, _ := findOrInstallBrowser(context.Background(), e, io.Discard); got != shipped {
		t.Fatalf("the image's browser should win over everything found: got %q", got)
	}
}

func TestMissingBrowserIsDownloadedOnce(t *testing.T) {
	e := testEnv(t)
	installs := 0
	e.install = func(_ context.Context, dir string, _ io.Writer) error {
		installs++
		writeBrowser(t, filepath.Join(dir, "chromium_headless_shell-1255", "chrome-headless-shell-linux-arm64", "chrome-headless-shell"))
		return nil
	}
	var status bytes.Buffer
	first, err := findOrInstallBrowser(context.Background(), e, &status)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(status.String(), "downloading it once") {
		t.Errorf("status %q doesn't say a download is happening", status.String())
	}
	second, err := findOrInstallBrowser(context.Background(), e, io.Discard)
	if err != nil || second != first || installs != 1 {
		t.Fatalf("second lookup: %q, %v, %d installs; want %q from the first download", second, err, installs, first)
	}
}

func TestFailuresAreNamedBeforeAnImageIsClaimed(t *testing.T) {
	e := testEnv(t)
	browser := writeBrowser(t, filepath.Join(t.TempDir(), "chromium"))
	e.getenv = func(k string) string {
		if k == "VESPER_SCREENSHOT_BROWSER" {
			return browser
		}
		return ""
	}
	base := page(t)
	closed := httptest.NewServer(http.NotFoundHandler())
	closedURL := closed.URL
	closed.Close()
	stale := filepath.Join(t.TempDir(), "stale.png")
	if err := os.WriteFile(stale, []byte("old capture"), 0o644); err != nil {
		t.Fatal(err)
	}

	for _, tt := range []struct {
		name string
		args []string
		code int
		want string
	}{
		{"no url", nil, 2, "usage: screenshot"},
		{"help", []string{"-h"}, 0, "usage: screenshot"},
		{"bad size", []string{"--size", "wide", base}, 2, "want WIDTHxHEIGHT"},
		{"huge size", []string{"--size", "99999x800", base}, 2, "want a width of 16 to 8192"},
		{"bad wait", []string{"--wait", "-1", base}, 2, "want 0 to 60000"},
		{"other scheme", []string{"ftp://example.test/x"}, 2, "only http, https and file"},
		{"neither url nor file", []string{"dist/index.html"}, 2, "neither a URL nor a file"},
		{"server not running", []string{closedURL}, 1, "start the server first"},
		{"browser wrote nothing", []string{"-o", stale, base + "/blank"}, 1, "wrote no image"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var stdout, stderr bytes.Buffer
			if code := run(context.Background(), tt.args, &stdout, &stderr, e); code != tt.code {
				t.Fatalf("exit %d, want %d (stderr %q)", code, tt.code, stderr.String())
			}
			if !strings.Contains(stderr.String(), tt.want) {
				t.Fatalf("stderr %q lacks %q", stderr.String(), tt.want)
			}
			if tt.code != 0 && stdout.Len() > 0 {
				t.Fatalf("a failed capture reported an image: %q", stdout.String())
			}
		})
	}
	if _, err := os.Stat(stale); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("an earlier capture was left at -o after a failed one (%v), so it could pass for the new page", err)
	}
}

func TestErrorPagesAreCapturedWithAWarning(t *testing.T) {
	e := testEnv(t)
	browser := writeBrowser(t, filepath.Join(t.TempDir(), "chromium"))
	e.getenv = func(k string) string {
		if k == "VESPER_SCREENSHOT_BROWSER" {
			return browser
		}
		return ""
	}
	var stdout, stderr bytes.Buffer
	out := filepath.Join(t.TempDir(), "404.png")
	if code := run(context.Background(), []string{"-o", out, page(t) + "/missing"}, &stdout, &stderr, e); code != 0 {
		t.Fatalf("exit %d, stderr %q", code, stderr.String())
	}
	if !strings.Contains(stderr.String(), "answered 404") {
		t.Fatalf("stderr %q doesn't warn that the page is an error page", stderr.String())
	}
}

func TestPageURL(t *testing.T) {
	dir := t.TempDir()
	file := filepath.Join(dir, "index.html")
	if err := os.WriteFile(file, []byte("<html></html>"), 0o644); err != nil {
		t.Fatal(err)
	}
	for arg, want := range map[string]string{
		"http://localhost:3000/a?b=1": "http://localhost:3000/a?b=1",
		"https://example.test/":       "https://example.test/",
		"localhost:3000/login":        "http://localhost:3000/login",
		"127.0.0.1:8080":              "http://127.0.0.1:8080",
		"localhost":                   "http://localhost",
		file:                          "file://" + file,
	} {
		got, err := pageURL(arg)
		if err != nil || got != want {
			t.Errorf("pageURL(%q) = %q, %v; want %q", arg, got, err, want)
		}
	}
}

// The image installs Chromium's system libraries for one Playwright version;
// a different version here would download a build those libraries may not fit.
func TestPlaywrightVersionMatchesTheImage(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", "..", "deploy", "agent-base", "Dockerfile"))
	if err != nil {
		t.Fatal(err)
	}
	m := regexp.MustCompile(`(?m)^ARG PLAYWRIGHT_VERSION=(\S+)$`).FindSubmatch(raw)
	if m == nil {
		t.Fatal("deploy/agent-base/Dockerfile no longer declares PLAYWRIGHT_VERSION")
	}
	if string(m[1]) != playwrightVersion {
		t.Fatalf("playwrightVersion is %s but the image installs browser libraries for %s", playwrightVersion, m[1])
	}
	if !bytes.Contains(raw, []byte(imageBrowserDir)) {
		t.Fatalf("the image doesn't install a browser into %s, where screenshot looks first", imageBrowserDir)
	}
}

func contains(list []string, want string) bool {
	for _, v := range list {
		if v == want {
			return true
		}
	}
	return false
}
