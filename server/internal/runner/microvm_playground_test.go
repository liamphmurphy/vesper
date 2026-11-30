package runner

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
)

func TestWarmUpPlaygroundRouteDoesNotFollowRedirects(t *testing.T) {
	var targetHits atomic.Int32
	target := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		targetHits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer target.Close()

	var proxyHits atomic.Int32
	proxySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		proxyHits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer proxySrv.Close()
	t.Setenv("HTTP_PROXY", proxySrv.URL)

	for _, status := range []int{
		http.StatusMovedPermanently,
		http.StatusFound,
		http.StatusSeeOther,
		http.StatusTemporaryRedirect,
		http.StatusPermanentRedirect,
	} {
		var guestHits atomic.Int32
		guest := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			guestHits.Add(1)
			w.Header().Set("Location", target.URL+"/secret")
			w.WriteHeader(status)
		}))

		warmUpPlaygroundRoute(context.Background(), strings.TrimPrefix(guest.URL, "http://"))
		guest.Close()

		if got := guestHits.Load(); got != 1 {
			t.Fatalf("status %d: guest received %d requests, want 1", status, got)
		}
		if got := targetHits.Load(); got != 0 {
			t.Fatalf("status %d: redirect target received %d requests, want 0 (SSRF)", status, got)
		}
		if got := proxyHits.Load(); got != 0 {
			t.Fatalf("status %d: HTTP_PROXY received %d requests, want 0", status, got)
		}
	}
}
