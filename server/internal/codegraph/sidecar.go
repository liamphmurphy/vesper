package codegraph

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
)

// ResolveSidecarBin locates the vesper-codegraph Rust sidecar binary:
//  1. Disabled when VESPER_CODEGRAPH_BACKEND=go
//  2. VESPER_CODEGRAPH_BIN environment override
//  3. Beside the running executable (Vesper.app/Contents/Resources/bin)
//  4. Checkout staged/build directories walking up from cwd
//  5. PATH
//
// Returns "" when unavailable so callers seamlessly fall back to the pure-Go
// parsers.
func ResolveSidecarBin() string {
	if strings.EqualFold(strings.TrimSpace(os.Getenv("VESPER_CODEGRAPH_BACKEND")), "go") {
		return ""
	}
	if env := strings.TrimSpace(os.Getenv("VESPER_CODEGRAPH_BIN")); env != "" {
		if isExecutableFile(env) {
			return env
		}
		return ""
	}
	if exe, err := os.Executable(); err == nil {
		if adj := filepath.Join(filepath.Dir(exe), "vesper-codegraph"); isExecutableFile(adj) {
			return adj
		}
	}
	if found := findCheckoutSidecarBin("vesper-codegraph"); found != "" {
		return found
	}
	if found, err := exec.LookPath("vesper-codegraph"); err == nil {
		return found
	}
	return ""
}

func findCheckoutSidecarBin(name string) string {
	dir, err := os.Getwd()
	if err != nil {
		return ""
	}
	for range 6 {
		for _, rel := range []string{
			filepath.Join("macos", "staged", "bin", name),
			filepath.Join("rust", "target", "release", name),
			filepath.Join("rust", "target", "debug", name),
		} {
			cand := filepath.Join(dir, rel)
			if isExecutableFile(cand) {
				return cand
			}
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	return ""
}

func isExecutableFile(p string) bool {
	info, err := os.Stat(p)
	return err == nil && !info.IsDir() && info.Mode()&0o111 != 0
}

type sidecarWorker struct {
	mu      sync.Mutex
	binPath string
	cmd     *exec.Cmd
	stdin   io.WriteCloser
	reader  *bufio.Reader
}

var defaultSidecar = &sidecarWorker{}

type sidecarFileInput struct {
	Path       string `json:"path"`
	ContentB64 string `json:"content_b64"`
}

type sidecarParseBatchReq struct {
	Op    string             `json:"op"`
	Files []sidecarFileInput `json:"files"`
}

type sidecarParseBatchResp struct {
	OK    bool         `json:"ok"`
	Error string       `json:"error,omitempty"`
	Files []ParsedFile `json:"files"`
}

type sidecarGrepReq struct {
	Op              string `json:"op"`
	Root            string `json:"root"`
	Pattern         string `json:"pattern"`
	Literal         bool   `json:"literal,omitempty"`
	CaseInsensitive bool   `json:"case_insensitive,omitempty"`
	PathPrefix      string `json:"path_prefix,omitempty"`
	Glob            string `json:"glob,omitempty"`
	MaxHits         int    `json:"max_hits,omitempty"`
}

type sidecarGrepResp struct {
	OK        bool         `json:"ok"`
	Error     string       `json:"error,omitempty"`
	Hits      []RawGrepHit `json:"hits"`
	Truncated bool         `json:"truncated"`
}

func (w *sidecarWorker) closeLocked() {
	if w.stdin != nil {
		_ = w.stdin.Close()
		w.stdin = nil
	}
	if w.cmd != nil {
		if w.cmd.Process != nil {
			_ = w.cmd.Process.Kill()
		}
		_ = w.cmd.Wait()
		w.cmd = nil
	}
	w.reader = nil
	w.binPath = ""
}

func (w *sidecarWorker) ensureStartedLocked(bin string) error {
	if w.cmd != nil && w.binPath == bin {
		return nil
	}
	w.closeLocked()

	cmd := exec.Command(bin, "--serve")
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return err
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		_ = stdin.Close()
		return err
	}
	cmd.Stderr = io.Discard
	if err := cmd.Start(); err != nil {
		_ = stdin.Close()
		return err
	}
	w.binPath = bin
	w.cmd = cmd
	w.stdin = stdin
	w.reader = bufio.NewReaderSize(stdout, 128*1024)
	return nil
}

func (w *sidecarWorker) roundTrip(bin string, req any, resp any) error {
	payload, err := json.Marshal(req)
	if err != nil {
		return err
	}
	payload = append(payload, '\n')

	w.mu.Lock()
	defer w.mu.Unlock()

	var lastErr error
	for range 2 {
		if err := w.ensureStartedLocked(bin); err != nil {
			lastErr = err
			w.closeLocked()
			continue
		}
		if _, err := w.stdin.Write(payload); err != nil {
			lastErr = err
			w.closeLocked()
			continue
		}
		line, err := w.reader.ReadBytes('\n')
		if err != nil && len(line) == 0 {
			lastErr = err
			w.closeLocked()
			continue
		}
		if err := json.Unmarshal(bytes.TrimSpace(line), resp); err != nil {
			lastErr = err
			w.closeLocked()
			continue
		}
		return nil
	}
	return lastErr
}

// parseFilesViaSidecar parses a batch of normalized files with vesper-codegraph.
// Returns (result, true) on success, or (nil, false) when the sidecar is not
// available so callers fall back to pure-Go parsing.
func parseFilesViaSidecar(files []FileEntry) (map[string]*ParsedFile, bool) {
	if len(files) == 0 {
		return map[string]*ParsedFile{}, true
	}
	bin := ResolveSidecarBin()
	if bin == "" {
		return nil, false
	}

	inputs := make([]sidecarFileInput, len(files))
	for i, f := range files {
		inputs[i] = sidecarFileInput{
			Path:       f.Path,
			ContentB64: base64.StdEncoding.EncodeToString(f.Content),
		}
	}

	var resp sidecarParseBatchResp
	if err := defaultSidecar.roundTrip(bin, sidecarParseBatchReq{
		Op:    "parse_batch",
		Files: inputs,
	}, &resp); err != nil || !resp.OK || len(resp.Files) != len(files) {
		return nil, false
	}

	out := make(map[string]*ParsedFile, len(resp.Files))
	for i := range resp.Files {
		pf := resp.Files[i]
		out[pf.Path] = &pf
	}
	return out, true
}

// GrepDirSidecar runs native ripgrep-engine search via vesper-codegraph when
// available. Returns (hits, truncated, usedSidecar, err).
func GrepDirSidecar(root string, q GrepQuery, maxRaw int) ([]RawGrepHit, bool, bool, error) {
	bin := ResolveSidecarBin()
	if bin == "" {
		return nil, false, false, nil
	}
	if strings.TrimSpace(q.Pattern) == "" {
		return nil, false, true, errors.New("pattern is required")
	}

	var resp sidecarGrepResp
	err := defaultSidecar.roundTrip(bin, sidecarGrepReq{
		Op:              "grep",
		Root:            root,
		Pattern:         q.Pattern,
		Literal:         q.Literal,
		CaseInsensitive: q.CaseInsensitive,
		PathPrefix:      q.PathPrefix,
		Glob:            q.Glob,
		MaxHits:         maxRaw,
	}, &resp)
	if err != nil {
		return nil, false, false, nil
	}
	if !resp.OK {
		return nil, false, true, fmt.Errorf("vesper-codegraph grep: %s", resp.Error)
	}
	return resp.Hits, resp.Truncated, true, nil
}
