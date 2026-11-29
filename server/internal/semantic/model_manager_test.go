package semantic

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
)

func sha256Hex(b []byte) string {
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func TestEnsureNeuralModelDownloadVerifyResumeAndCache(t *testing.T) {
	files := map[string][]byte{
		"config.json":       []byte(`{"hidden_size":384}`),
		"vocab.txt":         []byte("[PAD]\n[UNK]\n[CLS]\n[SEP]\n"),
		"model.safetensors": bytes.Repeat([]byte("abcd1234"), 128),
	}
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		name := strings.TrimPrefix(r.URL.Path, "/")
		data, ok := files[name]
		if !ok {
			http.NotFound(w, r)
			return
		}
		if rng := r.Header.Get("Range"); strings.HasPrefix(rng, "bytes=") {
			rawStart := strings.TrimSuffix(strings.TrimPrefix(rng, "bytes="), "-")
			if off, err := strconv.Atoi(rawStart); err == nil && off > 0 && off < len(data) {
				w.Header().Set("Content-Length", strconv.Itoa(len(data)-off))
				w.WriteHeader(http.StatusPartialContent)
				_, _ = w.Write(data[off:])
				return
			}
		}
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write(data)
	}))
	defer srv.Close()

	spec := NeuralModelSpec{
		ID:          "test-neural-v1",
		Dim:         384,
		QueryPrefix: defaultRetrievalQueryPrefix,
		Files: []NeuralModelFile{
			{Name: "config.json", URL: srv.URL + "/config.json", SHA256: sha256Hex(files["config.json"])},
			{Name: "vocab.txt", URL: srv.URL + "/vocab.txt", SHA256: sha256Hex(files["vocab.txt"])},
			{Name: "model.safetensors", URL: srv.URL + "/model.safetensors", SHA256: sha256Hex(files["model.safetensors"])},
		},
	}

	dest := filepath.Join(t.TempDir(), "models", spec.ID)
	// Seed a partial download for model.safetensors to exercise HTTP Range resume.
	if err := os.MkdirAll(dest, 0o755); err != nil {
		t.Fatal(err)
	}
	partPath := filepath.Join(dest, "model.safetensors.part."+strconv.Itoa(os.Getpid()))
	if err := os.WriteFile(partPath, files["model.safetensors"][:64], 0o644); err != nil {
		t.Fatal(err)
	}

	gotDir, err := EnsureNeuralModel(context.Background(), spec, dest, srv.Client())
	if err != nil {
		t.Fatalf("EnsureNeuralModel failed: %v", err)
	}
	if gotDir != dest || !hasModelFiles(dest) {
		t.Fatalf("unexpected model dir %q", gotDir)
	}
	if hits.Load() != 3 {
		t.Fatalf("expected 3 HTTP downloads, got %d", hits.Load())
	}

	// Second call must hit the .verified stamp with zero HTTP requests.
	hits.Store(0)
	if _, err := EnsureNeuralModel(context.Background(), spec, dest, srv.Client()); err != nil {
		t.Fatalf("cached EnsureNeuralModel failed: %v", err)
	}
	if hits.Load() != 0 {
		t.Fatalf("expected 0 HTTP requests on verified cache hit, got %d", hits.Load())
	}

	// Corrupt SHA-256 must fail and remove the bad part file without writing dst.
	badSpec := spec
	badSpec.Files = []NeuralModelFile{
		{Name: "config.json", URL: srv.URL + "/config.json", SHA256: strings.Repeat("0", 64)},
	}
	badDest := filepath.Join(t.TempDir(), "bad")
	if _, err := EnsureNeuralModel(context.Background(), badSpec, badDest, srv.Client()); err == nil {
		t.Fatal("expected sha256 mismatch error")
	}
	if _, err := os.Stat(filepath.Join(badDest, "config.json")); !os.IsNotExist(err) {
		t.Fatalf("corrupt file must not be moved into place: %v", err)
	}

	// HTTP 416 with no partial file (offset == 0) must return an error without recursing.
	var r416Hits atomic.Int32
	srv416 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		r416Hits.Add(1)
		w.WriteHeader(http.StatusRequestedRangeNotSatisfiable)
	}))
	defer srv416.Close()
	spec416 := NeuralModelSpec{
		ID:    "test-416",
		Files: []NeuralModelFile{{Name: "config.json", URL: srv416.URL + "/config.json", SHA256: sha256Hex(files["config.json"])}},
	}
	if _, err := EnsureNeuralModel(context.Background(), spec416, filepath.Join(t.TempDir(), "r416"), srv416.Client()); err == nil {
		t.Fatal("expected HTTP 416 error when offset is 0")
	}
	if r416Hits.Load() != 1 {
		t.Fatalf("expected exactly 1 HTTP request on 416 with offset=0, got %d", r416Hits.Load())
	}
}

type mockClosableQueryEmbedder struct {
	model      string
	dim        int
	docVec     []float32
	queryVec   []float32
	closed     atomic.Bool
	docCalls   atomic.Int32
	queryCalls atomic.Int32
}

func (m *mockClosableQueryEmbedder) Model() string { return m.model }
func (m *mockClosableQueryEmbedder) Dim() int      { return m.dim }
func (m *mockClosableQueryEmbedder) Embed(_ context.Context, texts []string) ([][]float32, error) {
	m.docCalls.Add(1)
	out := make([][]float32, len(texts))
	for i := range texts {
		out[i] = append([]float32(nil), m.docVec...)
	}
	return out, nil
}
func (m *mockClosableQueryEmbedder) EmbedQuery(_ context.Context, _ string) ([]float32, error) {
	m.queryCalls.Add(1)
	return append([]float32(nil), m.queryVec...), nil
}
func (m *mockClosableQueryEmbedder) Close() error {
	m.closed.Store(true)
	return nil
}

func TestSwappableEmbedderDelegatesAsymmetricQueriesAndClosesReplaced(t *testing.T) {
	oldEmb := &mockClosableQueryEmbedder{model: "apple-nl-en-v1", dim: 2, docVec: []float32{1, 0}, queryVec: []float32{1, 0}}
	newEmb := &mockClosableQueryEmbedder{model: ModelBGESmallEnV15, dim: 2, docVec: []float32{0, 1}, queryVec: []float32{0.6, 0.8}}

	sw := NewSwappableEmbedder(oldEmb)
	if sw.Model() != "apple-nl-en-v1" {
		t.Fatalf("initial model = %q", sw.Model())
	}

	sw.Swap(newEmb)
	if !oldEmb.closed.Load() {
		t.Fatal("expected replaced embedder to be closed after Swap")
	}
	if sw.Model() != ModelBGESmallEnV15 {
		t.Fatalf("post-swap model = %q", sw.Model())
	}

	qv, err := sw.EmbedQuery(context.Background(), "hello")
	if err != nil || len(qv) != 2 || qv[0] != 0.6 {
		t.Fatalf("EmbedQuery = %v, err=%v", qv, err)
	}
	if newEmb.queryCalls.Load() != 1 || newEmb.docCalls.Load() != 0 {
		t.Fatalf("expected 1 query call and 0 doc calls, got q=%d d=%d", newEmb.queryCalls.Load(), newEmb.docCalls.Load())
	}
	if err := sw.Close(); err != nil || !newEmb.closed.Load() {
		t.Fatalf("expected active embedder closed on SwappableEmbedder.Close, err=%v", err)
	}
}

func TestNativeMacEmbedderStubAsymmetricWireProtocol(t *testing.T) {
	dir := t.TempDir()
	argsFile := filepath.Join(dir, "args.txt")
	stubPath := filepath.Join(dir, "vesper-embed-stub")
	script := `#!/usr/bin/env python3
import json, sys
with open(` + strconv.Quote(argsFile) + `, "w") as f:
    f.write("\n".join(sys.argv[1:]))
for line in sys.stdin:
    req = json.loads(line)
    it = req.get("input_type", "")
    vecs = [[0.0, 1.0] if it == "query" else [1.0, 0.0] for _ in req["texts"]]
    sys.stdout.write(json.dumps({"model": "bge-small-en-v1.5", "dim": 2, "vectors": vecs, "error": None}) + "\n")
    sys.stdout.flush()
`
	if err := os.WriteFile(stubPath, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}

	emb := NewNativeMacNeuralEmbedder(stubPath, "/models/bge", ModelBGESmallEnV15, "prefix: ")
	defer emb.Close()

	docVecs, err := emb.Embed(context.Background(), []string{"passage"})
	if err != nil || len(docVecs) != 1 || docVecs[0][0] != 1.0 {
		t.Fatalf("Embed(document) = %v, err=%v", docVecs, err)
	}
	qVec, err := emb.EmbedQuery(context.Background(), "question")
	if err != nil || len(qVec) != 2 || qVec[1] != 1.0 {
		t.Fatalf("EmbedQuery(query) = %v, err=%v", qVec, err)
	}

	rawArgs, err := os.ReadFile(argsFile)
	if err != nil {
		t.Fatal(err)
	}
	gotArgs := string(rawArgs)
	for _, want := range []string{"--serve", "--model-dir", "/models/bge", "--model-id", ModelBGESmallEnV15, "--query-prefix", "prefix: "} {
		if !strings.Contains(gotArgs, want) {
			t.Fatalf("expected CLI arg %q in %q", want, gotArgs)
		}
	}

	// Once closed (e.g. after SwappableEmbedder.Swap), subsequent calls must fail
	// cleanly instead of respawning an orphaned subprocess.
	_ = emb.Close()
	if _, err := emb.Embed(context.Background(), []string{"after close"}); !errors.Is(err, errEmbedderClosed) {
		t.Fatalf("expected errEmbedderClosed after Close, got %v", err)
	}
}
