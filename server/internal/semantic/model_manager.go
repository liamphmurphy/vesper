package semantic

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"time"
)

// NeuralModelFile describes one pinned weight/config file for a local retrieval model.
type NeuralModelFile struct {
	Name   string
	URL    string
	SHA256 string
}

// NeuralModelSpec pins an immutable on-device HuggingFace BERT retrieval bi-encoder.
type NeuralModelSpec struct {
	ID          string
	Dim         int
	QueryPrefix string
	Files       []NeuralModelFile
}

const defaultRetrievalQueryPrefix = "Represent this sentence for searching relevant passages: "

// ModelID constants for known local neural retrieval bi-encoders.
const (
	ModelArcticEmbedXS = "snowflake-arctic-embed-xs"
	ModelBGESmallEnV15 = "bge-small-en-v1.5"
)

// ArcticEmbedXSSpec pins Snowflake/snowflake-arctic-embed-xs (6-layer BERT, 384-dim, Apache-2.0, ~90 MB).
var ArcticEmbedXSSpec = NeuralModelSpec{
	ID:          ModelArcticEmbedXS,
	Dim:         384,
	QueryPrefix: defaultRetrievalQueryPrefix,
	Files: []NeuralModelFile{
		{
			Name:   "config.json",
			URL:    "https://huggingface.co/Snowflake/snowflake-arctic-embed-xs/resolve/d8c86521100d3556476a063fc2342036d45c106f/config.json",
			SHA256: "d7d071046ab952af96b7abad788db7ab3fc997b465e1b9914ff39707092254ec",
		},
		{
			Name:   "vocab.txt",
			URL:    "https://huggingface.co/Snowflake/snowflake-arctic-embed-xs/resolve/d8c86521100d3556476a063fc2342036d45c106f/vocab.txt",
			SHA256: "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
		},
		{
			Name:   "model.safetensors",
			URL:    "https://huggingface.co/Snowflake/snowflake-arctic-embed-xs/resolve/d8c86521100d3556476a063fc2342036d45c106f/model.safetensors",
			SHA256: "ee789e0b1d6ecbbd5ce37b474af556cc1a1319cee4417d9e3b11f82e90300706",
		},
	},
}

// BGESmallEnV15Spec pins BAAI/bge-small-en-v1.5 (12-layer BERT, 384-dim, MIT, ~133 MB).
var BGESmallEnV15Spec = NeuralModelSpec{
	ID:          ModelBGESmallEnV15,
	Dim:         384,
	QueryPrefix: defaultRetrievalQueryPrefix,
	Files: []NeuralModelFile{
		{
			Name:   "config.json",
			URL:    "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/config.json",
			SHA256: "094f8e891b932f2000c92cfc663bac4c62069f5d8af5b5278c4306aef3084750",
		},
		{
			Name:   "vocab.txt",
			URL:    "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/vocab.txt",
			SHA256: "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
		},
		{
			Name:   "model.safetensors",
			URL:    "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/model.safetensors",
			SHA256: "3c9f31665447c8911517620762200d2245a2518d6e7208acc78cd9db317e21ad",
		},
	},
}

// DefaultNeuralModelSpec is the default on-device retrieval model downloaded on macOS.
var DefaultNeuralModelSpec = BGESmallEnV15Spec

// IsNeuralRetrievalModel reports whether model is a dense retrieval bi-encoder
// (as opposed to apple-nl-en-v1 or local-concept-v1).
func IsNeuralRetrievalModel(model string) bool {
	switch model {
	case ModelArcticEmbedXS, ModelBGESmallEnV15:
		return true
	}
	return false
}

// ResolveNeuralModelDir finds an already-installed local model directory for modelID.
// Search order:
//  1. VESPER_EMBED_MODEL_DIR (explicit override; allows custom BERT checkpoints)
//  2. <exeDir>/../models/<modelID> (bundled inside Vesper.app/Contents/Resources/models)
//  3. <dataDir>/models/<modelID> (desktop persistent data dir)
//  4. ~/.cache/vesper/models/<modelID> (shared dev cache)
func ResolveNeuralModelDir(dataDir, modelID string) (dir, resolvedID string) {
	if envDir := strings.TrimSpace(os.Getenv("VESPER_EMBED_MODEL_DIR")); envDir != "" {
		if hasModelFiles(envDir) {
			id := strings.TrimSpace(os.Getenv("VESPER_EMBED_MODEL_ID"))
			if id == "" {
				id = filepath.Base(envDir)
			}
			return envDir, id
		}
	}

	var candidates []string
	if exe, err := os.Executable(); err == nil {
		candidates = append(candidates, filepath.Join(filepath.Dir(exe), "..", "models", modelID))
	}
	if strings.TrimSpace(dataDir) != "" {
		candidates = append(candidates, filepath.Join(dataDir, "models", modelID))
	}
	if home, err := os.UserHomeDir(); err == nil {
		candidates = append(candidates, filepath.Join(home, ".cache", "vesper", "models", modelID))
	}
	for _, cand := range candidates {
		if hasModelFiles(cand) {
			return cand, modelID
		}
	}
	return "", ""
}

// DefaultNeuralModelInstallDir chooses where to download the neural model when absent.
func DefaultNeuralModelInstallDir(dataDir, modelID string) string {
	if strings.TrimSpace(dataDir) != "" {
		return filepath.Join(dataDir, "models", modelID)
	}
	if home, err := os.UserHomeDir(); err == nil {
		return filepath.Join(home, ".cache", "vesper", "models", modelID)
	}
	return filepath.Join(os.TempDir(), "vesper-models", modelID)
}

func hasModelFiles(dir string) bool {
	for _, name := range []string{"config.json", "vocab.txt", "model.safetensors"} {
		st, err := os.Stat(filepath.Join(dir, name))
		if err != nil || st.IsDir() || st.Size() == 0 {
			return false
		}
	}
	return true
}

// EnsureNeuralModel downloads any missing files for spec into destDir with
// HTTP Range resume and exact SHA-256 verification before atomic rename.
func EnsureNeuralModel(ctx context.Context, spec NeuralModelSpec, destDir string, client *http.Client) (string, error) {
	if strings.TrimSpace(destDir) == "" {
		return "", errors.New("destination directory is required")
	}
	if err := os.MkdirAll(destDir, 0o755); err != nil {
		return "", err
	}
	if client == nil {
		client = &http.Client{Timeout: 0} // bounded by ctx
	}

	stampPath := filepath.Join(destDir, ".verified")
	wantStamp := modelSpecFingerprint(spec)
	if hasModelFiles(destDir) {
		if raw, err := os.ReadFile(stampPath); err == nil && strings.TrimSpace(string(raw)) == wantStamp {
			return destDir, nil
		}
	}

	for _, f := range spec.Files {
		dst := filepath.Join(destDir, f.Name)
		if ok, _ := verifyModelFileSHA256(dst, f.SHA256); ok {
			continue
		}
		if err := downloadModelFile(ctx, client, f.URL, dst, f.SHA256); err != nil {
			return "", fmt.Errorf("download %s (%s): %w", spec.ID, f.Name, err)
		}
	}

	_ = os.WriteFile(stampPath, []byte(wantStamp+"\n"), 0o644)
	return destDir, nil
}

func modelSpecFingerprint(spec NeuralModelSpec) string {
	var b strings.Builder
	b.WriteString(spec.ID)
	for _, f := range spec.Files {
		b.WriteByte('|')
		b.WriteString(f.Name)
		b.WriteByte('=')
		b.WriteString(strings.ToLower(f.SHA256))
	}
	return b.String()
}

func downloadModelFile(ctx context.Context, client *http.Client, rawURL, dst, wantSHA string) error {
	part := fmt.Sprintf("%s.part.%d", dst, os.Getpid())
	var offset int64
	if st, err := os.Stat(part); err == nil && !st.IsDir() {
		offset = st.Size()
	}

	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawURL, nil)
	if err != nil {
		return err
	}
	if offset > 0 {
		req.Header.Set("Range", "bytes="+strconv.FormatInt(offset, 10)+"-")
	}

	res, err := client.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()

	if res.StatusCode == http.StatusRequestedRangeNotSatisfiable && offset > 0 {
		_ = os.Remove(part)
		return downloadModelFile(ctx, client, rawURL, dst, wantSHA)
	}
	if res.StatusCode != http.StatusOK && res.StatusCode != http.StatusPartialContent {
		return fmt.Errorf("HTTP %d from %s", res.StatusCode, rawURL)
	}

	appendMode := res.StatusCode == http.StatusPartialContent && offset > 0
	flags := os.O_CREATE | os.O_WRONLY
	if appendMode {
		flags |= os.O_APPEND
	} else {
		flags |= os.O_TRUNC
	}
	f, err := os.OpenFile(part, flags, 0o644)
	if err != nil {
		return err
	}

	if _, err := io.Copy(f, res.Body); err != nil {
		_ = f.Close()
		return err
	}
	if err := f.Close(); err != nil {
		return err
	}

	ok, verr := verifyModelFileSHA256(part, wantSHA)
	if verr != nil || !ok {
		_ = os.Remove(part)
		if verr != nil {
			return fmt.Errorf("verify sha256: %w", verr)
		}
		return fmt.Errorf("sha256 mismatch for %s (want %s)", filepath.Base(dst), wantSHA)
	}
	return os.Rename(part, dst)
}

func verifyModelFileSHA256(path, wantHex string) (bool, error) {
	st, err := os.Stat(path)
	if err != nil || st.IsDir() || st.Size() == 0 {
		return false, err
	}
	if wantHex == "" {
		return true, nil
	}
	f, err := os.Open(path)
	if err != nil {
		return false, err
	}
	defer f.Close()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return false, err
	}
	return strings.EqualFold(hex.EncodeToString(h.Sum(nil)), wantHex), nil
}

// StartNeuralModelUpgrade ensures the on-device neural retrieval bi-encoder is
// downloaded and verified in the background on macOS, then atomically swaps the
// active embedder on s without blocking app startup. Safe to run in a goroutine.
func (s *Service) StartNeuralModelUpgrade(ctx context.Context, dataDir string, log *slog.Logger) {
	if s == nil || runtime.GOOS != "darwin" {
		return
	}
	if log == nil {
		log = s.Log
	}
	if envTruthy(os.Getenv("VESPER_EMBED_OFFLINE")) {
		return
	}
	if backend := strings.ToLower(strings.TrimSpace(os.Getenv("VESPER_EMBED_BACKEND"))); backend == "apple-nl" || backend == "local-concept" {
		return
	}
	sw, ok := s.Embedder.(*SwappableEmbedder)
	if !ok {
		return
	}
	spec := DefaultNeuralModelSpec
	if IsNeuralRetrievalModel(sw.Model()) {
		return
	}
	bin := resolveNativeEmbedBin()
	if bin == "" {
		return
	}

	destDir := DefaultNeuralModelInstallDir(dataDir, spec.ID)
	dlCtx, cancel := context.WithTimeout(ctx, 15*time.Minute)
	defer cancel()

	log.Info("downloading on-device semantic retrieval model", "model", spec.ID, "dir", destDir)
	modelDir, err := EnsureNeuralModel(dlCtx, spec, destDir, nil)
	if err != nil {
		if ctx.Err() == nil {
			log.Warn("semantic neural model download skipped; keeping fallback embedder", "model", spec.ID, "err", err)
		}
		return
	}

	neural := NewNativeMacNeuralEmbedder(bin, modelDir, spec.ID, spec.QueryPrefix)
	probeCtx, probeCancel := context.WithTimeout(ctx, 15*time.Second)
	vecs, perr := neural.Embed(probeCtx, []string{"probe"})
	probeCancel()
	if perr != nil || len(vecs) != 1 || len(vecs[0]) == 0 {
		_ = neural.Close()
		if ctx.Err() == nil {
			log.Warn("semantic neural model probe failed; keeping fallback embedder", "model", spec.ID, "err", perr)
		}
		return
	}

	sw.Swap(neural)
	log.Info("upgraded semantic embedder to local neural bi-encoder", "model", neural.Model(), "dim", neural.Dim())
}

func envTruthy(v string) bool {
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "1", "true", "yes", "on":
		return true
	}
	return false
}
