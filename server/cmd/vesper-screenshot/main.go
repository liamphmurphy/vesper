// Command vesper-screenshot is `screenshot` in a run's Linux VM: it renders a
// web page in headless Chromium and saves it as a PNG, so an agent can look at
// the UI it changed instead of describing it blind. It works for anything the
// VM can reach over HTTP (a dev server, a playground, a static build) and for
// HTML files on disk.
//
// The macOS VM's counterpart is `mac --screenshot` (cmd/vesper-mac), which
// captures that VM's display for native apps.
package main

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"
)

const usage = `usage: screenshot [-o FILE] [--size WxH] [--wait MS] [--dark] URL

Saves a PNG of a web page as headless Chromium renders it, to look at a UI
you changed. URL is anything this VM can reach (http://localhost:3000/login)
or an HTML file on disk. Open the PNG with your file-reading tool.

  -o FILE      where to write the PNG (default screenshot.png)
  --size WxH   viewport in CSS pixels (default 1280x800). The capture is the
               viewport, so pass a tall height for a long page.
  --wait MS    how long the page's timers and animations may run before the
               capture (default 2000). Loading is always waited for.
  --dark       render with prefers-color-scheme: dark

Examples:
  screenshot http://localhost:3000/settings
  screenshot --size 390x844 -o mobile.png http://localhost:3000/
  screenshot --dark -o after.png dist/index.html
`

// playwrightVersion pins the Chromium build `screenshot` downloads when the
// image has none. It matches PLAYWRIGHT_VERSION in deploy/agent-base/Dockerfile,
// whose install-deps step installs the system libraries this build needs.
const playwrightVersion = "1.65.2"

// imageBrowserDir is where the VM image keeps the Chromium it ships for
// `screenshot`. It's apart from PLAYWRIGHT_BROWSERS_PATH, which belongs to
// each project's own Playwright version.
const imageBrowserDir = "/opt/vesper/browsers"

// captureTimeout bounds one capture, so a page that never settles can't hang
// a turn.
const captureTimeout = 90 * time.Second

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	os.Exit(run(ctx, os.Args[1:], os.Stdout, os.Stderr, systemEnv()))
}

// env is what run needs from the machine, so tests can stand in for it.
type env struct {
	getenv   func(string) string
	lookPath func(string) (string, error)
	homeDir  string
	// imageDir is where the VM image keeps its Chromium (imageBrowserDir).
	imageDir string
	// install downloads Chromium into dir, reporting progress on status.
	install func(ctx context.Context, dir string, status io.Writer) error
}

func systemEnv() env {
	home, _ := os.UserHomeDir()
	return env{getenv: os.Getenv, lookPath: exec.LookPath, homeDir: home, imageDir: imageBrowserDir, install: installChromium}
}

func run(ctx context.Context, args []string, stdout, stderr io.Writer, e env) int {
	fs := flag.NewFlagSet("screenshot", flag.ContinueOnError)
	fs.SetOutput(stderr)
	fs.Usage = func() { fmt.Fprint(stderr, usage) }
	out := fs.String("o", "screenshot.png", "")
	size := fs.String("size", "1280x800", "")
	wait := fs.Int("wait", 2000, "")
	dark := fs.Bool("dark", false, "")
	if err := fs.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}
	if fs.NArg() != 1 {
		fs.Usage()
		return 2
	}
	width, height, err := parseSize(*size)
	if err != nil {
		fmt.Fprintf(stderr, "screenshot: --size %s: %v\n", *size, err)
		return 2
	}
	if *wait < 0 || *wait > 60000 {
		fmt.Fprintf(stderr, "screenshot: --wait %d: want 0 to 60000 milliseconds\n", *wait)
		return 2
	}
	target, err := pageURL(fs.Arg(0))
	if err != nil {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 2
	}
	outPath, err := filepath.Abs(*out)
	if err != nil {
		fmt.Fprintf(stderr, "screenshot: -o %s: %v\n", *out, err)
		return 2
	}

	if err := checkReachable(ctx, target, stderr); err != nil {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 1
	}
	browser, err := findOrInstallBrowser(ctx, e, stderr)
	if err != nil {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 1
	}
	if err := os.MkdirAll(filepath.Dir(outPath), 0o755); err != nil {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 1
	}
	// A stale file from an earlier capture must not pass for this one.
	if err := os.Remove(outPath); err != nil && !errors.Is(err, os.ErrNotExist) {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 1
	}
	if err := capture(ctx, browser, captureOpts{
		URL: target, Out: outPath, Width: width, Height: height, WaitMS: *wait, Dark: *dark,
	}); err != nil {
		fmt.Fprintf(stderr, "screenshot: %v\n", err)
		return 1
	}
	fmt.Fprintf(stdout, "%s (%dx%d)\n", *out, width, height)
	return 0
}

func parseSize(s string) (width, height int, err error) {
	w, h, ok := strings.Cut(strings.ToLower(strings.TrimSpace(s)), "x")
	if !ok {
		return 0, 0, errors.New("want WIDTHxHEIGHT, like 1280x800")
	}
	width, errW := strconv.Atoi(w)
	height, errH := strconv.Atoi(h)
	if errW != nil || errH != nil {
		return 0, 0, errors.New("want WIDTHxHEIGHT, like 1280x800")
	}
	// Chromium allocates the whole bitmap, so an absurd size is a mistake to
	// name rather than an out-of-memory kill to puzzle over.
	if width < 16 || height < 16 || width > 8192 || height > 16384 {
		return 0, 0, errors.New("want a width of 16 to 8192 and a height of 16 to 16384")
	}
	return width, height, nil
}

// pageURL turns the argument into a URL Chromium loads: an http(s) or file
// URL as given, an existing path as a file URL, and a bare host:port as http.
func pageURL(arg string) (string, error) {
	arg = strings.TrimSpace(arg)
	if arg == "" {
		return "", errors.New("give a URL or an HTML file")
	}
	if u, err := url.Parse(arg); err == nil {
		switch u.Scheme {
		case "http", "https":
			if u.Host == "" {
				return "", fmt.Errorf("%s has no host", arg)
			}
			return arg, nil
		case "file":
			return arg, nil
		}
	}
	if _, err := os.Stat(arg); err == nil {
		abs, err := filepath.Abs(arg)
		if err != nil {
			return "", err
		}
		return (&url.URL{Scheme: "file", Path: abs}).String(), nil
	}
	if strings.Contains(arg, "://") {
		return "", fmt.Errorf("%s: only http, https and file URLs can be captured", arg)
	}
	if host, _, _ := strings.Cut(arg, "/"); host == "localhost" || strings.Contains(host, ":") {
		return "http://" + arg, nil
	}
	return "", fmt.Errorf("%s is neither a URL nor a file here", arg)
}

// checkReachable fails early when nothing answers at an http(s) URL. Without
// it Chromium captures its own error page, which reads as a broken UI rather
// than a server that isn't running.
func checkReachable(ctx context.Context, target string, status io.Writer) error {
	if !strings.HasPrefix(target, "http://") && !strings.HasPrefix(target, "https://") {
		return nil
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, target, nil)
	if err != nil {
		return err
	}
	resp, err := (&http.Client{Transport: &http.Transport{DialContext: dialLikeChromium}}).Do(req)
	if err != nil {
		return fmt.Errorf("nothing answers at %s (%v); start the server first", target, rootCause(err))
	}
	resp.Body.Close()
	if resp.StatusCode >= 400 {
		fmt.Fprintf(status, "screenshot: %s answered %s; capturing that page\n", target, resp.Status)
	}
	return nil
}

// dialLikeChromium resolves localhost names to loopback itself, as Chromium
// does, so the check agrees with the browser in a VM whose resolver has no
// localhost entry.
func dialLikeChromium(ctx context.Context, network, addr string) (net.Conn, error) {
	var d net.Dialer
	host, port, err := net.SplitHostPort(addr)
	if err != nil || (host != "localhost" && !strings.HasSuffix(host, ".localhost")) {
		return d.DialContext(ctx, network, addr)
	}
	conn, err := d.DialContext(ctx, network, net.JoinHostPort("127.0.0.1", port))
	if err != nil {
		return d.DialContext(ctx, network, net.JoinHostPort("::1", port))
	}
	return conn, nil
}

func rootCause(err error) error {
	for {
		next := errors.Unwrap(err)
		if next == nil {
			return err
		}
		err = next
	}
}

// browserNames are the Chromium binaries on PATH that take the headless
// screenshot flags, in the order to prefer them.
var browserNames = []string{"chrome-headless-shell", "chromium", "chromium-browser", "google-chrome", "google-chrome-stable"}

// findOrInstallBrowser returns a Chromium binary: the one named by
// VESPER_SCREENSHOT_BROWSER, the image's, one on PATH, one a project's
// Playwright already downloaded, or a freshly downloaded one.
func findOrInstallBrowser(ctx context.Context, e env, status io.Writer) (string, error) {
	if p := strings.TrimSpace(e.getenv("VESPER_SCREENSHOT_BROWSER")); p != "" {
		if !isExecutable(p) {
			return "", fmt.Errorf("VESPER_SCREENSHOT_BROWSER=%s isn't an executable file", p)
		}
		return p, nil
	}
	userDir := filepath.Join(e.homeDir, ".cache", "vesper-screenshot")
	dirs := []string{e.imageDir, userDir}
	if p := strings.TrimSpace(e.getenv("PLAYWRIGHT_BROWSERS_PATH")); p != "" {
		dirs = append(dirs, p)
	}
	dirs = append(dirs, filepath.Join(e.homeDir, ".cache", "ms-playwright"))

	if p := playwrightBrowser(dirs[:2]); p != "" {
		return p, nil
	}
	for _, name := range browserNames {
		if p, err := e.lookPath(name); err == nil {
			return p, nil
		}
	}
	if p := playwrightBrowser(dirs[2:]); p != "" {
		return p, nil
	}
	fmt.Fprintf(status, "screenshot: no Chromium in this VM yet; downloading it once (about 300 MB)\n")
	if err := e.install(ctx, userDir, status); err != nil {
		return "", fmt.Errorf("download Chromium: %w", err)
	}
	if p := playwrightBrowser([]string{userDir}); p != "" {
		return p, nil
	}
	return "", fmt.Errorf("Chromium was downloaded to %s but no browser binary is there", userDir)
}

// playwrightBrowser finds the newest Chromium in Playwright-layout browser
// directories, preferring the smaller headless shell over a full Chromium.
func playwrightBrowser(dirs []string) string {
	patterns := []string{
		"chromium_headless_shell-*/chrome-headless-shell-*/chrome-headless-shell",
		"chromium_headless_shell-*/chrome-linux*/headless_shell",
		"chromium-*/chrome-linux*/chrome",
	}
	for _, dir := range dirs {
		for _, pattern := range patterns {
			matches, _ := filepath.Glob(filepath.Join(dir, pattern))
			sort.Slice(matches, func(i, j int) bool { return revision(matches[i], dir) > revision(matches[j], dir) })
			for _, m := range matches {
				if isExecutable(m) {
					return m
				}
			}
		}
	}
	return ""
}

// revision is the number after the dash in a Playwright browser directory
// (chromium_headless_shell-1255), 0 when there's none.
func revision(path, dir string) int {
	rel, err := filepath.Rel(dir, path)
	if err != nil {
		return 0
	}
	first, _, _ := strings.Cut(filepath.ToSlash(rel), "/")
	_, n, _ := strings.Cut(first, "-")
	rev, _ := strconv.Atoi(n)
	return rev
}

func isExecutable(path string) bool {
	st, err := os.Stat(path)
	return err == nil && st.Mode().IsRegular() && st.Mode()&0o111 != 0
}

func installChromium(ctx context.Context, dir string, status io.Writer) error {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	cmd := exec.CommandContext(ctx, "npx", "--yes", "playwright@"+playwrightVersion, "install", "chromium-headless-shell")
	cmd.Env = append(os.Environ(), "PLAYWRIGHT_BROWSERS_PATH="+dir)
	cmd.Stdout, cmd.Stderr = status, status
	return cmd.Run()
}

type captureOpts struct {
	URL, Out      string
	Width, Height int
	WaitMS        int
	Dark          bool
}

// browserArgs are the headless Chromium flags for one capture.
func browserArgs(o captureOpts, profileDir string) []string {
	args := []string{
		"--headless",
		"--screenshot=" + o.Out,
		fmt.Sprintf("--window-size=%d,%d", o.Width, o.Height),
		"--hide-scrollbars",
		"--no-first-run",
		"--disable-gpu",
		"--user-data-dir=" + profileDir,
		// Virtual time runs the page's timers up to the budget without
		// waiting in real time, and pauses while resources load, so the
		// capture is the settled page.
		fmt.Sprintf("--virtual-time-budget=%d", o.WaitMS),
	}
	if o.Dark {
		// Blink's PreferredColorScheme enum: 0 is dark.
		args = append(args, "--blink-settings=preferredColorScheme=0")
	}
	return append(args, o.URL)
}

func capture(ctx context.Context, browser string, o captureOpts) error {
	profile, err := os.MkdirTemp("", "vesper-screenshot-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(profile)

	ctx, cancel := context.WithTimeout(ctx, captureTimeout)
	defer cancel()
	var log bytes.Buffer
	cmd := exec.CommandContext(ctx, browser, browserArgs(o, profile)...)
	cmd.Stdout, cmd.Stderr = &log, &log
	runErr := cmd.Run()
	if ctx.Err() == context.DeadlineExceeded {
		return fmt.Errorf("%s didn't finish rendering within %s", o.URL, captureTimeout)
	}
	if st, err := os.Stat(o.Out); err != nil || st.Size() == 0 {
		// Chromium exits 0 without a file when the page can't be loaded, so
		// its log is the only explanation there is.
		detail := lastLines(log.String(), 6)
		if runErr != nil {
			return fmt.Errorf("Chromium failed on %s (%v)\n%s", o.URL, runErr, detail)
		}
		return fmt.Errorf("Chromium wrote no image for %s; is the page reachable?\n%s", o.URL, detail)
	}
	return nil
}

func lastLines(s string, n int) string {
	lines := strings.Split(strings.TrimRight(s, "\n"), "\n")
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return strings.Join(lines, "\n")
}
