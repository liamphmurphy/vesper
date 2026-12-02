package customapps

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"
)

const (
	// InternalAppRPCURL is the reserved AF_VSOCK-routed host RPC endpoint inside
	// Custom App microVMs, reachable even when AllowPublic is false.
	InternalAppRPCURL = "http://app-rpc.vesper.internal/rpc"

	maxAppRPCRequestBytes = 4 << 20
)

// AppRPCHandler dispatches one capability-gated host RPC call on behalf of a
// polyglot Custom App Nix process.
type AppRPCHandler func(ctx context.Context, method string, params json.RawMessage) (any, error)

// allowedNixRPCMethods restricts which host RPC methods a Nix child process can
// invoke over VESPER_RPC_URL so scripts can use Vesper's managed SQLite DB,
// Vesper API, outbound fetch, and host-side secretFetch without recursively
// spawning nested Nix jobs or media relays.
var allowedNixRPCMethods = map[string]bool{
	"sql":          true,
	"sql_batch":    true,
	"api":          true,
	"http_fetch":   true,
	"secret_fetch": true,
}

// AppRPCBroker serves capability-gated host RPC calls authenticated with
// per-job cryptographic bearer tokens. In microVM mode it is mounted at
// http://app-rpc.vesper.internal/rpc over AF_VSOCK; in host fallback/test mode
// it lazily binds an ephemeral loopback listener.
type AppRPCBroker struct {
	mu       sync.RWMutex
	handlers map[string]AppRPCHandler

	loopbackMu  sync.Mutex
	loopbackSrv *http.Server
	loopbackURL string
}

// Register binds handler to a fresh 256-bit random bearer token and returns the
// token alongside an idempotent revoke function called when the job exits.
func (b *AppRPCBroker) Register(handler AppRPCHandler) (token string, revoke func()) {
	if b == nil || handler == nil {
		return "", func() {}
	}
	var raw [32]byte
	if _, err := rand.Read(raw[:]); err != nil {
		panic(fmt.Errorf("generate app RPC token: %w", err))
	}
	tok := hex.EncodeToString(raw[:])
	b.mu.Lock()
	if b.handlers == nil {
		b.handlers = make(map[string]AppRPCHandler)
	}
	b.handlers[tok] = handler
	b.mu.Unlock()

	var once sync.Once
	return tok, func() {
		once.Do(func() {
			b.mu.Lock()
			delete(b.handlers, tok)
			b.mu.Unlock()
		})
	}
}

// LoopbackURL lazily starts an ephemeral loopback HTTP server serving this
// broker for host-mode Nix jobs (tests and non-VM fallback).
func (b *AppRPCBroker) LoopbackURL() (string, error) {
	if b == nil {
		return "", errors.New("app RPC broker is nil")
	}
	b.loopbackMu.Lock()
	defer b.loopbackMu.Unlock()
	if b.loopbackURL != "" {
		return b.loopbackURL, nil
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return "", fmt.Errorf("listen app RPC loopback: %w", err)
	}
	srv := &http.Server{
		Handler:           b,
		ReadHeaderTimeout: 10 * time.Second,
	}
	go func() {
		_ = srv.Serve(ln)
	}()
	b.loopbackSrv = srv
	b.loopbackURL = "http://" + ln.Addr().String() + "/rpc"
	return b.loopbackURL, nil
}

// Close revokes all active tokens and shuts down any loopback listener.
func (b *AppRPCBroker) Close() {
	if b == nil {
		return
	}
	b.mu.Lock()
	b.handlers = nil
	b.mu.Unlock()

	b.loopbackMu.Lock()
	srv := b.loopbackSrv
	b.loopbackSrv = nil
	b.loopbackURL = ""
	b.loopbackMu.Unlock()
	if srv != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		_ = srv.Shutdown(ctx)
		cancel()
	}
}

type appRPCRequest struct {
	Method string          `json:"method"`
	Params json.RawMessage `json:"params"`
}

type appRPCResponse struct {
	OK               bool                   `json:"ok"`
	Result           any                    `json:"result,omitempty"`
	Error            string                 `json:"error,omitempty"`
	ApprovalRequired *ApprovalRequiredError `json:"approval_required,omitempty"`
}

func (b *AppRPCBroker) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "application/json")
	if r.URL.Path != "/rpc" {
		w.WriteHeader(http.StatusNotFound)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "not found"})
		return
	}
	if r.Method != http.MethodPost {
		w.WriteHeader(http.StatusMethodNotAllowed)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "method must be POST"})
		return
	}
	authz := strings.TrimSpace(r.Header.Get("Authorization"))
	tok, ok := strings.CutPrefix(authz, "Bearer ")
	tok = strings.TrimSpace(tok)
	if !ok || tok == "" {
		w.WriteHeader(http.StatusUnauthorized)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "missing bearer token"})
		return
	}

	b.mu.RLock()
	handler := b.handlers[tok]
	b.mu.RUnlock()
	if handler == nil {
		w.WriteHeader(http.StatusUnauthorized)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "invalid or expired RPC token"})
		return
	}

	body, err := io.ReadAll(io.LimitReader(r.Body, maxAppRPCRequestBytes+1))
	if err != nil {
		w.WriteHeader(http.StatusBadRequest)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "read body: " + err.Error()})
		return
	}
	if len(body) > maxAppRPCRequestBytes {
		w.WriteHeader(http.StatusRequestEntityTooLarge)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "RPC request body exceeds 4 MB limit"})
		return
	}

	var req appRPCRequest
	if err := json.Unmarshal(body, &req); err != nil {
		w.WriteHeader(http.StatusBadRequest)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: "invalid JSON: " + err.Error()})
		return
	}
	req.Method = strings.TrimSpace(req.Method)
	if !allowedNixRPCMethods[req.Method] {
		w.WriteHeader(http.StatusForbidden)
		_ = json.NewEncoder(w).Encode(appRPCResponse{OK: false, Error: fmt.Sprintf("RPC method %q is not allowed from Nix jobs", req.Method)})
		return
	}
	if len(req.Params) == 0 {
		req.Params = json.RawMessage(`{}`)
	}

	res, rpcErr := handler(r.Context(), req.Method, req.Params)
	if rpcErr != nil {
		resp := appRPCResponse{OK: false, Error: rpcErr.Error()}
		var appReq *ApprovalRequiredError
		if errors.As(rpcErr, &appReq) {
			resp.ApprovalRequired = appReq
			w.WriteHeader(http.StatusForbidden)
		} else {
			w.WriteHeader(http.StatusBadRequest)
		}
		_ = json.NewEncoder(w).Encode(resp)
		return
	}
	w.WriteHeader(http.StatusOK)
	_ = json.NewEncoder(w).Encode(appRPCResponse{OK: true, Result: res})
}
