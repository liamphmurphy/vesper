package macclient

import (
	"archive/tar"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/guestproto"
)

func TestRelDir(t *testing.T) {
	t.Parallel()

	base := filepath.Join(t.TempDir(), "ws")
	got, err := RelDir(base, base)
	if err != nil || got != "" {
		t.Fatalf("RelDir(base, base) = (%q, %v), want (\"\", nil)", got, err)
	}

	got, err = RelDir(base, filepath.Join(base, "sub", "pkg"))
	if err != nil || got != "sub/pkg" {
		t.Fatalf("RelDir(nested) = (%q, %v), want (\"sub/pkg\", nil)", got, err)
	}

	if _, err := RelDir(base, filepath.Dir(base)); err == nil {
		t.Fatal("RelDir(parent) succeeded, want error")
	}
	if _, err := RelDir(base, filepath.Join(filepath.Dir(base), "other")); err == nil {
		t.Fatal("RelDir(sibling) succeeded, want error")
	}
}

func TestStart(t *testing.T) {
	t.Parallel()

	t.Run("streams progress lines until ready", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path != guestproto.MacPathStart || r.Method != http.MethodPost {
				t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
			}
			for _, st := range []guestproto.MacStatus{
				{Status: "waiting", Message: "waiting for slot"},
				{Status: "booting", Message: ""},
				{Status: "booting", Message: "booting macOS VM"},
				{Status: "ready"},
			} {
				b, _ := json.Marshal(st)
				_, _ = w.Write(append(b, '\n'))
			}
		}))
		defer srv.Close()

		var status bytes.Buffer
		c := &Client{BaseURL: srv.URL + "/", HTTP: srv.Client(), Status: &status}
		if err := c.Start(context.Background()); err != nil {
			t.Fatalf("Start: %v", err)
		}
		want := "mac: waiting for slot\nmac: booting macOS VM\n"
		if status.String() != want {
			t.Fatalf("Status = %q, want %q", status.String(), want)
		}
	})

	t.Run("returns broker error status", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(`{"status":"error","message":"golden image corrupt"}` + "\n"))
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		err := c.Start(context.Background())
		if err == nil || !strings.Contains(err.Error(), "golden image corrupt") {
			t.Fatalf("Start err = %v, want golden image corrupt", err)
		}
	})

	t.Run("404 maps to ErrNotEnabled", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.NotFoundHandler())
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		if err := c.Start(context.Background()); !errors.Is(err, ErrNotEnabled) {
			t.Fatalf("Start(404) = %v, want ErrNotEnabled", err)
		}
	})

	t.Run("500 includes status and trimmed body", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			http.Error(w, "vm pool exhausted\n", http.StatusServiceUnavailable)
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		err := c.Start(context.Background())
		if err == nil || !strings.Contains(err.Error(), "503") || !strings.Contains(err.Error(), "vm pool exhausted") {
			t.Fatalf("Start(503) = %v", err)
		}
	})

	t.Run("malformed JSON line fails", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte("not-json\n"))
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		if err := c.Start(context.Background()); err == nil || !strings.Contains(err.Error(), "bad status line") {
			t.Fatalf("Start(bad json) = %v", err)
		}
	})

	t.Run("stream ending without ready fails", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(`{"status":"booting","message":"starting"}` + "\n"))
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		if err := c.Start(context.Background()); err == nil || !strings.Contains(err.Error(), "without saying the VM is ready") {
			t.Fatalf("Start(eof) = %v", err)
		}
	})
}

func TestAgentLog(t *testing.T) {
	t.Parallel()

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != guestproto.MacPathAgentLog {
			http.NotFound(w, r)
			return
		}
		_, _ = w.Write([]byte("guestd ready\n"))
	}))
	defer srv.Close()

	c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
	got, err := c.AgentLog(context.Background())
	if err != nil || got != "guestd ready\n" {
		t.Fatalf("AgentLog = (%q, %v)", got, err)
	}

	srv404 := httptest.NewServer(http.NotFoundHandler())
	defer srv404.Close()
	if _, err := (&Client{BaseURL: srv404.URL, HTTP: srv404.Client()}).AgentLog(context.Background()); !errors.Is(err, ErrNotEnabled) {
		t.Fatalf("AgentLog(404) = %v, want ErrNotEnabled", err)
	}
}

func runGit(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", append([]string{"-C", dir}, args...)...)
	cmd.Env = append(os.Environ(),
		"GIT_AUTHOR_NAME=Test",
		"GIT_AUTHOR_EMAIL=test@example.com",
		"GIT_COMMITTER_NAME=Test",
		"GIT_COMMITTER_EMAIL=test@example.com",
	)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, out)
	}
}

func TestListFiles(t *testing.T) {
	t.Parallel()

	ws := t.TempDir()
	repo := filepath.Join(ws, "repos", "app")
	if err := os.MkdirAll(filepath.Join(repo, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	runGit(t, repo, "init", "-q")

	mustWrite := func(rel, content string) {
		t.Helper()
		full := filepath.Join(repo, rel)
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	mustWrite(".gitignore", "ignored.log\n")
	mustWrite("tracked.txt", "hello")
	mustWrite("deleted.txt", "gone soon")
	runGit(t, repo, "add", ".gitignore", "tracked.txt", "deleted.txt")
	runGit(t, repo, "commit", "-q", "-m", "init")

	// Untracked non-ignored, ignored, deleted-in-worktree, and symlink.
	mustWrite("sub/untracked.txt", "new")
	mustWrite("ignored.log", "secret")
	if err := os.Remove(filepath.Join(repo, "deleted.txt")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("tracked.txt", filepath.Join(repo, "link.txt")); err != nil {
		t.Fatal(err)
	}

	m, err := ListFiles(context.Background(), ws, repo)
	if err != nil {
		t.Fatalf("ListFiles: %v", err)
	}
	if m.Root != "repos/app" {
		t.Fatalf("Root = %q, want repos/app", m.Root)
	}
	var paths []string
	for _, f := range m.Files {
		paths = append(paths, f.Path)
	}
	slices.Sort(paths)
	want := []string{
		"repos/app/.gitignore",
		"repos/app/link.txt",
		"repos/app/sub/untracked.txt",
		"repos/app/tracked.txt",
	}
	if !slices.Equal(paths, want) {
		t.Fatalf("paths = %v, want %v", paths, want)
	}

	// Root outside workspace is rejected.
	if _, err := ListFiles(context.Background(), repo, ws); err == nil {
		t.Fatal("ListFiles outside workspace succeeded, want error")
	}

	// Non-git directory fails.
	nonGit := filepath.Join(ws, "plain")
	if err := os.MkdirAll(nonGit, 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := ListFiles(context.Background(), ws, nonGit); err == nil {
		t.Fatal("ListFiles on non-git dir succeeded, want error")
	}
}

func TestSync(t *testing.T) {
	t.Parallel()

	ws := t.TempDir()
	if err := os.MkdirAll(filepath.Join(ws, "pkg"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(ws, "pkg", "hello.txt"), []byte("hello world"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("hello.txt", filepath.Join(ws, "pkg", "alias.txt")); err != nil {
		t.Fatal(err)
	}

	manifest := guestproto.MacManifest{
		Root: "pkg",
		Files: []guestproto.MacFile{
			{Path: "pkg/hello.txt", Size: 11},
			{Path: "pkg/alias.txt"},
		},
	}

	var gotManifest guestproto.MacManifest
	gotTar := map[string]string{}
	gotLinks := map[string]string{}

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case guestproto.MacPathPlan:
			var req guestproto.MacManifest
			if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
			_ = json.NewEncoder(w).Encode(guestproto.MacPlanResp{Need: []string{"pkg/hello.txt", "pkg/alias.txt"}})
		case guestproto.MacPathUpload:
			var err error
			gotManifest, err = guestproto.ReadMacManifest(r.Body)
			if err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
			tr := tar.NewReader(r.Body)
			for {
				hdr, err := tr.Next()
				if errors.Is(err, io.EOF) {
					break
				}
				if err != nil {
					http.Error(w, err.Error(), http.StatusBadRequest)
					return
				}
				switch hdr.Typeflag {
				case tar.TypeReg:
					b, _ := io.ReadAll(tr)
					gotTar[hdr.Name] = string(b)
				case tar.TypeSymlink:
					gotLinks[hdr.Name] = hdr.Linkname
				}
			}
			w.WriteHeader(http.StatusOK)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
	sent, err := c.Sync(context.Background(), ws, manifest)
	if err != nil {
		t.Fatalf("Sync: %v", err)
	}
	if sent != 2 {
		t.Fatalf("sent = %d, want 2", sent)
	}
	if gotManifest.Root != "pkg" || len(gotManifest.Files) != 2 {
		t.Fatalf("uploaded manifest = %+v", gotManifest)
	}
	if gotTar["pkg/hello.txt"] != "hello world" {
		t.Fatalf("uploaded file = %q, want %q", gotTar["pkg/hello.txt"], "hello world")
	}
	if gotLinks["pkg/alias.txt"] != "hello.txt" {
		t.Fatalf("uploaded symlink = %q, want hello.txt", gotLinks["pkg/alias.txt"])
	}
}

func writeExecFrames(t *testing.T, w io.Writer, stdout, stderr []byte, exit *guestproto.ExecExit) {
	t.Helper()
	if len(stdout) > 0 {
		if err := guestproto.WriteFrame(w, guestproto.Frame{Type: guestproto.FrameStdout, Data: stdout}); err != nil {
			t.Fatal(err)
		}
	}
	if len(stderr) > 0 {
		if err := guestproto.WriteFrame(w, guestproto.Frame{Type: guestproto.FrameStderr, Data: stderr}); err != nil {
			t.Fatal(err)
		}
	}
	if exit != nil {
		b, err := json.Marshal(exit)
		if err != nil {
			t.Fatal(err)
		}
		if err := guestproto.WriteFrame(w, guestproto.Frame{Type: guestproto.FrameExecExit, Data: b}); err != nil {
			t.Fatal(err)
		}
	}
}

func TestExec(t *testing.T) {
	t.Parallel()

	t.Run("streams stdout, stderr, and exit code", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			var req guestproto.MacExecReq
			if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
			if !slices.Equal(req.Argv, []string{"swift", "test"}) || req.Dir != "macos" {
				t.Errorf("unexpected exec req: %+v", req)
			}
			writeExecFrames(t, w, []byte("ok\n"), []byte("warn\n"), &guestproto.ExecExit{Code: 0})
		}))
		defer srv.Close()

		var out, errBuf bytes.Buffer
		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		code, err := c.Exec(context.Background(), guestproto.MacExecReq{Argv: []string{"swift", "test"}, Dir: "macos"}, &out, &errBuf)
		if err != nil || code != 0 {
			t.Fatalf("Exec = (%d, %v), want (0, nil)", code, err)
		}
		if out.String() != "ok\n" || errBuf.String() != "warn\n" {
			t.Fatalf("stdout=%q stderr=%q", out.String(), errBuf.String())
		}
	})

	t.Run("propagates non-zero exit and exit error message", func(t *testing.T) {
		t.Parallel()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			writeExecFrames(t, w, nil, nil, &guestproto.ExecExit{Code: 42, Error: "command killed"})
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		code, err := c.Exec(context.Background(), guestproto.MacExecReq{Argv: []string{"false"}}, io.Discard, io.Discard)
		if code != 42 || err == nil || !strings.Contains(err.Error(), "command killed") {
			t.Fatalf("Exec = (%d, %v), want (42, command killed)", code, err)
		}
	})

	t.Run("handles truncated stream and unexpected frame type", func(t *testing.T) {
		t.Parallel()
		// Truncated stream (no exit frame).
		var truncated bytes.Buffer
		writeExecFrames(t, &truncated, []byte("partial"), nil, nil)
		if code, err := readExecStream(&truncated, io.Discard, io.Discard); code != -1 || err == nil || !strings.Contains(err.Error(), "ended before the command did") {
			t.Fatalf("truncated = (%d, %v)", code, err)
		}

		// Unexpected frame type.
		var bad bytes.Buffer
		if err := guestproto.WriteFrame(&bad, guestproto.Frame{Type: 99, Data: []byte("x")}); err != nil {
			t.Fatal(err)
		}
		if code, err := readExecStream(&bad, io.Discard, io.Discard); code != -1 || err == nil || !strings.Contains(err.Error(), "unexpected frame type") {
			t.Fatalf("unexpected frame = (%d, %v)", code, err)
		}
	})
}

func makeTarArchive(t *testing.T, fn func(*tar.Writer)) []byte {
	t.Helper()
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	fn(tw)
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestPull(t *testing.T) {
	t.Parallel()

	t.Run("extracts files, dirs, symlinks and overwrites existing files", func(t *testing.T) {
		t.Parallel()
		ws := t.TempDir()
		if err := os.MkdirAll(filepath.Join(ws, "out"), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(ws, "out", "report.txt"), []byte("stale"), 0o644); err != nil {
			t.Fatal(err)
		}

		archive := makeTarArchive(t, func(tw *tar.Writer) {
			_ = tw.WriteHeader(&tar.Header{Name: "./out/empty-dir", Typeflag: tar.TypeDir, Mode: 0o755})
			body := []byte("fresh build artifact")
			_ = tw.WriteHeader(&tar.Header{Name: "./out/report.txt", Typeflag: tar.TypeReg, Mode: 0o644, Size: int64(len(body))})
			_, _ = tw.Write(body)
			_ = tw.WriteHeader(&tar.Header{Name: "out/latest.txt", Typeflag: tar.TypeSymlink, Linkname: "report.txt"})
		})

		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			var req guestproto.MacPullReq
			if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
			if !slices.Equal(req.Paths, []string{"out"}) {
				t.Errorf("pull paths = %v, want [out]", req.Paths)
			}
			writeExecFrames(t, w, archive, []byte("tar notice\n"), &guestproto.ExecExit{Code: 0})
		}))
		defer srv.Close()

		var errBuf bytes.Buffer
		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		if err := c.Pull(context.Background(), ws, []string{"out"}, &errBuf); err != nil {
			t.Fatalf("Pull: %v", err)
		}
		if errBuf.String() != "tar notice\n" {
			t.Fatalf("stderr = %q, want tar notice", errBuf.String())
		}
		got, err := os.ReadFile(filepath.Join(ws, "out", "report.txt"))
		if err != nil || string(got) != "fresh build artifact" {
			t.Fatalf("report.txt = (%q, %v)", got, err)
		}
		if info, err := os.Stat(filepath.Join(ws, "out", "empty-dir")); err != nil || !info.IsDir() {
			t.Fatalf("empty-dir stat = (%v, %v)", info, err)
		}
		link, err := os.Readlink(filepath.Join(ws, "out", "latest.txt"))
		if err != nil || link != "report.txt" {
			t.Fatalf("latest.txt symlink = (%q, %v)", link, err)
		}
	})

	t.Run("rejects path traversal entries in tar archive", func(t *testing.T) {
		t.Parallel()
		ws := t.TempDir()
		archive := makeTarArchive(t, func(tw *tar.Writer) {
			body := []byte("pwned")
			_ = tw.WriteHeader(&tar.Header{Name: "../escape.txt", Typeflag: tar.TypeReg, Mode: 0o644, Size: int64(len(body))})
			_, _ = tw.Write(body)
		})
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			writeExecFrames(t, w, archive, nil, &guestproto.ExecExit{Code: 0})
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		err := c.Pull(context.Background(), ws, []string{"out"}, io.Discard)
		if err == nil || !strings.Contains(err.Error(), "leaves the workspace") {
			t.Fatalf("Pull(traversal) = %v, want leaves the workspace error", err)
		}
	})

	t.Run("returns error when remote tar exits non-zero", func(t *testing.T) {
		t.Parallel()
		ws := t.TempDir()
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			writeExecFrames(t, w, nil, []byte("tar: missing path\n"), &guestproto.ExecExit{Code: 2})
		}))
		defer srv.Close()

		c := &Client{BaseURL: srv.URL, HTTP: srv.Client()}
		err := c.Pull(context.Background(), ws, []string{"missing"}, io.Discard)
		if err == nil || !strings.Contains(err.Error(), "exited 2") {
			t.Fatalf("Pull(exit 2) = %v", err)
		}
	})
}
