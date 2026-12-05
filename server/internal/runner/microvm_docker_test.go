package runner

import (
	"io"
	"net/http"
	"strings"
	"testing"
)

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestCreateGuestServiceContainerRecoversFromNameConflict409(t *testing.T) {
	t.Parallel()
	b := &MicroVM{}
	cname := serviceContainerName("run1-3", "postgres")
	var calls []string
	createAttempts := 0

	hc := &http.Client{
		Transport: roundTripFunc(func(req *http.Request) (*http.Response, error) {
			calls = append(calls, req.Method+" "+req.URL.RequestURI())
			switch {
			case req.Method == http.MethodPost && strings.HasPrefix(req.URL.Path, "/v1.47/containers/create"):
				createAttempts++
				if createAttempts == 1 {
					return &http.Response{
						StatusCode: http.StatusConflict,
						Body:       io.NopCloser(strings.NewReader(`{"message":"Conflict. The container name \"/` + cname + `\" is already in use"}`)),
						Header:     make(http.Header),
					}, nil
				}
				return &http.Response{
					StatusCode: http.StatusCreated,
					Body:       io.NopCloser(strings.NewReader(`{"Id":"cid-fresh-123"}`)),
					Header:     make(http.Header),
				}, nil
			case req.Method == http.MethodDelete && req.URL.Path == "/v1.47/containers/"+cname:
				if req.URL.Query().Get("force") != "true" || req.URL.Query().Get("v") != "true" {
					t.Fatalf("unexpected delete query: %s", req.URL.RawQuery)
				}
				return &http.Response{
					StatusCode: http.StatusNoContent,
					Body:       io.NopCloser(strings.NewReader("")),
					Header:     make(http.Header),
				}, nil
			default:
				t.Fatalf("unexpected docker request: %s %s", req.Method, req.URL.RequestURI())
				return nil, nil
			}
		}),
	}

	id, recovered, err := b.createGuestServiceContainer(t.Context(), hc, cname, map[string]any{"Image": "postgres:17-alpine"})
	if err != nil {
		t.Fatalf("createGuestServiceContainer: %v", err)
	}
	if !recovered {
		t.Fatal("expected recovered=true after 409 conflict cleanup")
	}
	if id != "cid-fresh-123" {
		t.Fatalf("id = %q, want cid-fresh-123", id)
	}
	if len(calls) != 3 {
		t.Fatalf("expected 3 docker calls (create 409, delete, create 201), got %d: %v", len(calls), calls)
	}
}

func TestCreateGuestServiceContainerDoesNotDeleteOnNonConflictError(t *testing.T) {
	t.Parallel()
	b := &MicroVM{}
	cname := serviceContainerName("run1-3", "postgres")
	deleteCalled := false

	hc := &http.Client{
		Transport: roundTripFunc(func(req *http.Request) (*http.Response, error) {
			if req.Method == http.MethodDelete {
				deleteCalled = true
			}
			return &http.Response{
				StatusCode: http.StatusInternalServerError,
				Body:       io.NopCloser(strings.NewReader(`{"message":"daemon error"}`)),
				Header:     make(http.Header),
			}, nil
		}),
	}

	_, recovered, err := b.createGuestServiceContainer(t.Context(), hc, cname, map[string]any{"Image": "postgres:17-alpine"})
	if err == nil {
		t.Fatal("expected error on 500")
	}
	if recovered {
		t.Fatal("expected recovered=false on 500")
	}
	if deleteCalled {
		t.Fatal("DELETE must not be issued on non-409 create errors")
	}
}
