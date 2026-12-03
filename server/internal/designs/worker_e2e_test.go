package designs

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestWorkerLiveDesignWorkerE2E(t *testing.T) {
	req := os.Getenv("VESPER_REQUIRE_DESIGN_WORKER_E2E") == "1"
	nodeBin, err := exec.LookPath("node")
	if err != nil {
		if req {
			t.Fatalf("node required: %v", err)
		}
		t.Skip("node not installed")
	}
	workerDir, err := filepath.Abs(filepath.Join("..", "..", "..", "design-worker"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(workerDir, "node_modules")); err != nil {
		if req {
			t.Fatalf("design-worker/node_modules required: %v", err)
		}
		t.Skip("design-worker/node_modules not installed")
	}

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	port := ln.Addr().(*net.TCPAddr).Port
	_ = ln.Close()

	const token = "e2e-design-worker-token"
	var stderr bytes.Buffer
	cmd := exec.Command(nodeBin, "--experimental-strip-types", "src/main.ts")
	cmd.Dir = workerDir
	cmd.Env = append(os.Environ(), fmt.Sprintf("PORT=%d", port), "HOSTNAME=127.0.0.1", "DESIGN_WORKER_TOKEN="+token)
	cmd.Stderr = &stderr
	if err := cmd.Start(); err != nil {
		t.Fatalf("start design-worker: %v", err)
	}
	t.Cleanup(func() {
		if cmd.Process != nil {
			_ = cmd.Process.Kill()
		}
		_ = cmd.Wait()
	})

	addr := fmt.Sprintf("127.0.0.1:%d", port)
	for deadline := time.Now().Add(15 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		if c, derr := net.DialTimeout("tcp", addr, 200*time.Millisecond); derr == nil {
			_ = c.Close()
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("design-worker never listened on %s: %s", addr, stderr.String())
		}
	}

	raw, err := os.ReadFile(filepath.Join("..", "..", "..", "docs", "design", "fixtures", "acceptance-design.json"))
	if err != nil {
		t.Fatalf("read acceptance-design.json: %v", err)
	}
	acceptance := string(raw)
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	w := &Worker{URL: fmt.Sprintf("http://%s/internal/designs", addr), Token: token}

	if r, err := w.Render(ctx, RenderRequest{Body: acceptance, Node: "n_pay", Scale: 1}); err != nil || !bytes.HasPrefix(r.PNG, []byte{0x89, 'P', 'N', 'G'}) || r.W <= 0 || r.H <= 0 {
		t.Fatalf("Render: err=%v len=%d W=%d H=%d stderr=%s", err, len(r.PNG), r.W, r.H, stderr.String())
	}
	if pages, err := w.Layout(ctx, acceptance, ""); err != nil || len(pages) == 0 || pages[0].Boxes["n_pay"].W <= 0 {
		t.Fatalf("Layout: err=%v pages=%+v", err, pages)
	}
	if insp, err := w.Inspect(ctx, acceptance, "n_pay", "tailwind"); err != nil || !strings.Contains(fmt.Sprint(insp["code"]), "bg-panel") {
		t.Fatalf("Inspect: err=%v code=%v", err, insp["code"])
	}
	minimal := `{"schema":1,"mode":"light","token_sets":{},"assets":{},"links":[],"pages":[{"id":"p_one","name":"One","children":[]}]}`
	mmd := "flowchart LR\nA[Start] --> B[Finish]"
	if imp, err := w.Import(ctx, ImportRequest{Body: minimal, Page: "p_one", Mermaid: &mmd}); err != nil || imp.Node["type"] != "section" {
		t.Fatalf("Import: err=%v node=%+v", err, imp.Node)
	}
	var rej *RejectedError
	if _, err := w.RenderPDF(ctx, PDFRenderRequest{HTML: ""}); !errors.As(err, &rej) || rej.Status != 400 {
		t.Fatalf("expected 400 RejectedError for empty PDF HTML, got %v", err)
	}
	if _, err := (&Worker{URL: w.URL, Token: "wrong-token"}).Layout(ctx, acceptance, ""); !errors.Is(err, ErrUnavailable) {
		t.Fatalf("expected ErrUnavailable for bad token, got %v", err)
	}
}
