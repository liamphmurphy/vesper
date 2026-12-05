package httpapi

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/push"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type recordingNotifier struct {
	mu      sync.Mutex
	sent    []push.Alert
	targets []push.DeviceTarget
	err     error
}

func (n *recordingNotifier) Send(_ context.Context, target push.DeviceTarget, alert push.Alert) error {
	n.mu.Lock()
	defer n.mu.Unlock()
	n.targets = append(n.targets, target)
	n.sent = append(n.sent, alert)
	return n.err
}

func testP8PEM(t *testing.T) string {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("generate p256 key: %v", err)
	}
	der, err := x509.MarshalPKCS8PrivateKey(key)
	if err != nil {
		t.Fatalf("marshal pkcs8: %v", err)
	}
	return string(pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: der}))
}

func TestCompanionAPNSConfigPushTokenAndDelivery(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	q := store.New(pool)

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("new secrets box: %v", err)
	}
	notifier := &recordingNotifier{}
	pushSvc := &push.Service{Pool: pool, Q: q, Box: box, NotifierOverride: notifier}

	srv := &Server{
		Pool:    pool,
		Q:       q,
		Secrets: &secrets.Service{Q: q, Box: box},
		Push:    pushSvc,
		Companion: &CompanionRuntimeInfo{
			Enabled:         true,
			Port:            8443,
			CertFingerprint: "ab:cd",
			DiscoverNetworkFn: func(context.Context) companion.NetworkInfo {
				return companion.NetworkInfo{HostName: "test-mac"}
			},
		},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	// Seed owner & session.
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	sessionToken, err := auth.NewSession(ctx, q)
	if err != nil {
		t.Fatalf("create session: %v", err)
	}
	ownerReq := func(method, path string, body any) *http.Response {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, _ := http.NewRequest(method, ts.URL+path, &buf)
		req.Header.Set("Content-Type", "application/json")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		resp, err := ts.Client().Do(req)
		if err != nil {
			t.Fatalf("%s %s: %v", method, path, err)
		}
		return resp
	}

	// Pair a companion device through the HTTP pairing flow.
	code, _, err := companion.NewPairingCode(ctx, q)
	if err != nil {
		t.Fatalf("new pairing code: %v", err)
	}
	pairBody, _ := json.Marshal(companionPairIn{Code: code, DeviceName: "Liam's iPhone", Platform: "ios"})
	pairResp, err := ts.Client().Post(ts.URL+CompanionPairPath, "application/json", bytes.NewReader(pairBody))
	if err != nil {
		t.Fatalf("pair: %v", err)
	}
	if pairResp.StatusCode != http.StatusCreated {
		t.Fatalf("expected 201 on pair, got %d", pairResp.StatusCode)
	}
	var paired companionPairOut
	if err := json.NewDecoder(pairResp.Body).Decode(&paired); err != nil {
		t.Fatalf("decode pair: %v", err)
	}
	pairResp.Body.Close()
	deviceToken := paired.DeviceToken
	companionReq := func(method, path string, body any) *http.Response {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, _ := http.NewRequest(method, ts.URL+path, &buf)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Authorization", "Bearer "+deviceToken)
		resp, err := ts.Client().Do(req)
		if err != nil {
			t.Fatalf("%s %s: %v", method, path, err)
		}
		return resp
	}

	// 1. Companion device is blocked from reading/writing APNs credentials.
	resp := companionReq(http.MethodGet, "/api/v1/companion/apns", nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 for companion GET /apns, got %d", resp.StatusCode)
	}

	// 2. Companion device registers its APNs token.
	apnsToken := strings.Repeat("a1", 32)
	resp = companionReq(http.MethodPut, "/api/v1/companion/push-token", map[string]any{
		"token":       apnsToken,
		"environment": "sandbox",
	})
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 registering push token, got %d", resp.StatusCode)
	}
	resp.Body.Close()

	// 3. Owner configures APNs .p8 Auth Key; response never includes private key.
	resp = ownerReq(http.MethodPut, "/api/v1/companion/apns", map[string]any{
		"team_id":             "9NF7WHQFMQ",
		"key_id":              "AB12CD34EF",
		"bundle_id":           "com.liamphmurphy.vesper.companion",
		"default_environment": "production",
		"private_key_p8":      testP8PEM(t),
	})
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 saving APNs config, got %d", resp.StatusCode)
	}
	var cfgView push.ConfigView
	if err := json.NewDecoder(resp.Body).Decode(&cfgView); err != nil {
		t.Fatalf("decode config view: %v", err)
	}
	resp.Body.Close()
	if !cfgView.Configured || !cfgView.Enabled || cfgView.RegisteredDevices != 1 {
		t.Fatalf("unexpected APNs config view: %+v", cfgView)
	}

	// 4. Owner triggers test push; notifier receives alert for the sandbox device.
	resp = ownerReq(http.MethodPost, "/api/v1/companion/apns/test", nil)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 on test push, got %d", resp.StatusCode)
	}
	resp.Body.Close()
	if len(notifier.sent) != 1 || notifier.targets[0].Token != apnsToken || notifier.targets[0].Environment != "sandbox" {
		t.Fatalf("unexpected test delivery: sent=%d targets=%+v", len(notifier.sent), notifier.targets)
	}

	// 5. Unregistered device token (410 Gone) is automatically cleared.
	notifier.err = push.ErrUnregistered
	resp = ownerReq(http.MethodPost, "/api/v1/companion/apns/test", nil)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 on test push with 410, got %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = ownerReq(http.MethodGet, "/api/v1/companion/apns", nil)
	var afterView push.ConfigView
	_ = json.NewDecoder(resp.Body).Decode(&afterView)
	resp.Body.Close()
	if afterView.RegisteredDevices != 0 {
		t.Fatalf("expected unregistered token to be cleared, got registered_devices=%d", afterView.RegisteredDevices)
	}
}
