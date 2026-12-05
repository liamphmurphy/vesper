package httpapi

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/transfer"
)

func TestCompanionPairingAuthAndRevocation(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	srv := &Server{
		Pool: pool,
		Q:    q,
		Companion: &CompanionRuntimeInfo{
			Enabled:         true,
			Port:            8443,
			CertFingerprint: strings.Repeat("a", 64),
			DiscoverNetworkFn: func(context.Context) companion.NetworkInfo {
				return companion.NetworkInfo{
					HostName:           "liam-mbp",
					LANAddresses:       []string{"192.168.1.42"},
					TailscaleAddresses: []string{"100.64.0.10"},
					TailscaleDNS:       "liam-mbp.tailnet.ts.net",
				}
			},
		},
	}
	handler := srv.Handler()

	// 1. Mint a browser session cookie (simulating the Mac app).
	sessionToken, err := auth.NewSession(ctx, q)
	if err != nil {
		t.Fatalf("NewSession: %v", err)
	}
	sessionCookie := &http.Cookie{Name: auth.SessionCookie, Value: sessionToken}

	// 2. Request a QR pairing code from the Mac app.
	req := httptest.NewRequest(http.MethodPost, "/api/v1/companion/pairing-code", nil)
	req.AddCookie(sessionCookie)
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("pairing-code status = %d, body = %s", rec.Code, rec.Body.String())
	}
	var codeResp companionPairingCodeOut
	if err := json.Unmarshal(rec.Body.Bytes(), &codeResp); err != nil {
		t.Fatalf("decode pairing-code: %v", err)
	}
	if !strings.HasPrefix(codeResp.Code, companion.PairingCodePrefix) {
		t.Fatalf("unexpected code prefix: %q", codeResp.Code)
	}
	if !strings.HasPrefix(codeResp.PayloadURI, "vesper-pair://v1?data=") {
		t.Fatalf("unexpected payload_uri: %q", codeResp.PayloadURI)
	}

	// 3. Unauthenticated iPhone redeems the pairing code.
	pairBody, _ := json.Marshal(companionPairIn{
		Code:       codeResp.Code,
		DeviceName: "Liam's iPhone 18 Pro Max",
		Platform:   "ios",
	})
	pairReq := httptest.NewRequest(http.MethodPost, CompanionPairPath, bytes.NewReader(pairBody))
	pairRec := httptest.NewRecorder()
	handler.ServeHTTP(pairRec, pairReq)
	if pairRec.Code != http.StatusCreated {
		t.Fatalf("pair status = %d, body = %s", pairRec.Code, pairRec.Body.String())
	}
	var pairResp companionPairOut
	if err := json.Unmarshal(pairRec.Body.Bytes(), &pairResp); err != nil {
		t.Fatalf("decode pair response: %v", err)
	}
	if !strings.HasPrefix(pairResp.DeviceToken, companion.DeviceTokenPrefix) {
		t.Fatalf("unexpected device token: %q", pairResp.DeviceToken)
	}

	// 4. iPhone calls a person-facing API route using Authorization: Bearer vcd_...
	statusReq := httptest.NewRequest(http.MethodGet, "/api/v1/companion/status", nil)
	statusReq.Header.Set("Authorization", "Bearer "+pairResp.DeviceToken)
	statusRec := httptest.NewRecorder()
	handler.ServeHTTP(statusRec, statusReq)
	if statusRec.Code != http.StatusOK {
		t.Fatalf("status with bearer token = %d, body = %s", statusRec.Code, statusRec.Body.String())
	}
	var statusResp companionStatusOut
	if err := json.Unmarshal(statusRec.Body.Bytes(), &statusResp); err != nil {
		t.Fatalf("decode status: %v", err)
	}
	if !statusResp.Enabled || statusResp.Port != 8443 || len(statusResp.Devices) != 1 {
		t.Fatalf("unexpected status: %+v", statusResp)
	}

	// 5. Mac revokes the device.
	delReq := httptest.NewRequest(http.MethodDelete, "/api/v1/companion/devices/"+pairResp.DeviceID.String(), nil)
	delReq.AddCookie(sessionCookie)
	delRec := httptest.NewRecorder()
	handler.ServeHTTP(delRec, delReq)
	if delRec.Code != http.StatusNoContent {
		t.Fatalf("revoke status = %d, body = %s", delRec.Code, delRec.Body.String())
	}

	// 6. Revoked token is immediately rejected with 401.
	retryReq := httptest.NewRequest(http.MethodGet, "/api/v1/companion/status", nil)
	retryReq.Header.Set("Authorization", "Bearer "+pairResp.DeviceToken)
	retryRec := httptest.NewRecorder()
	handler.ServeHTTP(retryRec, retryReq)
	if retryRec.Code != http.StatusUnauthorized {
		t.Fatalf("expected 401 after revocation, got %d", retryRec.Code)
	}
}

func TestCompanionBearerAuthStreamsSSEEvents(t *testing.T) {
	t.Parallel()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()

	pool := testdb.New(t)
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	code, _, err := companion.NewPairingCode(ctx, q)
	if err != nil {
		t.Fatalf("NewPairingCode: %v", err)
	}
	_, token, err := companion.RedeemPairingCode(ctx, q, u.ID, code, "Test iPhone", "ios")
	if err != nil {
		t.Fatalf("RedeemPairingCode: %v", err)
	}

	hub := realtime.New()
	defer hub.Close()
	srv := &Server{
		Pool:      pool,
		Q:         q,
		Events:    hub,
		Companion: &CompanionRuntimeInfo{Enabled: true},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	req, err := http.NewRequestWithContext(ctx, http.MethodGet, ts.URL+"/events", nil)
	if err != nil {
		t.Fatalf("NewRequest: %v", err)
	}
	req.Header.Set("Accept", "text/event-stream")
	req.Header.Set("Authorization", "Bearer "+token)

	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("GET /events: %v", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusOK {
		t.Fatalf("GET /events status = %d, want 200", resp.StatusCode)
	}
	if ct := resp.Header.Get("Content-Type"); !strings.HasPrefix(ct, "text/event-stream") {
		t.Fatalf("Content-Type = %q, want text/event-stream", ct)
	}
	scanner := bufio.NewScanner(resp.Body)
	if !scanner.Scan() {
		t.Fatalf("expected initial SSE frame, err=%v", scanner.Err())
	}
	if line := scanner.Text(); !strings.Contains(line, `"type":"reset"`) {
		t.Fatalf("first SSE line = %q, want reset event", line)
	}
}

func TestCompanionDisabledRejectsExistingTokensAndPairing(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	code, _, err := companion.NewPairingCode(ctx, q)
	if err != nil {
		t.Fatalf("NewPairingCode: %v", err)
	}
	_, token, err := companion.RedeemPairingCode(ctx, q, u.ID, code, "Test iPhone", "ios")
	if err != nil {
		t.Fatalf("RedeemPairingCode: %v", err)
	}
	pendingCode, _, err := companion.NewPairingCode(ctx, q)
	if err != nil {
		t.Fatalf("NewPairingCode pending: %v", err)
	}

	hub := realtime.New()
	defer hub.Close()
	srv := &Server{
		Pool:      pool,
		Q:         q,
		Tracker:   &tracker.Service{Pool: pool},
		Events:    hub,
		Companion: &CompanionRuntimeInfo{Enabled: true},
	}
	handler := srv.Handler()

	// While enabled, the bearer token works on companion-accessible routes.
	for _, path := range []string{"/api/v1/companion/status", "/api/v1/inbox", "/api/v1/chats"} {
		req := httptest.NewRequest(http.MethodGet, path, nil)
		req.Header.Set("Authorization", "Bearer "+token)
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("enabled GET %s = %d, want 200 (body=%s)", path, rec.Code, rec.Body.String())
		}
	}

	// Disable companion access: existing tokens must be rejected immediately.
	srv.Companion.Enabled = false
	for _, path := range []string{"/api/v1/companion/status", "/api/v1/inbox", "/api/v1/chats", "/events"} {
		req := httptest.NewRequest(http.MethodGet, path, nil)
		req.Header.Set("Authorization", "Bearer "+token)
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		if rec.Code != http.StatusForbidden {
			t.Fatalf("disabled GET %s = %d, want 403 (body=%s)", path, rec.Code, rec.Body.String())
		}
	}

	// Redeeming a previously minted pairing code while disabled must also be refused.
	pairBody, _ := json.Marshal(companionPairIn{
		Code:       pendingCode,
		DeviceName: "Late iPhone",
		Platform:   "ios",
	})
	pairReq := httptest.NewRequest(http.MethodPost, CompanionPairPath, bytes.NewReader(pairBody))
	pairRec := httptest.NewRecorder()
	handler.ServeHTTP(pairRec, pairReq)
	if pairRec.Code != http.StatusConflict {
		t.Fatalf("disabled POST %s = %d, want 409 (body=%s)", CompanionPairPath, pairRec.Code, pairRec.Body.String())
	}

	// Nil CompanionRuntimeInfo must also reject bearer tokens.
	srv.Companion = nil
	req := httptest.NewRequest(http.MethodGet, "/api/v1/inbox", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("nil Companion GET /api/v1/inbox = %d, want 403", rec.Code)
	}
}

func TestCompanionBearerTokenRestrictedFromAdminAndExportRoutes(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	code, _, err := companion.NewPairingCode(ctx, q)
	if err != nil {
		t.Fatalf("NewPairingCode: %v", err)
	}
	dev, token, err := companion.RedeemPairingCode(ctx, q, u.ID, code, "Test iPhone", "ios")
	if err != nil {
		t.Fatalf("RedeemPairingCode: %v", err)
	}

	srv := &Server{
		Pool:      pool,
		Q:         q,
		Tracker:   &tracker.Service{Pool: pool},
		Exporter:  &transfer.Exporter{Pool: pool, Blobs: noBlobs{}, AppVersion: "test"},
		Companion: &CompanionRuntimeInfo{Enabled: true, Port: 8443},
	}
	handler := srv.Handler()

	// 1. Companion bearer token must be rejected (403) on sensitive / desktop-only routes.
	blocked := []struct {
		method string
		path   string
	}{
		{http.MethodGet, "/api/v1/instance/export"},
		{http.MethodGet, "/api/v1/tickets/../instance/export"},
		{http.MethodGet, "/api/v1/instance/backup-encryption"},
		{http.MethodPut, "/api/v1/instance/backup-encryption"},
		{http.MethodDelete, "/api/v1/instance/backup-encryption"},
		{http.MethodGet, "/api/v1/secrets"},
		{http.MethodPost, "/api/v1/secrets"},
		{http.MethodGet, "/api/v1/api-secrets"},
		{http.MethodPost, "/api/v1/api-secrets"},
		{http.MethodPost, "/api/v1/api-secret-approvals/00000000-0000-0000-0000-000000000001"},
		{http.MethodPost, "/api/v1/companion/pairing-code"},
		{http.MethodGet, "/api/v1/companion/devices"},
		{http.MethodDelete, "/api/v1/companion/devices/" + dev.ID.String()},
		{http.MethodGet, "/api/v1/sign-ins"},
		{http.MethodPost, "/api/v1/browser-extension-token"},
		{http.MethodPost, "/api/v1/agents/assistant/tokens"},
		{http.MethodPut, "/api/v1/chats/00000000-0000-0000-0000-000000000001/local-only"},
		{http.MethodGet, "/api/v1/runner/settings"},
		{http.MethodGet, "/api/v1/knowledge/folder-syncs"},
		{http.MethodGet, "/api/v1/wiki/export"},
		{http.MethodGet, "/api/v1/memories/export"},
		{http.MethodGet, "/api/v1/connectors"},
		{http.MethodPost, "/api/v1/connector-approvals/00000000-0000-0000-0000-000000000001"},
		{http.MethodPost, "/api/v1/connector-proposals/00000000-0000-0000-0000-000000000001"},
		{http.MethodGet, "/api/v1/chats/00000000-0000-0000-0000-000000000001/connector-approvals"},
		{http.MethodGet, "/api/v1/db-studio/connections"},
		{http.MethodPut, "/api/v1/media/providers/gemini/secret"},
	}
	for _, tc := range blocked {
		req := httptest.NewRequest(tc.method, tc.path, nil)
		req.Header.Set("Authorization", "Bearer "+token)
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		if rec.Code != http.StatusForbidden {
			t.Errorf("companion %s %s = %d, want 403 (body=%s)", tc.method, tc.path, rec.Code, rec.Body.String())
		}
	}

	// 2. Legitimate companion endpoints still succeed with the same token.
	allowed := []string{
		"/api/v1/companion/status",
		"/api/v1/inbox",
		"/api/v1/chats",
		"/api/v1/personas",
	}
	for _, p := range allowed {
		req := httptest.NewRequest(http.MethodGet, p, nil)
		req.Header.Set("Authorization", "Bearer "+token)
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Errorf("companion GET %s = %d, want 200 (body=%s)", p, rec.Code, rec.Body.String())
		}
	}

	// 3. Normal session-authenticated owner requests still succeed on /api/v1/instance/export.
	sessionToken, err := auth.NewSession(ctx, q)
	if err != nil {
		t.Fatalf("NewSession: %v", err)
	}
	exportReq := httptest.NewRequest(http.MethodGet, "/api/v1/instance/export", nil)
	exportReq.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	exportRec := httptest.NewRecorder()
	handler.ServeHTTP(exportRec, exportReq)
	if exportRec.Code != http.StatusOK {
		t.Fatalf("owner session GET /api/v1/instance/export = %d, want 200 (body=%s)", exportRec.Code, exportRec.Body.String())
	}
	if ct := exportRec.Header().Get("Content-Type"); ct != "application/zip" {
		t.Fatalf("owner session export Content-Type = %q, want application/zip", ct)
	}
}
