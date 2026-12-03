package push

import (
	"bytes"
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
	"fmt"
	"io"
	"net/http"
	"strings"
	"sync"
	"time"
)

const (
	apnsProductionBaseURL = "https://api.push.apple.com"
	apnsSandboxBaseURL    = "https://api.sandbox.push.apple.com"
	// Apple accepts provider JWTs for up to 60 minutes and recommends refreshing every 20-50 minutes.
	apnsJWTTTL = 45 * time.Minute
)

// ParseP8PrivateKey parses an Apple APNs Auth Key (.p8 PKCS#8 ECDSA P-256 PEM).
func ParseP8PrivateKey(pemText string) (*ecdsa.PrivateKey, error) {
	trimmed := strings.TrimSpace(pemText)
	if trimmed == "" {
		return nil, errors.New("push: private key is empty")
	}
	block, _ := pem.Decode([]byte(trimmed))
	if block == nil {
		return nil, errors.New("push: invalid PEM block in .p8 private key")
	}
	keyAny, err := x509.ParsePKCS8PrivateKey(block.Bytes)
	if err != nil {
		// Fall back to SEC1 EC private key if someone converted the key format.
		if ecKey, ecErr := x509.ParseECPrivateKey(block.Bytes); ecErr == nil {
			keyAny = ecKey
		} else {
			return nil, fmt.Errorf("push: parse .p8 private key: %w", err)
		}
	}
	ecKey, ok := keyAny.(*ecdsa.PrivateKey)
	if !ok {
		return nil, errors.New("push: .p8 key is not an ECDSA private key")
	}
	if ecKey.Curve != elliptic.P256() {
		return nil, errors.New("push: .p8 key must use the P-256 curve")
	}
	return ecKey, nil
}

// APNSClient sends notifications directly to Apple's HTTP/2 APNs endpoints using
// ES256 provider JWTs signed with the workspace's .p8 Auth Key.
type APNSClient struct {
	KeyID         string
	TeamID        string
	BundleID      string
	PrivateKey    *ecdsa.PrivateKey
	HTTPClient    *http.Client
	ProductionURL string
	SandboxURL    string
	Now           func() time.Time

	mu        sync.Mutex
	cachedJWT string
	jwtIssued time.Time
}

// NewAPNSClient constructs an APNSClient with a pooled HTTP/2 transport.
func NewAPNSClient(teamID, keyID, bundleID string, key *ecdsa.PrivateKey) *APNSClient {
	if strings.TrimSpace(bundleID) == "" {
		bundleID = DefaultBundleID
	}
	return &APNSClient{
		KeyID:         strings.TrimSpace(keyID),
		TeamID:        strings.TrimSpace(teamID),
		BundleID:      strings.TrimSpace(bundleID),
		PrivateKey:    key,
		ProductionURL: apnsProductionBaseURL,
		SandboxURL:    apnsSandboxBaseURL,
		HTTPClient: &http.Client{
			Timeout: 15 * time.Second,
			Transport: &http.Transport{
				ForceAttemptHTTP2:   true,
				MaxIdleConns:        16,
				IdleConnTimeout:     90 * time.Second,
				TLSHandshakeTimeout: 10 * time.Second,
			},
		},
	}
}

type apnsPayload struct {
	APS    apnsAPS      `json:"aps"`
	Vesper ActionTarget `json:"vesper"`
}

type apnsAPS struct {
	Alert             apnsAlert `json:"alert"`
	Sound             string    `json:"sound,omitempty"`
	Badge             *int      `json:"badge,omitempty"`
	Category          string    `json:"category,omitempty"`
	ThreadID          string    `json:"thread-id,omitempty"`
	InterruptionLevel string    `json:"interruption-level,omitempty"`
}

type apnsAlert struct {
	Title string `json:"title"`
	Body  string `json:"body"`
}

type apnsErrorBody struct {
	Reason string `json:"reason"`
}

type apnsLiveActivityPayload struct {
	APS apnsLiveActivityAPS `json:"aps"`
}

type apnsLiveActivityAPS struct {
	Timestamp      int64                    `json:"timestamp"`
	Event          string                   `json:"event"`
	ContentState   LiveActivityContentState `json:"content-state"`
	AttributesType string                   `json:"attributes-type,omitempty"`
	Attributes     *LiveActivityAttributes  `json:"attributes,omitempty"`
	DismissalDate  *int64                   `json:"dismissal-date,omitempty"`
	Alert          *apnsAlert               `json:"alert,omitempty"`
}

// Send delivers one alert to a single iOS device over HTTP/2 APNs.
func (c *APNSClient) Send(ctx context.Context, target DeviceTarget, alert Alert) error {
	var badgePtr *int
	if alert.Badge >= 0 {
		b := alert.Badge
		badgePtr = &b
	}
	interruption := "active"
	if alert.Category == CategoryApproval || alert.Category == CategoryPushRequest || alert.Category == CategoryQuestion {
		interruption = "time-sensitive"
	}

	bodyBytes, err := json.Marshal(apnsPayload{
		APS: apnsAPS{
			Alert: apnsAlert{
				Title: alert.Title,
				Body:  alert.Body,
			},
			Sound:             "default",
			Badge:             badgePtr,
			Category:          alert.Category,
			ThreadID:          alert.ThreadID,
			InterruptionLevel: interruption,
		},
		Vesper: alert.Target,
	})
	if err != nil {
		return fmt.Errorf("push: marshal APNs payload: %w", err)
	}

	return c.postAPNS(ctx, target, c.BundleID, "alert", "10", clipASCII(alert.CollapseID, 64), bodyBytes)
}

// SendLiveActivity delivers one ActivityKit start, update, or end push over HTTP/2 APNs.
func (c *APNSClient) SendLiveActivity(ctx context.Context, target DeviceTarget, la LiveActivityPush) error {
	event := strings.ToLower(strings.TrimSpace(la.Event))
	switch event {
	case LiveActivityEventStart, LiveActivityEventUpdate, LiveActivityEventEnd:
	default:
		return fmt.Errorf("push: invalid live activity event %q", la.Event)
	}

	ts := la.Timestamp
	if ts.IsZero() {
		ts = c.now()
	}
	aps := apnsLiveActivityAPS{
		Timestamp:    ts.Unix(),
		Event:        event,
		ContentState: la.ContentState,
	}
	if event == LiveActivityEventStart {
		if la.Attributes == nil {
			return errors.New("push: live activity start push requires attributes")
		}
		aps.AttributesType = LiveActivityAttributesType
		aps.Attributes = la.Attributes
		if strings.TrimSpace(la.AlertTitle) != "" || strings.TrimSpace(la.AlertBody) != "" {
			aps.Alert = &apnsAlert{
				Title: la.AlertTitle,
				Body:  la.AlertBody,
			}
		}
	}
	if event == LiveActivityEventEnd && la.DismissalDate != nil {
		d := la.DismissalDate.Unix()
		aps.DismissalDate = &d
	}

	bodyBytes, err := json.Marshal(apnsLiveActivityPayload{APS: aps})
	if err != nil {
		return fmt.Errorf("push: marshal APNs live activity payload: %w", err)
	}

	priority := "10"
	if la.Priority == 5 {
		priority = "5"
	}
	topic := c.BundleID + ".push-type.liveactivity"
	return c.postAPNS(ctx, target, topic, "liveactivity", priority, "", bodyBytes)
}

func (c *APNSClient) postAPNS(ctx context.Context, target DeviceTarget, topic, pushType, priority, collapseID string, bodyBytes []byte) error {
	token, err := ValidateDeviceToken(target.Token)
	if err != nil {
		return err
	}
	jwtStr, err := c.providerToken()
	if err != nil {
		return err
	}

	baseURL := c.ProductionURL
	if baseURL == "" {
		baseURL = apnsProductionBaseURL
	}
	if strings.EqualFold(target.Environment, EnvSandbox) {
		baseURL = c.SandboxURL
		if baseURL == "" {
			baseURL = apnsSandboxBaseURL
		}
	}

	endpoint := strings.TrimRight(baseURL, "/") + "/3/device/" + token
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(bodyBytes))
	if err != nil {
		return fmt.Errorf("push: build APNs request: %w", err)
	}
	req.Header.Set("authorization", "bearer "+jwtStr)
	req.Header.Set("apns-topic", topic)
	req.Header.Set("apns-push-type", pushType)
	req.Header.Set("apns-priority", priority)
	req.Header.Set("content-type", "application/json")
	if collapseID != "" {
		req.Header.Set("apns-collapse-id", collapseID)
	}

	client := c.HTTPClient
	if client == nil {
		client = http.DefaultClient
	}
	resp, err := client.Do(req)
	if err != nil {
		return fmt.Errorf("push: APNs request failed: %w", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode == http.StatusOK {
		return nil
	}

	raw, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
	var errBody apnsErrorBody
	_ = json.Unmarshal(raw, &errBody)
	reason := strings.TrimSpace(errBody.Reason)

	if resp.StatusCode == http.StatusGone ||
		(resp.StatusCode == http.StatusBadRequest && (reason == "BadDeviceToken" || reason == "Unregistered")) {
		return fmt.Errorf("%w (%s)", ErrUnregistered, reason)
	}
	if reason == "" {
		reason = strings.TrimSpace(string(raw))
	}
	return fmt.Errorf("push: APNs HTTP %d: %s", resp.StatusCode, reason)
}

func (c *APNSClient) now() time.Time {
	if c.Now != nil {
		return c.Now()
	}
	return time.Now().UTC()
}

func (c *APNSClient) providerToken() (string, error) {
	if c.PrivateKey == nil {
		return "", errors.New("push: APNs private key is nil")
	}
	now := c.now()

	c.mu.Lock()
	defer c.mu.Unlock()
	if c.cachedJWT != "" && now.Sub(c.jwtIssued) < apnsJWTTTL {
		return c.cachedJWT, nil
	}

	tok, err := signES256JWT(c.KeyID, c.TeamID, now, c.PrivateKey)
	if err != nil {
		return "", err
	}
	c.cachedJWT = tok
	c.jwtIssued = now
	return tok, nil
}

// signES256JWT builds an RFC 7515 ES256 JWT (64-byte raw R||S signature) for APNs.
func signES256JWT(keyID, teamID string, issuedAt time.Time, key *ecdsa.PrivateKey) (string, error) {
	headerJSON, err := json.Marshal(struct {
		Alg string `json:"alg"`
		Kid string `json:"kid"`
	}{Alg: "ES256", Kid: keyID})
	if err != nil {
		return "", err
	}
	claimsJSON, err := json.Marshal(struct {
		Iss string `json:"iss"`
		Iat int64  `json:"iat"`
	}{Iss: teamID, Iat: issuedAt.Unix()})
	if err != nil {
		return "", err
	}

	enc := base64.RawURLEncoding
	signingInput := enc.EncodeToString(headerJSON) + "." + enc.EncodeToString(claimsJSON)
	digest := sha256.Sum256([]byte(signingInput))

	r, s, err := ecdsa.Sign(rand.Reader, key, digest[:])
	if err != nil {
		return "", fmt.Errorf("push: sign ES256 JWT: %w", err)
	}

	sig := make([]byte, 64)
	rBytes := r.Bytes()
	sBytes := s.Bytes()
	copy(sig[32-len(rBytes):32], rBytes)
	copy(sig[64-len(sBytes):64], sBytes)

	return signingInput + "." + enc.EncodeToString(sig), nil
}

func clipASCII(s string, max int) string {
	s = strings.TrimSpace(s)
	if len(s) <= max {
		return s
	}
	return s[:max]
}
