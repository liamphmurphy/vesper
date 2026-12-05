package microvm

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
)

func TestCacheStorePullThroughIsStrictlyDownward(t *testing.T) {
	var goHits, npmHits, nixHits, ociHits atomic.Int32
	blobData := []byte("oci-layer-bytes")
	blobSum := sha256.Sum256(blobData)
	blobDigest := "sha256:" + hex.EncodeToString(blobSum[:])

	var upstreamURL string
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/goproxy/example.com/mod/@v/v1.0.0.info":
			goHits.Add(1)
			_, _ = io.WriteString(w, `{"Version":"v1.0.0"}`)
		case r.URL.Path == "/npm/is-odd":
			npmHits.Add(1)
			_, _ = io.WriteString(w, `{"tarball":"`+upstreamURL+`/npm/is-odd/-/is-odd-3.0.1.tgz"}`)
		case r.URL.Path == "/nix/abc.narinfo":
			nixHits.Add(1)
			_, _ = io.WriteString(w, "StorePath: /nix/store/abc-hello\nNarHash: sha256:0000\nNarSize: 12\n")
		case r.URL.Path == "/v2/library/alpine/blobs/"+blobDigest:
			ociHits.Add(1)
			_, _ = w.Write(blobData)
		default:
			http.NotFound(w, r)
		}
	}))
	defer upstream.Close()
	upstreamURL = upstream.URL

	cs, err := NewCacheStore(CacheStoreConfig{
		Dir:         t.TempDir(),
		GoUpstream:  upstream.URL + "/goproxy",
		NPMUpstream: upstream.URL + "/npm",
		NixUpstream: upstream.URL + "/nix",
		OCIUpstream: upstream.URL,
	})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(cs.NixPublicKey(), "vesper-cache-1:") {
		t.Fatalf("unexpected nix pub key: %s", cs.NixPublicKey())
	}

	eg := NewEgress(EgressConfig{CacheHandler: cs})
	defer eg.Close()

	// Helper invoking CacheStore directly.
	get := func(method, p string) (int, string, http.Header) {
		req := httptest.NewRequest(method, "http://"+InternalCacheHost+p, nil)
		rec := httptest.NewRecorder()
		cs.ServeHTTP(rec, req)
		return rec.Code, rec.Body.String(), rec.Header()
	}

	// Write methods rejected (strictly downward).
	for _, m := range []string{http.MethodPut, http.MethodPost, http.MethodDelete} {
		code, _, _ := get(m, "/goproxy/evil")
		if code != http.StatusMethodNotAllowed {
			t.Fatalf("%s status=%d, want 405", m, code)
		}
	}

	// Go proxy miss then cache hit.
	if code, body, h := get("GET", "/goproxy/example.com/mod/@v/v1.0.0.info"); code != 200 || h.Get("X-Vesper-Cache") != "MISS" || body == "" {
		t.Fatalf("goproxy first: %d %s %v", code, body, h)
	}
	if code, _, h := get("GET", "/goproxy/example.com/mod/@v/v1.0.0.info"); code != 200 || h.Get("X-Vesper-Cache") != "HIT" {
		t.Fatalf("goproxy second: %d %v", code, h)
	}
	if goHits.Load() != 1 {
		t.Fatalf("expected 1 upstream go hit, got %d", goHits.Load())
	}

	// npm metadata rewrites tarball URLs to http://cache.vesper.internal/npm/...
	if code, body, _ := get("GET", "/npm/is-odd"); code != 200 || !strings.Contains(body, "http://"+InternalCacheHost+"/npm/is-odd/-/is-odd-3.0.1.tgz") {
		t.Fatalf("npm rewrite failed: %d %s", code, body)
	}
	if npmHits.Load() != 1 {
		t.Fatalf("npm hits = %d", npmHits.Load())
	}

	// Nix narinfo gets signed by host ed25519 cache key.
	if code, body, _ := get("GET", "/nix/abc.narinfo"); code != 200 || !strings.Contains(body, "Sig: vesper-cache-1:") {
		t.Fatalf("nix narinfo signature missing: %d %s", code, body)
	}
	if nixHits.Load() != 1 {
		t.Fatalf("nix hits = %d", nixHits.Load())
	}

	// OCI blob caches cleanly after sha256 verification.
	if code, body, h := get("GET", "/v2/library/alpine/blobs/"+blobDigest); code != 200 || !bytes.Equal([]byte(body), blobData) || h.Get("X-Vesper-Cache") != "MISS" {
		t.Fatalf("oci miss: %d %q %v", code, body, h)
	}
	if code, _, h := get("GET", "/v2/library/alpine/blobs/"+blobDigest); code != 200 || h.Get("X-Vesper-Cache") != "HIT" {
		t.Fatalf("oci hit: %d %v", code, h)
	}
	if ociHits.Load() != 1 {
		t.Fatalf("oci hits = %d", ociHits.Load())
	}

	// Bad path traversal rejected cleanly.
	if code, _, _ := get("GET", "/goproxy/../../etc/passwd"); code != http.StatusBadRequest && code != http.StatusNotFound {
		t.Fatalf("expected bad traversal status, got %d", code)
	}
	_ = context.Background()
}

func TestCacheStoreOfflineOnlyBlocksUpstreamMissesAndServesLocalHits(t *testing.T) {
	var upstreamHits atomic.Int32
	blobData := []byte("cached-oci-layer")
	blobSum := sha256.Sum256(blobData)
	cachedDigest := "sha256:" + hex.EncodeToString(blobSum[:])
	uncachedSum := sha256.Sum256([]byte("uncached-oci-layer"))
	uncachedDigest := "sha256:" + hex.EncodeToString(uncachedSum[:])

	var upstreamURL string
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamHits.Add(1)
		switch {
		case r.URL.Path == "/goproxy/example.com/mod/@v/v1.0.0.info":
			_, _ = io.WriteString(w, `{"Version":"v1.0.0"}`)
		case r.URL.Path == "/npm/is-odd":
			_, _ = io.WriteString(w, `{"tarball":"`+upstreamURL+`/npm/is-odd/-/is-odd-3.0.1.tgz"}`)
		case r.URL.Path == "/nix/abc.narinfo":
			_, _ = io.WriteString(w, "StorePath: /nix/store/abc-hello\nNarHash: sha256:0000\nNarSize: 12\n")
		case r.URL.Path == "/v2/library/alpine/blobs/"+cachedDigest:
			_, _ = w.Write(blobData)
		default:
			_, _ = io.WriteString(w, "upstream-ok")
		}
	}))
	defer upstream.Close()
	upstreamURL = upstream.URL

	cs, err := NewCacheStore(CacheStoreConfig{
		Dir:         t.TempDir(),
		GoUpstream:  upstream.URL + "/goproxy",
		NPMUpstream: upstream.URL + "/npm",
		NixUpstream: upstream.URL + "/nix",
		OCIUpstream: upstream.URL,
	})
	if err != nil {
		t.Fatal(err)
	}

	do := func(ctx context.Context, method, p string) (int, string, http.Header) {
		req := httptest.NewRequest(method, "http://"+InternalCacheHost+p, nil).WithContext(ctx)
		rec := httptest.NewRecorder()
		cs.ServeHTTP(rec, req)
		return rec.Code, rec.Body.String(), rec.Header()
	}

	// 1. Pre-populate local cache while online.
	for _, p := range []string{
		"/goproxy/example.com/mod/@v/v1.0.0.info",
		"/npm/is-odd",
		"/nix/abc.narinfo",
		"/v2/library/alpine/blobs/" + cachedDigest,
	} {
		if code, _, _ := do(context.Background(), http.MethodGet, p); code != http.StatusOK {
			t.Fatalf("pre-populate %s: status=%d, want 200", p, code)
		}
	}
	if upstreamHits.Load() != 4 {
		t.Fatalf("expected 4 upstream hits during pre-population, got %d", upstreamHits.Load())
	}

	// 2. Offline-only mode: every cache miss across goproxy, npm, nix, and OCI
	// (blobs and manifests, GET and HEAD) must return 403 with 0 upstream requests.
	upstreamHits.Store(0)
	offlineCtx := WithCacheOfflineOnly(context.Background(), true)
	missPaths := []string{
		"/goproxy/attacker.com/exfil/@v/list",
		"/npm/@attacker/secret-payload",
		"/nix/exfil.narinfo",
		"/v2/attacker.com/exfil/blobs/" + uncachedDigest,
		"/v2/attacker.com/exfil/manifests/latest",
	}
	for _, method := range []string{http.MethodGet, http.MethodHead} {
		for _, p := range missPaths {
			code, _, h := do(offlineCtx, method, p)
			if code != http.StatusForbidden {
				t.Fatalf("offline %s %s: status=%d, want 403", method, p, code)
			}
			if h.Get("X-Vesper-Cache") != "MISS" {
				t.Fatalf("offline %s %s: X-Vesper-Cache=%q, want MISS", method, p, h.Get("X-Vesper-Cache"))
			}
		}
	}
	if upstreamHits.Load() != 0 {
		t.Fatalf("offline cache misses made %d upstream requests, want 0", upstreamHits.Load())
	}

	// 3. Offline-only mode: pre-populated local cache hits and static endpoints
	// still succeed with 0 upstream requests.
	for _, p := range []string{
		"/goproxy/example.com/mod/@v/v1.0.0.info",
		"/npm/is-odd",
		"/nix/abc.narinfo",
		"/v2/library/alpine/blobs/" + cachedDigest,
	} {
		code, _, h := do(offlineCtx, http.MethodGet, p)
		if code != http.StatusOK || h.Get("X-Vesper-Cache") != "HIT" {
			t.Fatalf("offline cached %s: status=%d cache=%q, want 200 HIT", p, code, h.Get("X-Vesper-Cache"))
		}
	}
	for _, p := range []string{"/nix/nix-cache-info", "/v2/"} {
		if code, _, _ := do(offlineCtx, http.MethodGet, p); code != http.StatusOK {
			t.Fatalf("offline static %s: status=%d, want 200", p, code)
		}
	}
	if upstreamHits.Load() != 0 {
		t.Fatalf("offline cache hits made %d upstream requests, want 0", upstreamHits.Load())
	}

	// 4. Defense-in-depth: doOCIUpstream refuses offline-only contexts directly.
	if res, err := cs.doOCIUpstream(offlineCtx, http.MethodGet, upstream.URL+"/v2/test/manifests/latest", ""); err == nil {
		_ = res.Body.Close()
		t.Fatal("expected doOCIUpstream to fail with offline-only context")
	}
	if upstreamHits.Load() != 0 {
		t.Fatalf("doOCIUpstream offline made %d upstream requests, want 0", upstreamHits.Load())
	}
}

func TestCacheStoreStatsAndPrune(t *testing.T) {
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/nix/abc.narinfo":
			_, _ = io.WriteString(w, "StorePath: /nix/store/abc-rustc\nNarHash: sha256:1111\nNarSize: 100\n")
		case "/goproxy/example.com/mod/@v/v1.0.0.info":
			_, _ = io.WriteString(w, `{"Version":"v1.0.0"}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer upstream.Close()

	cs, err := NewCacheStore(CacheStoreConfig{
		Dir:         t.TempDir(),
		GoUpstream:  upstream.URL + "/goproxy",
		NixUpstream: upstream.URL + "/nix",
	})
	if err != nil {
		t.Fatal(err)
	}
	origKey := cs.NixPublicKey()

	get := func(p string) int {
		req := httptest.NewRequest(http.MethodGet, "http://"+InternalCacheHost+p, nil)
		rec := httptest.NewRecorder()
		cs.ServeHTTP(rec, req)
		return rec.Code
	}
	if code := get("/nix/abc.narinfo"); code != 200 {
		t.Fatalf("first nix fetch status=%d", code)
	}
	if code := get("/nix/abc.narinfo"); code != 200 {
		t.Fatalf("second nix fetch status=%d", code)
	}
	if code := get("/goproxy/example.com/mod/@v/v1.0.0.info"); code != 200 {
		t.Fatalf("go fetch status=%d", code)
	}

	st := cs.Stats()
	if st.NixClosures != 1 {
		t.Fatalf("NixClosures = %d, want 1", st.NixClosures)
	}
	if st.TotalBytes <= 0 || st.NixPublicKey != origKey {
		t.Fatalf("unexpected stats: %+v", st)
	}
	var nixBucket CacheBucketStats
	for _, b := range st.Buckets {
		if b.Kind == CacheKindNix {
			nixBucket = b
		}
	}
	if nixBucket.Hits != 1 || nixBucket.Misses != 1 || nixBucket.HitRate != 0.5 {
		t.Fatalf("unexpected nix bucket stats: %+v", nixBucket)
	}

	freed, removed, err := cs.Prune(CacheKindNix)
	if err != nil || freed <= 0 || removed != 1 {
		t.Fatalf("Prune(nix) = freed=%d removed=%d err=%v", freed, removed, err)
	}
	stAfter := cs.Stats()
	if stAfter.NixClosures != 0 || cs.NixPublicKey() != origKey {
		t.Fatalf("after prune: closures=%d key=%s", stAfter.NixClosures, cs.NixPublicKey())
	}
	if _, _, err := cs.Prune("unknown"); err == nil {
		t.Fatal("expected error for unknown cache kind")
	}
}
