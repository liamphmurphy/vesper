package runner

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"path"
	"strings"
	"sync"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/guestproto"
)

var _ RunPTYBackend = (*MicroVM)(nil)

func resolveRunWorkDir(repoDir string) string {
	repoDir = strings.TrimSpace(repoDir)
	if repoDir == "" || repoDir == "." {
		return workspacePath
	}
	if strings.HasPrefix(repoDir, "/") {
		return path.Clean(repoDir)
	}
	return path.Clean(path.Join(workspacePath, repoDir))
}

// OpenRunPTY attaches an interactive tmux/LazyVim PTY directly inside a chat
// run's microVM checkout, holding a VM reference until the PTY closes so the
// guest stays awake and at full memory while the person edits.
func (b *MicroVM) OpenRunPTY(ctx context.Context, runID, workDir string, cols, rows int) (DevPTY, error) {
	rvm, err := b.acquireVM(ctx, runID)
	if err != nil {
		return nil, err
	}
	rvm.mu.Lock()
	vm := rvm.vm
	rvm.mu.Unlock()
	if vm == nil {
		b.releaseVM(rvm)
		return nil, fmt.Errorf("run microVM %s is not running", runID)
	}

	rCols, rRows := uint16(120), uint16(36)
	if cols > 0 {
		rCols = uint16(cols)
	}
	if rows > 0 {
		rRows = uint16(rows)
	}
	envMap := b.devShellEnv()
	envMap["TERM"] = "xterm-256color"
	envMap["VESPER_STEP_INTO_RUN"] = "1"
	dir := resolveRunWorkDir(workDir)

	cmd := "if command -v tmux >/dev/null 2>&1; then exec tmux -u new-session -A -s vesper-run; fi; exec bash -l"
	rp, err := vm.Client().StartExec(ctx, guestproto.ExecReq{
		Argv: []string{"sh", "-c", cmd},
		Env:  envMap,
		Dir:  dir,
		UID:  1000,
		GID:  1000,
		TTY:  true,
		Rows: rRows,
		Cols: rCols,
	})
	if err != nil {
		b.releaseVM(rvm)
		return nil, err
	}
	return &microvmRunPTY{b: b, rvm: rvm, rp: rp, stdin: rp.Stdin()}, nil
}

// ExecRunGit runs a short non-interactive git command inside the chat run's
// microVM checkout (for checkpointing base_sha, computing human diffs, or
// reverting edits) and releases the VM lease immediately on completion.
func (b *MicroVM) ExecRunGit(ctx context.Context, runID, workDir, script string) (string, int, error) {
	rvm, err := b.acquireVM(ctx, runID)
	if err != nil {
		return "", -1, err
	}
	defer b.releaseVM(rvm)
	rvm.mu.Lock()
	vm := rvm.vm
	rvm.mu.Unlock()
	if vm == nil {
		return "", -1, fmt.Errorf("run microVM %s is not running", runID)
	}

	sctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	rp, err := vm.Client().StartExec(sctx, guestproto.ExecReq{
		Argv: []string{"sh", "-c", script},
		Env:  b.devShellEnv(),
		Dir:  resolveRunWorkDir(workDir),
		UID:  1000,
		GID:  1000,
	})
	if err != nil {
		return "", -1, err
	}
	_ = rp.Stdin().Close()

	var mu sync.Mutex
	var out bytes.Buffer
	drain := func(r io.Reader) {
		buf := make([]byte, 16<<10)
		for {
			n, rerr := r.Read(buf)
			if n > 0 {
				mu.Lock()
				if out.Len() < 256<<10 {
					out.Write(buf[:n])
				}
				mu.Unlock()
			}
			if rerr != nil {
				return
			}
		}
	}
	var wg sync.WaitGroup
	wg.Add(2)
	go func() { defer wg.Done(); drain(rp.Stdout()) }()
	go func() { defer wg.Done(); drain(rp.Stderr()) }()
	wg.Wait()

	ex, werr := rp.Wait()
	if werr != nil {
		return out.String(), -1, werr
	}
	if ex.Error != "" && ex.Code == 0 {
		return out.String(), 1, errors.New(ex.Error)
	}
	return out.String(), ex.Code, nil
}

type microvmRunPTY struct {
	b     *MicroVM
	rvm   *runVM
	rp    *guestproto.RemoteProcess
	stdin io.WriteCloser
	once  sync.Once
}

func (p *microvmRunPTY) Read(buf []byte) (int, error)  { return p.rp.Stdout().Read(buf) }
func (p *microvmRunPTY) Write(buf []byte) (int, error) { return p.stdin.Write(buf) }
func (p *microvmRunPTY) Resize(_ context.Context, cols, rows int) error {
	if cols <= 0 || rows <= 0 {
		return nil
	}
	return p.rp.Resize(uint16(rows), uint16(cols))
}
func (p *microvmRunPTY) Close() error {
	var err error
	p.once.Do(func() {
		_ = p.rp.Signal(1) // SIGHUP
		err = p.stdin.Close()
		p.b.releaseVM(p.rvm)
	})
	return err
}
