package push

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"math/big"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
)

func generateTestP8(t *testing.T) (*ecdsa.PrivateKey, string) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("generate p256 key: %v", err)
	}
	der, err := x509.MarshalPKCS8PrivateKey(key)
	if err != nil {
		t.Fatalf("marshal pkcs8: %v", err)
	}
	pemBytes := pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: der})
	return key, string(pemBytes)
}

func TestParseP8PrivateKeyAndSignES256JWT(t *testing.T) {
	origKey, pemText := generateTestP8(t)

	parsed, err := ParseP8PrivateKey(pemText)
	if err != nil {
		t.Fatalf("ParseP8PrivateKey failed: %v", err)
	}
	if !parsed.Equal(origKey) {
		t.Fatalf("parsed key mismatch")
	}

	now := time.Unix(1_760_000_000, 0).UTC()
	tok, err := signES256JWT("KEY1234567", "TEAM123456", now, parsed)
	if err != nil {
		t.Fatalf("signES256JWT failed: %v", err)
	}
	parts := strings.Split(tok, ".")
	if len(parts) != 3 {
		t.Fatalf("expected 3 JWT parts, got %d", len(parts))
	}

	// Verify header & claims.
	hdrBytes, err := base64.RawURLEncoding.DecodeString(parts[0])
	if err != nil {
		t.Fatalf("decode header: %v", err)
	}
	var hdr map[string]string
	if err := json.Unmarshal(hdrBytes, &hdr); err != nil {
		t.Fatalf("unmarshal header: %v", err)
	}
	if hdr["alg"] != "ES256" || hdr["kid"] != "KEY1234567" {
		t.Fatalf("unexpected header: %+v", hdr)
	}

	claimsBytes, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil {
		t.Fatalf("decode claims: %v", err)
	}
	var claims struct {
		Iss string `json:"iss"`
		Iat int64  `json:"iat"`
	}
	if err := json.Unmarshal(claimsBytes, &claims); err != nil {
		t.Fatalf("unmarshal claims: %v", err)
	}
	if claims.Iss != "TEAM123456" || claims.Iat != now.Unix() {
		t.Fatalf("unexpected claims: %+v", claims)
	}

	// Verify raw R||S ES256 signature with the public key.
	sigBytes, err := base64.RawURLEncoding.DecodeString(parts[2])
	if err != nil {
		t.Fatalf("decode sig: %v", err)
	}
	if len(sigBytes) != 64 {
		t.Fatalf("expected 64-byte raw ES256 signature, got %d", len(sigBytes))
	}
	r := new(big.Int).SetBytes(sigBytes[:32])
	s := new(big.Int).SetBytes(sigBytes[32:])
	digest := sha256.Sum256([]byte(parts[0] + "." + parts[1]))
	if !ecdsa.Verify(&origKey.PublicKey, digest[:], r, s) {
		t.Fatalf("ES256 signature failed verification")
	}
}

func TestAPNSClientSendPayloadHeadersAndJWTCaching(t *testing.T) {
	key, _ := generateTestP8(t)

	var mu sync.Mutex
	var gotPath, gotAuth, gotTopic, gotPushType, gotCollapse string
	var gotPayload apnsPayload
	var auths []string

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		gotPath = r.URL.Path
		gotAuth = r.Header.Get("authorization")
		gotTopic = r.Header.Get("apns-topic")
		gotPushType = r.Header.Get("apns-push-type")
		gotCollapse = r.Header.Get("apns-collapse-id")
		auths = append(auths, gotAuth)
		if err := json.NewDecoder(r.Body).Decode(&gotPayload); err != nil {
			t.Errorf("decode payload: %v", err)
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer srv.Close()

	clock := time.Unix(1_760_000_000, 0).UTC()
	client := NewAPNSClient("TEAM123456", "KEY1234567", "com.liamphmurphy.vesper.companion", key)
	client.ProductionURL = srv.URL
	client.SandboxURL = srv.URL
	client.HTTPClient = srv.Client()
	client.Now = func() time.Time { return clock }

	token := strings.Repeat("ab", 32)
	alert := Alert{
		ID:         "approval:11111111-1111-1111-1111-111111111111:1",
		Title:      "Approval needed: Run bash",
		Body:       "Judy · PAY-42",
		Badge:      2,
		Category:   CategoryApproval,
		ThreadID:   "ticket:PAY-42",
		CollapseID: "approval:11111111-1111-1111-1111-111111111111",
		Target: ActionTarget{
			ItemID: "approval:11111111-1111-1111-1111-111111111111",
			Kind:   "approval",
			Href:   "/chat/22222222-2222-2222-2222-222222222222",
		},
	}
	target := DeviceTarget{
		DeviceID:    uuid.New(),
		DeviceName:  "Liam's iPhone",
		Token:       token,
		Environment: EnvSandbox,
	}

	if err := client.Send(context.Background(), target, alert); err != nil {
		t.Fatalf("first Send failed: %v", err)
	}
	// Second send within 45m reuses cached JWT.
	clock = clock.Add(10 * time.Minute)
	if err := client.Send(context.Background(), target, alert); err != nil {
		t.Fatalf("second Send failed: %v", err)
	}
	// Third send after 46m refreshes JWT.
	clock = clock.Add(36 * time.Minute)
	if err := client.Send(context.Background(), target, alert); err != nil {
		t.Fatalf("third Send failed: %v", err)
	}

	mu.Lock()
	defer mu.Unlock()
	if gotPath != "/3/device/"+token {
		t.Fatalf("unexpected path: %q", gotPath)
	}
	if !strings.HasPrefix(gotAuth, "bearer ") {
		t.Fatalf("missing bearer auth header: %q", gotAuth)
	}
	if gotTopic != "com.liamphmurphy.vesper.companion" || gotPushType != "alert" {
		t.Fatalf("unexpected APNs headers: topic=%q type=%q", gotTopic, gotPushType)
	}
	if gotCollapse != alert.CollapseID {
		t.Fatalf("unexpected collapse id: %q", gotCollapse)
	}
	if gotPayload.APS.Category != CategoryApproval || gotPayload.APS.InterruptionLevel != "time-sensitive" {
		t.Fatalf("unexpected APS block: %+v", gotPayload.APS)
	}
	if gotPayload.Vesper.ItemID != alert.Target.ItemID {
		t.Fatalf("unexpected vesper payload: %+v", gotPayload.Vesper)
	}
	if len(auths) != 3 || auths[0] != auths[1] || auths[1] == auths[2] {
		t.Fatalf("expected JWT caching within 45m and refresh after: %v", auths)
	}
}

func TestAPNSClientMapsUnregisteredAndBadDeviceToken(t *testing.T) {
	key, _ := generateTestP8(t)

	for _, tc := range []struct {
		name   string
		status int
		reason string
	}{
		{"410 Gone", http.StatusGone, "Unregistered"},
		{"400 BadDeviceToken", http.StatusBadRequest, "BadDeviceToken"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.WriteHeader(tc.status)
				_ = json.NewEncoder(w).Encode(apnsErrorBody{Reason: tc.reason})
			}))
			defer srv.Close()

			client := NewAPNSClient("TEAM123456", "KEY1234567", DefaultBundleID, key)
			client.ProductionURL = srv.URL
			client.HTTPClient = srv.Client()

			err := client.Send(context.Background(), DeviceTarget{
				Token:       strings.Repeat("cd", 32),
				Environment: EnvProduction,
			}, Alert{Title: "Hi", Body: "Test"})
			if !errors.Is(err, ErrUnregistered) {
				t.Fatalf("expected ErrUnregistered, got %v", err)
			}
		})
	}
}

func TestValidateDeviceToken(t *testing.T) {
	raw := "<AABBCCDD 11223344 aabbccdd 11223344 aabbccdd 11223344 aabbccdd 11223344>"
	norm, err := ValidateDeviceToken(raw)
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	if norm != "aabbccdd11223344aabbccdd11223344aabbccdd11223344aabbccdd11223344" {
		t.Fatalf("unexpected normalized token: %q", norm)
	}
	if _, err := ValidateDeviceToken("not-hex"); err == nil {
		t.Fatalf("expected error for invalid token")
	}
	if _, err := ValidateDeviceToken("abcd"); err == nil {
		t.Fatalf("expected error for short token")
	}
}
