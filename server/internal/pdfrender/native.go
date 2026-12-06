package pdfrender

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"
)

// DefaultTimeout bounds one render, header and footer bands and previews
// included.
const DefaultTimeout = 40 * time.Second

// maxConcurrent renders run at once; each is a WebKit content process.
const maxConcurrent = 2

// Native runs the vesper-pdf helper bundled in Vesper.app. The zero value
// finds the helper and fonts on its own.
type Native struct {
	// BinPath pins the helper; empty resolves it (see ResolveBin).
	BinPath string
	// FontsDir holds the bundled TTFs (designs/, slides/); empty resolves it
	// (see ResolveFontsDir).
	FontsDir string
	// Timeout bounds one render; zero is DefaultTimeout.
	Timeout time.Duration

	once  sync.Once
	slots chan struct{}
}

// ResolveBin finds the helper: BinPath, then VESPER_PDF_BIN, then beside the
// running executable (Vesper.app's Resources/bin), then the staged Mac
// resources of a checkout, then PATH. Only macOS has one unless BinPath or
// VESPER_PDF_BIN names it.
func (n *Native) ResolveBin() string {
	if n != nil && strings.TrimSpace(n.BinPath) != "" {
		if isExecutable(n.BinPath) {
			return n.BinPath
		}
		return ""
	}
	if env := strings.TrimSpace(os.Getenv("VESPER_PDF_BIN")); env != "" {
		if isExecutable(env) {
			return env
		}
		return ""
	}
	if runtime.GOOS != "darwin" {
		return ""
	}
	if exe, err := os.Executable(); err == nil {
		if adj := filepath.Join(filepath.Dir(exe), "vesper-pdf"); isExecutable(adj) {
			return adj
		}
	}
	for _, rel := range []string{
		filepath.Join("macos", "staged", "bin", "vesper-pdf"),
		filepath.Join("..", "macos", "staged", "bin", "vesper-pdf"),
	} {
		if isExecutable(rel) {
			return rel
		}
	}
	if found, err := exec.LookPath("vesper-pdf"); err == nil {
		return found
	}
	return ""
}

// ResolveFontsDir finds the bundled fonts: FontsDir, then VESPER_PDF_FONTS_DIR,
// then a checkout's design-worker/fonts. Empty means documents fall back to
// system fonts.
func (n *Native) ResolveFontsDir() string {
	candidates := []string{}
	if n != nil && n.FontsDir != "" {
		candidates = append(candidates, n.FontsDir)
	}
	if env := strings.TrimSpace(os.Getenv("VESPER_PDF_FONTS_DIR")); env != "" {
		candidates = append(candidates, env)
	}
	candidates = append(candidates,
		filepath.Join("design-worker", "fonts"),
		filepath.Join("..", "design-worker", "fonts"),
	)
	for _, dir := range candidates {
		if _, err := os.Stat(filepath.Join(dir, bundledFonts[0].path)); err == nil {
			if abs, err := filepath.Abs(dir); err == nil {
				return abs
			}
		}
	}
	return ""
}

// Available reports whether a render can be attempted.
func (n *Native) Available() bool { return n.ResolveBin() != "" }

// summary is what the helper prints on success (RenderSummary in Swift).
type summary struct {
	Pages    int    `json:"pages"`
	PDF      string `json:"pdf"`
	Previews []struct {
		Page   int    `json:"page"`
		Width  int    `json:"width"`
		Height int    `json:"height"`
		File   string `json:"file"`
	} `json:"previews"`
}

// RenderPDF validates the request, runs the helper on it and reads back the
// PDF and previews. A *RejectedError is the request's fault; ErrUnavailable
// is the renderer's.
func (n *Native) RenderPDF(ctx context.Context, in Request) (Result, error) {
	wire, label, err := prepare(in)
	if err != nil {
		return Result{}, err
	}
	bin := n.ResolveBin()
	if bin == "" {
		return Result{}, fmt.Errorf("%w: vesper-pdf isn't installed (it ships with the Mac app)", ErrUnavailable)
	}

	n.once.Do(func() { n.slots = make(chan struct{}, maxConcurrent) })
	select {
	case n.slots <- struct{}{}:
		defer func() { <-n.slots }()
	case <-ctx.Done():
		return Result{}, ctx.Err()
	}

	outDir, err := os.MkdirTemp("", "vesper-pdf-*")
	if err != nil {
		return Result{}, fmt.Errorf("%w: %v", ErrUnavailable, err)
	}
	defer os.RemoveAll(outDir)
	wire.OutDir = outDir
	wire.FontsDir = n.ResolveFontsDir()
	stdin, err := json.Marshal(wire)
	if err != nil {
		return Result{}, err
	}

	timeout := n.Timeout
	if timeout <= 0 {
		timeout = DefaultTimeout
	}
	rctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	cmd := exec.CommandContext(rctx, bin)
	cmd.Stdin = bytes.NewReader(stdin)
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &tailBuffer{buf: &stderr, max: 64 << 10}
	cmd.WaitDelay = 2 * time.Second
	if err := cmd.Run(); err != nil {
		if ctx.Err() != nil {
			return Result{}, ctx.Err()
		}
		if rctx.Err() != nil {
			return Result{}, rejectf("PDF render timed out after %s; simplify the document or split it", timeout)
		}
		msg := helperMessage(stderr.String())
		var exit *exec.ExitError
		if errors.As(err, &exit) && exit.ExitCode() == 2 {
			return Result{}, &RejectedError{Message: msg}
		}
		return Result{}, fmt.Errorf("%w: vesper-pdf failed: %v: %s", ErrUnavailable, err, msg)
	}

	var sum summary
	if err := json.Unmarshal(stdout.Bytes(), &sum); err != nil || sum.PDF == "" {
		return Result{}, fmt.Errorf("%w: unreadable vesper-pdf output", ErrUnavailable)
	}
	pdf, err := readOutput(outDir, sum.PDF)
	if err != nil {
		return Result{}, err
	}
	if len(pdf) == 0 {
		return Result{}, fmt.Errorf("%w: vesper-pdf wrote an empty PDF", ErrUnavailable)
	}
	if len(pdf) > maxPDFBytes {
		return Result{}, rejectf("rendered PDF is over the 25 MB limit")
	}
	res := Result{PDF: pdf, Pages: max(sum.Pages, 1), PageSize: label}
	for _, p := range sum.Previews {
		png, err := readOutput(outDir, p.File)
		if err != nil {
			return Result{}, err
		}
		res.Previews = append(res.Previews, Preview{Page: p.Page, Width: p.Width, Height: p.Height, PNG: png})
	}
	return res, nil
}

// readOutput reads a file the helper named, refusing anything but a plain
// name inside outDir.
func readOutput(outDir, name string) ([]byte, error) {
	if name == "" || filepath.Base(name) != name || name == "." || name == ".." {
		return nil, fmt.Errorf("%w: vesper-pdf named an unexpected file %q", ErrUnavailable, name)
	}
	data, err := os.ReadFile(filepath.Join(outDir, name))
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrUnavailable, err)
	}
	return data, nil
}

// helperMessage is the helper's own error line, without system log noise
// WebKit and AppKit write to stderr around it.
func helperMessage(stderr string) string {
	lines := strings.Split(strings.TrimSpace(stderr), "\n")
	for i := len(lines) - 1; i >= 0; i-- {
		if msg, ok := strings.CutPrefix(strings.TrimSpace(lines[i]), "vesper-pdf: "); ok {
			return msg
		}
	}
	if len(lines) > 0 && lines[len(lines)-1] != "" {
		return strings.TrimSpace(lines[len(lines)-1])
	}
	return "no error message"
}

// tailBuffer keeps roughly the last max bytes of a stream: the helper's
// error is its last line, after whatever WebKit logged, and a chatty WebKit
// mustn't grow memory without bound.
type tailBuffer struct {
	buf *bytes.Buffer
	max int
}

func (t *tailBuffer) Write(p []byte) (int, error) {
	t.buf.Write(p)
	if over := t.buf.Len() - t.max; over > t.max {
		t.buf.Next(over)
	}
	return len(p), nil
}

func isExecutable(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir() && info.Mode()&0o111 != 0
}
