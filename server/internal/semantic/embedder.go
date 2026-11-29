package semantic

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"hash/fnv"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"unicode"
)

// Embedder turns text into L2-normalized dense float32 vectors completely locally
// (zero network calls, zero cloud egress).
type Embedder interface {
	Model() string
	Dim() int
	Embed(ctx context.Context, texts []string) ([][]float32, error)
}

// QueryEmbedder is optionally implemented by asymmetric retrieval models
// (such as BGE / Snowflake Arctic-Embed) that prepend an instruction prefix to
// search queries while encoding indexed passages without a prefix.
type QueryEmbedder interface {
	EmbedQuery(ctx context.Context, query string) ([]float32, error)
}

// SwappableEmbedder delegates to a live Embedder that can be atomically
// upgraded (e.g. from fallback to a freshly downloaded local neural bi-encoder)
// without interrupting in-flight calls or restarting the server.
type SwappableEmbedder struct {
	mu    sync.RWMutex
	inner Embedder
	gen   uint64
}

func NewSwappableEmbedder(initial Embedder) *SwappableEmbedder {
	if initial == nil {
		initial = NewLocalConceptEmbedder()
	}
	return &SwappableEmbedder{inner: initial}
}

func (s *SwappableEmbedder) current() Embedder {
	s.mu.RLock()
	e := s.inner
	s.mu.RUnlock()
	return e
}

// Current snapshots the active Embedder and its monotonic swap generation so a
// caller can issue embedding calls and detect concurrent Swap() without
// comparing interface values.
func (s *SwappableEmbedder) Current() (Embedder, uint64) {
	s.mu.RLock()
	e := s.inner
	g := s.gen
	s.mu.RUnlock()
	return e, g
}

func (s *SwappableEmbedder) Model() string { return s.current().Model() }
func (s *SwappableEmbedder) Dim() int      { return s.current().Dim() }

func (s *SwappableEmbedder) Embed(ctx context.Context, texts []string) ([][]float32, error) {
	return s.current().Embed(ctx, texts)
}

func (s *SwappableEmbedder) EmbedQuery(ctx context.Context, query string) ([]float32, error) {
	cur := s.current()
	if qe, ok := cur.(QueryEmbedder); ok {
		return qe.EmbedQuery(ctx, query)
	}
	vecs, err := cur.Embed(ctx, []string{query})
	if err != nil || len(vecs) == 0 {
		return nil, err
	}
	return vecs[0], nil
}

// Swap atomically installs next as the active embedder and closes the previous
// one (blocking until any in-flight subprocess call on the old embedder ends).
func (s *SwappableEmbedder) Swap(next Embedder) {
	if next == nil {
		return
	}
	s.mu.Lock()
	prev := s.inner
	s.inner = next
	s.gen++
	s.mu.Unlock()
	if prev != nil {
		if c, ok := prev.(io.Closer); ok {
			_ = c.Close()
		}
	}
}

func (s *SwappableEmbedder) Close() error {
	cur := s.current()
	if c, ok := cur.(io.Closer); ok {
		return c.Close()
	}
	return nil
}

// DefaultEmbedder returns the best available local embedder, searching standard
// cache directories for a local neural retrieval bi-encoder on macOS.
func DefaultEmbedder() Embedder {
	return DefaultEmbedderForDataDir("")
}

// DefaultEmbedderForDataDir resolves the best available local embedder on this
// machine, preferring an installed on-device neural retrieval bi-encoder via
// `vesper-embed` on macOS, falling back to Apple NaturalLanguage (`apple-nl-en-v1`)
// and finally pure-Go `LocalConceptEmbedder`.
func DefaultEmbedderForDataDir(dataDir string) *SwappableEmbedder {
	backend := strings.ToLower(strings.TrimSpace(os.Getenv("VESPER_EMBED_BACKEND")))
	if backend == "local-concept" {
		return NewSwappableEmbedder(NewLocalConceptEmbedder())
	}
	if runtime.GOOS == "darwin" {
		if bin := resolveNativeEmbedBin(); bin != "" {
			if backend != "apple-nl" {
				spec := DefaultNeuralModelSpec
				if modelDir, modelID := ResolveNeuralModelDir(dataDir, spec.ID); modelDir != "" {
					prefix := spec.QueryPrefix
					if envPrefix, ok := os.LookupEnv("VESPER_EMBED_QUERY_PREFIX"); ok {
						prefix = envPrefix
					}
					neural := NewNativeMacNeuralEmbedder(bin, modelDir, modelID, prefix)
					if vecs, err := neural.Embed(context.Background(), []string{"probe"}); err == nil && len(vecs) == 1 && len(vecs[0]) > 0 {
						return NewSwappableEmbedder(neural)
					}
					_ = neural.Close()
				}
			}
			native := NewNativeMacEmbedder(bin)
			if vecs, err := native.Embed(context.Background(), []string{"probe"}); err == nil && len(vecs) == 1 && len(vecs[0]) > 0 {
				return NewSwappableEmbedder(native)
			}
			_ = native.Close()
		}
	}
	return NewSwappableEmbedder(NewLocalConceptEmbedder())
}

// -----------------------------------------------------------------------------
// Pure-Go Local Concept + Subword Embedder (384-dim, zero dependencies)
// -----------------------------------------------------------------------------

const (
	localConceptDim   = 384
	localConceptModel = "local-concept-v1"
)

// LocalConceptEmbedder produces 384-dim normalized semantic vectors using
// stemmed tokens, curated conceptual synonym groups, bigrams, and character
// n-grams projected via signed feature hashing (Weinberger count-sketch).
// Zero network egress, deterministic, <0.2ms per chunk.
type LocalConceptEmbedder struct{}

func NewLocalConceptEmbedder() *LocalConceptEmbedder { return &LocalConceptEmbedder{} }

func (e *LocalConceptEmbedder) Model() string { return localConceptModel }
func (e *LocalConceptEmbedder) Dim() int      { return localConceptDim }

func (e *LocalConceptEmbedder) Embed(_ context.Context, texts []string) ([][]float32, error) {
	out := make([][]float32, len(texts))
	for i, text := range texts {
		out[i] = e.embedOne(text)
	}
	return out, nil
}

func (e *LocalConceptEmbedder) embedOne(text string) []float32 {
	vec := make([]float32, localConceptDim)
	tokens := tokenizeSemantic(text)
	if len(tokens) == 0 {
		return vec
	}

	// Title/first-line tokens receive a mild positional boost.
	titleEnd := 0
	if nl := strings.IndexByte(text, '\n'); nl > 0 {
		titleEnd = len(tokenizeSemantic(text[:nl]))
	}

	for idx, raw := range tokens {
		if isStopword(raw) {
			continue
		}
		weight := float32(1.0)
		if idx < titleEnd {
			weight = 1.45
		}
		stem := lightStem(raw)
		addHashedFeature(vec, "w:"+stem, weight)

		// Expand semantic concept clusters so non-overlapping synonyms share dense geometry.
		if concepts, ok := conceptIndex[stem]; ok {
			for _, c := range concepts {
				addHashedFeature(vec, "c:"+c, weight*1.15)
			}
		} else if concepts, ok := conceptIndex[raw]; ok {
			for _, c := range concepts {
				addHashedFeature(vec, "c:"+c, weight*1.15)
			}
		}

		// Character 3-grams and 4-grams capture morphology, prefixes, and identifier roots.
		if len(stem) >= 4 {
			padded := "^" + stem + "$"
			for i := 0; i+3 <= len(padded); i++ {
				addHashedFeature(vec, "g3:"+padded[i:i+3], weight*0.22)
			}
			for i := 0; i+4 <= len(padded); i++ {
				addHashedFeature(vec, "g4:"+padded[i:i+4], weight*0.18)
			}
		}

		// Adjacent non-stopword bigrams preserve phrase intent (e.g. "split pane", "dark mode").
		if idx+1 < len(tokens) && !isStopword(tokens[idx+1]) {
			nextStem := lightStem(tokens[idx+1])
			addHashedFeature(vec, "bi:"+stem+"_"+nextStem, weight*0.55)
		}
	}

	return Normalize(vec)
}

func addHashedFeature(vec []float32, key string, weight float32) {
	h1 := fnv64a(key)
	h2 := fnv64a("s:" + key)
	idx1 := int(h1 % uint64(len(vec)))
	sign1 := float32(1.0)
	if (h1>>63)&1 == 1 {
		sign1 = -1.0
	}
	vec[idx1] += sign1 * weight

	idx2 := int(h2 % uint64(len(vec)))
	sign2 := float32(1.0)
	if (h2>>63)&1 == 1 {
		sign2 = -1.0
	}
	vec[idx2] += sign2 * weight * 0.5
}

func fnv64a(s string) uint64 {
	h := fnv.New64a()
	_, _ = h.Write([]byte(s))
	return h.Sum64()
}

// tokenizeSemantic splits camelCase, snake_case, kebab-case, and prose into
// lowercase alphanumeric words so code identifiers match natural language queries.
func tokenizeSemantic(text string) []string {
	var out []string
	var cur strings.Builder
	var prev rune
	flush := func() {
		if cur.Len() > 0 {
			out = append(out, strings.ToLower(cur.String()))
			cur.Reset()
		}
	}
	for _, r := range text {
		switch {
		case unicode.IsLetter(r) || unicode.IsDigit(r):
			if cur.Len() > 0 && unicode.IsLower(prev) && unicode.IsUpper(r) {
				flush()
			}
			cur.WriteRune(r)
			prev = r
		default:
			flush()
			prev = 0
		}
	}
	flush()
	return out
}

func lightStem(w string) string {
	if len(w) <= 3 {
		return w
	}
	switch {
	case strings.HasSuffix(w, "ations") && len(w) > 8:
		return w[:len(w)-6]
	case strings.HasSuffix(w, "ation") && len(w) > 7:
		return w[:len(w)-5]
	case strings.HasSuffix(w, "ments") && len(w) > 7:
		return w[:len(w)-5]
	case strings.HasSuffix(w, "ment") && len(w) > 6:
		return w[:len(w)-4]
	case strings.HasSuffix(w, "ing") && len(w) > 5:
		return w[:len(w)-3]
	case strings.HasSuffix(w, "ies") && len(w) > 4:
		return w[:len(w)-3] + "y"
	case strings.HasSuffix(w, "ed") && len(w) > 4:
		return w[:len(w)-2]
	case strings.HasSuffix(w, "ly") && len(w) > 4:
		return w[:len(w)-2]
	case strings.HasSuffix(w, "es") && len(w) > 4:
		return w[:len(w)-2]
	case strings.HasSuffix(w, "s") && !strings.HasSuffix(w, "ss") && len(w) > 3:
		return w[:len(w)-1]
	}
	return w
}

var semanticStopwords = map[string]struct{}{
	"the": {}, "and": {}, "for": {}, "that": {}, "this": {}, "with": {}, "from": {}, "have": {},
	"are": {}, "was": {}, "were": {}, "will": {}, "would": {}, "could": {}, "should": {}, "into": {},
	"about": {}, "there": {}, "their": {}, "them": {}, "then": {}, "than": {}, "when": {}, "where": {},
	"what": {}, "which": {}, "while": {}, "been": {}, "being": {}, "just": {}, "only": {}, "also": {},
	"very": {}, "more": {}, "most": {}, "some": {}, "such": {}, "each": {}, "other": {}, "over": {},
	"not": {}, "but": {}, "can": {}, "all": {}, "any": {}, "our": {}, "your": {}, "you": {}, "its": {},
}

func isStopword(w string) bool {
	if len(w) <= 1 {
		return true
	}
	_, ok := semanticStopwords[w]
	return ok
}

// conceptGroups links domain-equivalent terms to shared latent concept buckets so
// pure-Go embeddings bridge lexical gaps (e.g., "authentication" <-> "login",
// "deployment" <-> "release", "budget" <-> "expenses") with zero external models.
var conceptGroups = map[string][]string{
	"auth":        {"auth", "authenticat", "login", "signin", "oauth", "token", "credential", "password", "passkey", "session", "jwt", "cookie", "sso", "keychain", "webauthn"},
	"security":    {"secur", "encrypt", "privacy", "secret", "vault", "cipher", "tls", "cert", "sandbox", "permission", "acl", "audit", "redact"},
	"deploy":      {"deploy", "release", "ship", "rollout", "publish", "launch", "ci", "cd", "pipeline", "staging", "prod", "production", "rollback", "cutover"},
	"database":    {"database", "db", "postgres", "postgresql", "sqlite", "sql", "schema", "migrat", "query", "index", "table", "column", "transaction", "wal", "partition"},
	"performance": {"perform", "perf", "latency", "speed", "fps", "frame", "jank", "stutter", "hz", "promotion", "memory", "cpu", "battery", "thermal", "cache", "optimiz", "profil"},
	"streaming":   {"stream", "sse", "websocket", "realtime", "delta", "token", "ttft", "event", "notify", "broadcast"},
	"ui":          {"ui", "ux", "layout", "theme", "typography", "popover", "modal", "sheet", "sidebar", "inspector", "toolbar", "pane", "menubar", "navbar", "stylesheet", "animation"},
	"search":      {"search", "lookup", "query", "semantic", "vector", "embed", "rrf", "rank", "lexical", "fulltext", "tsvector", "retriev"},
	"mail":        {"mail", "email", "imap", "carddav", "inbox", "newsletter", "receipt", "triage", "butler", "folder", "sender", "subject", "icloud", "contact"},
	"git":         {"git", "github", "branch", "commit", "diff", "patch", "pr", "pull", "merge", "rebase", "review", "repo", "repository", "checkout", "worktree"},
	"offline":     {"offline", "cache", "queue", "sync", "reconnect", "boot", "startup", "persist", "snapshot"},
	"finance":     {"money", "budget", "spend", "expense", "income", "salary", "invest", "retire", "financial", "tax", "rent", "ledger", "invoice", "billing"},
	"health":      {"health", "fitness", "workout", "exercise", "muscle", "diet", "nutrition", "protein", "sleep", "mental", "bipolar", "medicat", "doctor", "alcohol", "drink"},
	"travel":      {"travel", "flight", "hotel", "trip", "airport", "luggage", "portable", "itinerary", "vacation", "commute"},
	"dnd":         {"dnd", "dungeon", "dragon", "campaign", "encounter", "battlemap", "npc", "quest", "spell", "weapon", "mastery", "loot", "tavern", "session", "umbra"},
	"writing":     {"novel", "chapter", "prologue", "fiction", "dystopian", "prose", "manuscript"},
	"apple":       {"apple", "macos", "mac", "macbook", "iphone", "ios", "watch", "airpods", "swift", "swiftui", "appkit", "xcode", "coreml", "webkit"},
	"linux":       {"linux", "nix", "nixos", "neovim", "nvim", "lazyvim", "tmux", "terminal", "shell", "bash", "dotfile", "vim"},
	"pets":        {"cat", "cats", "pet", "pets", "vet", "litter", "pippin", "sauvie", "kitten", "feline"},
	"career":      {"career", "job", "interview", "resume", "hiring", "manager", "promotion", "engineer", "backend", "golang"},
}

var conceptIndex = func() map[string][]string {
	idx := make(map[string][]string, 256)
	for concept, words := range conceptGroups {
		for _, raw := range words {
			for _, key := range []string{raw, lightStem(raw)} {
				if key == "" {
					continue
				}
				existing := idx[key]
				dup := false
				for _, c := range existing {
					if c == concept {
						dup = true
						break
					}
				}
				if !dup {
					idx[key] = append(existing, concept)
				}
			}
		}
	}
	return idx
}()

// -----------------------------------------------------------------------------
// Native macOS NaturalLanguage Embedder (`vesper-embed` JSONL stdio helper)
// -----------------------------------------------------------------------------

// NativeMacEmbedder delegates sentence/passage embedding to the bundled Apple
// Silicon `vesper-embed` Swift binary. When modelDir is configured, it runs the
// on-device Accelerate BERT retrieval bi-encoder with asymmetric query prefixes;
// otherwise it falls back to Apple NaturalLanguage sentence embeddings.
var errEmbedderClosed = errors.New("vesper-embed: embedder is closed")

type NativeMacEmbedder struct {
	binPath     string
	modelDir    string
	modelID     string
	queryPrefix string

	mu     sync.Mutex
	closed bool
	cmd    *exec.Cmd
	stdin  io.WriteCloser
	stdout *bufio.Scanner
	model  string
	dim    int
}

func NewNativeMacEmbedder(binPath string) *NativeMacEmbedder {
	return &NativeMacEmbedder{
		binPath: binPath,
		model:   "apple-nl-en-v1",
		dim:     512,
	}
}

// NewNativeMacNeuralEmbedder configures `vesper-embed` to load a local BERT
// retrieval model from modelDir with asymmetric query embedding support.
func NewNativeMacNeuralEmbedder(binPath, modelDir, modelID, queryPrefix string) *NativeMacEmbedder {
	if modelID == "" {
		modelID = filepath.Base(modelDir)
	}
	return &NativeMacEmbedder{
		binPath:     binPath,
		modelDir:    modelDir,
		modelID:     modelID,
		queryPrefix: queryPrefix,
		model:       modelID,
		dim:         384,
	}
}

func (n *NativeMacEmbedder) Model() string {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.model
}

func (n *NativeMacEmbedder) Dim() int {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.dim
}

func (n *NativeMacEmbedder) Close() error {
	n.mu.Lock()
	defer n.mu.Unlock()
	n.closed = true
	return n.stopLocked()
}

func (n *NativeMacEmbedder) stopLocked() error {
	var err error
	if n.stdin != nil {
		_ = n.stdin.Close()
		n.stdin = nil
	}
	if n.cmd != nil {
		if n.cmd.Process != nil {
			_ = n.cmd.Process.Kill()
		}
		err = n.cmd.Wait()
		n.cmd = nil
	}
	n.stdout = nil
	return err
}

func (n *NativeMacEmbedder) ensureRunningLocked() error {
	if n.closed {
		return errEmbedderClosed
	}
	if n.cmd != nil && n.stdin != nil && n.stdout != nil {
		return nil
	}
	args := []string{"--serve"}
	if n.modelDir != "" {
		args = append(args, "--model-dir", n.modelDir)
		if n.modelID != "" {
			args = append(args, "--model-id", n.modelID)
		}
		if n.queryPrefix != "" {
			args = append(args, "--query-prefix", n.queryPrefix)
		}
	}
	cmd := exec.Command(n.binPath, args...)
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
	scanner := bufio.NewScanner(stdout)
	scanner.Buffer(make([]byte, 64*1024), 16*1024*1024)
	n.cmd = cmd
	n.stdin = stdin
	n.stdout = scanner
	return nil
}

func (n *NativeMacEmbedder) Embed(ctx context.Context, texts []string) ([][]float32, error) {
	return n.embedWithType(ctx, texts, "document")
}

// EmbedQuery encodes a search query using the model's asymmetric query prompt.
func (n *NativeMacEmbedder) EmbedQuery(ctx context.Context, query string) ([]float32, error) {
	vecs, err := n.embedWithType(ctx, []string{query}, "query")
	if err != nil || len(vecs) == 0 {
		return nil, err
	}
	return vecs[0], nil
}

func (n *NativeMacEmbedder) embedWithType(ctx context.Context, texts []string, inputType string) ([][]float32, error) {
	if len(texts) == 0 {
		return nil, nil
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	n.mu.Lock()
	defer n.mu.Unlock()

	if err := n.ensureRunningLocked(); err != nil {
		return nil, err
	}
	reqBytes, err := json.Marshal(struct {
		Texts     []string `json:"texts"`
		InputType string   `json:"input_type,omitempty"`
	}{Texts: texts, InputType: inputType})
	if err != nil {
		return nil, err
	}
	reqBytes = append(reqBytes, '\n')
	if _, err := n.stdin.Write(reqBytes); err != nil {
		_ = n.stopLocked()
		return nil, err
	}
	if !n.stdout.Scan() {
		scanErr := n.stdout.Err()
		_ = n.stopLocked()
		if scanErr == nil {
			scanErr = io.EOF
		}
		return nil, scanErr
	}
	var resp struct {
		Model   string      `json:"model"`
		Dim     int         `json:"dim"`
		Vectors [][]float32 `json:"vectors"`
		Error   string      `json:"error"`
	}
	if err := json.Unmarshal(n.stdout.Bytes(), &resp); err != nil {
		_ = n.stopLocked()
		return nil, err
	}
	if resp.Error != "" {
		return nil, fmt.Errorf("vesper-embed: %s", resp.Error)
	}
	if resp.Model != "" {
		n.model = resp.Model
	}
	if resp.Dim > 0 {
		n.dim = resp.Dim
	}
	if len(resp.Vectors) != len(texts) {
		return nil, fmt.Errorf("vesper-embed: expected %d vectors, got %d", len(texts), len(resp.Vectors))
	}
	for i := range resp.Vectors {
		resp.Vectors[i] = Normalize(resp.Vectors[i])
	}
	return resp.Vectors, nil
}

func resolveNativeEmbedBin() string {
	if env := strings.TrimSpace(os.Getenv("VESPER_EMBED_BIN")); env != "" && isExecutable(env) {
		return env
	}
	if exe, err := os.Executable(); err == nil {
		adj := filepath.Join(filepath.Dir(exe), "vesper-embed")
		if isExecutable(adj) {
			return adj
		}
	}
	for _, rel := range []string{
		filepath.Join("macos", "staged", "bin", "vesper-embed"),
		filepath.Join("..", "macos", "staged", "bin", "vesper-embed"),
	} {
		if isExecutable(rel) {
			return rel
		}
	}
	if found, err := exec.LookPath("vesper-embed"); err == nil && isExecutable(found) {
		return found
	}
	return ""
}

func isExecutable(path string) bool {
	st, err := os.Stat(path)
	return err == nil && !st.IsDir() && st.Mode()&0111 != 0
}
