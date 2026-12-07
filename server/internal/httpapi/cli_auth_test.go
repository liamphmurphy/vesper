package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"regexp"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func newCLIAuthTestServer(t *testing.T) *Server {
	t.Helper()
	pool := testdb.New(t)
	q := store.New(pool)
	if _, err := seed.Run(context.Background(), pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	return &Server{
		Pool:         pool,
		Q:            q,
		AnonymousAPI: true,
	}
}

func TestCLIAuthBrowserLinkFlow(t *testing.T) {
	t.Parallel()
	s := newCLIAuthTestServer(t)
	h := s.Handler()

	// 1. Start a CLI auth session (unauthenticated).
	startBody := `{"device_name":"liam-nixos","platform":"tui"}`
	startReq := httptest.NewRequest(http.MethodPost, CLIAuthStartPath, strings.NewReader(startBody))
	startRec := httptest.NewRecorder()
	h.ServeHTTP(startRec, startReq)
	if startRec.Code != http.StatusCreated {
		t.Fatalf("POST %s = %d, want 201 (body=%s)", CLIAuthStartPath, startRec.Code, startRec.Body.String())
	}
	var started cliAuthStartOut
	if err := json.NewDecoder(startRec.Body).Decode(&started); err != nil {
		t.Fatalf("decode start response: %v", err)
	}
	if started.SessionID == "" || started.PollToken == "" || started.Code == "" || !strings.Contains(started.VerifyURL, CLIAuthVerifyPrefix) {
		t.Fatalf("unexpected start response: %+v", started)
	}

	// 2. Poll with wrong token -> 401.
	badPollReq := httptest.NewRequest(http.MethodGet, CLIAuthPollPrefix+started.SessionID, nil)
	badPollReq.Header.Set(cliAuthPollTokenHeader, "wrong-token")
	badPollRec := httptest.NewRecorder()
	h.ServeHTTP(badPollRec, badPollReq)
	if badPollRec.Code != http.StatusUnauthorized {
		t.Fatalf("bad poll = %d, want 401", badPollRec.Code)
	}

	// 3. Poll while pending -> 200 status=pending.
	pollReq := httptest.NewRequest(http.MethodGet, CLIAuthPollPrefix+started.SessionID, nil)
	pollReq.Header.Set(cliAuthPollTokenHeader, started.PollToken)
	pollRec := httptest.NewRecorder()
	h.ServeHTTP(pollRec, pollReq)
	if pollRec.Code != http.StatusOK {
		t.Fatalf("pending poll = %d, want 200", pollRec.Code)
	}
	var polled cliAuthPollOut
	if err := json.NewDecoder(pollRec.Body).Decode(&polled); err != nil {
		t.Fatalf("decode poll: %v", err)
	}
	if polled.Status != cliAuthPending {
		t.Fatalf("poll status = %q, want pending", polled.Status)
	}

	// 4. GET verify page while signed in (newTestServer sets AnonymousAPI=true) -> renders CSRF form.
	verifyReq := httptest.NewRequest(http.MethodGet, CLIAuthVerifyPrefix+started.Code, nil)
	verifyRec := httptest.NewRecorder()
	h.ServeHTTP(verifyRec, verifyReq)
	if verifyRec.Code != http.StatusOK {
		t.Fatalf("GET verify = %d, want 200 (body=%s)", verifyRec.Code, verifyRec.Body.String())
	}
	csrfRe := regexp.MustCompile(`name="csrf" value="([^"]+)"`)
	m := csrfRe.FindStringSubmatch(verifyRec.Body.String())
	if len(m) != 2 {
		t.Fatalf("missing csrf token in verify page: %s", verifyRec.Body.String())
	}
	csrf := m[1]

	// 5. POST approve with valid CSRF.
	form := url.Values{"csrf": {csrf}}.Encode()
	approveReq := httptest.NewRequest(http.MethodPost, CLIAuthVerifyPrefix+started.Code+"/approve", bytes.NewBufferString(form))
	approveReq.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	approveRec := httptest.NewRecorder()
	h.ServeHTTP(approveRec, approveReq)
	if approveRec.Code != http.StatusOK {
		t.Fatalf("POST approve = %d, want 200 (body=%s)", approveRec.Code, approveRec.Body.String())
	}

	// 6. Poll again -> approved with vcd_ token (one-time delivery).
	poll2Req := httptest.NewRequest(http.MethodGet, CLIAuthPollPrefix+started.SessionID, nil)
	poll2Req.Header.Set(cliAuthPollTokenHeader, started.PollToken)
	poll2Rec := httptest.NewRecorder()
	h.ServeHTTP(poll2Rec, poll2Req)
	if poll2Rec.Code != http.StatusOK {
		t.Fatalf("approved poll = %d, want 200", poll2Rec.Code)
	}
	var approved cliAuthPollOut
	if err := json.NewDecoder(poll2Rec.Body).Decode(&approved); err != nil {
		t.Fatalf("decode approved poll: %v", err)
	}
	if approved.Status != cliAuthApproved || !strings.HasPrefix(approved.DeviceToken, companion.DeviceTokenPrefix) || approved.DeviceID == nil {
		t.Fatalf("unexpected approved poll: %+v", approved)
	}

	// 7. Subsequent poll returns expired (token is never delivered twice).
	poll3Req := httptest.NewRequest(http.MethodGet, CLIAuthPollPrefix+started.SessionID, nil)
	poll3Req.Header.Set(cliAuthPollTokenHeader, started.PollToken)
	poll3Rec := httptest.NewRecorder()
	h.ServeHTTP(poll3Rec, poll3Req)
	var after cliAuthPollOut
	_ = json.NewDecoder(poll3Rec.Body).Decode(&after)
	if after.Status != cliAuthExpired || after.DeviceToken != "" {
		t.Fatalf("expected expired/empty after one-time delivery, got %+v", after)
	}

	// 8. Minted TUI token authenticates API requests even when s.Companion is nil and AnonymousAPI is false.
	s.AnonymousAPI = false
	s.Companion = nil
	apiReq := httptest.NewRequest(http.MethodGet, "/api/v1/inbox", nil)
	apiReq.Header.Set("Authorization", "Bearer "+approved.DeviceToken)
	apiRec := httptest.NewRecorder()
	h.ServeHTTP(apiRec, apiReq)
	if apiRec.Code != http.StatusOK {
		t.Fatalf("GET /api/v1/inbox with TUI token = %d, want 200 (body=%s)", apiRec.Code, apiRec.Body.String())
	}
}

func TestCLIAuthDenyFlow(t *testing.T) {
	t.Parallel()
	s := newCLIAuthTestServer(t)
	h := s.Handler()

	startReq := httptest.NewRequest(http.MethodPost, CLIAuthStartPath, strings.NewReader(`{"device_name":"laptop"}`))
	startRec := httptest.NewRecorder()
	h.ServeHTTP(startRec, startReq)
	var started cliAuthStartOut
	_ = json.NewDecoder(startRec.Body).Decode(&started)

	verifyReq := httptest.NewRequest(http.MethodGet, CLIAuthVerifyPrefix+started.Code, nil)
	verifyRec := httptest.NewRecorder()
	h.ServeHTTP(verifyRec, verifyReq)
	csrf := regexp.MustCompile(`name="csrf" value="([^"]+)"`).FindStringSubmatch(verifyRec.Body.String())[1]

	denyReq := httptest.NewRequest(http.MethodPost, CLIAuthVerifyPrefix+started.Code+"/deny", bytes.NewBufferString(url.Values{"csrf": {csrf}}.Encode()))
	denyReq.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	denyRec := httptest.NewRecorder()
	h.ServeHTTP(denyRec, denyReq)
	if denyRec.Code != http.StatusOK {
		t.Fatalf("POST deny = %d, want 200", denyRec.Code)
	}

	pollReq := httptest.NewRequest(http.MethodGet, CLIAuthPollPrefix+started.SessionID, nil)
	pollReq.Header.Set(cliAuthPollTokenHeader, started.PollToken)
	pollRec := httptest.NewRecorder()
	h.ServeHTTP(pollRec, pollReq)
	var polled cliAuthPollOut
	_ = json.NewDecoder(pollRec.Body).Decode(&polled)
	if polled.Status != cliAuthDenied || polled.DeviceToken != "" {
		t.Fatalf("expected denied with no token, got %+v", polled)
	}
}
