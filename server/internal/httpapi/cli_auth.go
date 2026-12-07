package httpapi

import (
	"crypto/rand"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"html"
	"net/http"
	"net/url"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/companion"
)

const (
	// CLIAuthStartPath initiates a single browser-link CLI/TUI login session.
	CLIAuthStartPath = "/api/v1/cli-auth/start"
	// CLIAuthPollPrefix is polled by the CLI/TUI until the browser approves or denies.
	CLIAuthPollPrefix = "/api/v1/cli-auth/poll/"
	// CLIAuthVerifyPrefix is the browser-facing one-click confirmation page.
	CLIAuthVerifyPrefix = "/auth/cli/"

	cliAuthPollTokenHeader = "X-Vesper-Poll-Token"
	cliAuthSessionTTL      = 5 * time.Minute
	cliAuthMaxPending      = 64
)

type cliAuthStatus string

const (
	cliAuthPending  cliAuthStatus = "pending"
	cliAuthApproved cliAuthStatus = "approved"
	cliAuthDenied   cliAuthStatus = "denied"
	cliAuthExpired  cliAuthStatus = "expired"
)

type cliAuthSession struct {
	ID          string
	Code        string
	PollToken   string
	CSRFToken   string
	DeviceName  string
	Platform    string
	Status      cliAuthStatus
	ExpiresAt   time.Time
	DeviceID    uuid.UUID
	DeviceToken string
	HostName    string
	Consumed    bool
}

type cliAuthStore struct {
	mu      sync.Mutex
	byID    map[string]*cliAuthSession
	byCode  map[string]*cliAuthSession
	nowFunc func() time.Time
}

func newCLIAuthStore() *cliAuthStore {
	return &cliAuthStore{
		byID:    make(map[string]*cliAuthSession),
		byCode:  make(map[string]*cliAuthSession),
		nowFunc: time.Now,
	}
}

func (s *Server) cliAuthSessions() *cliAuthStore {
	s.cliAuthOnce.Do(func() {
		s.cliAuth = newCLIAuthStore()
	})
	return s.cliAuth
}

func (st *cliAuthStore) now() time.Time {
	if st.nowFunc != nil {
		return st.nowFunc()
	}
	return time.Now()
}

func (st *cliAuthStore) pruneLocked(now time.Time) {
	for id, sess := range st.byID {
		if now.After(sess.ExpiresAt) || sess.Consumed {
			delete(st.byID, id)
			delete(st.byCode, sess.Code)
		}
	}
}

func randomURLToken(nBytes int) (string, error) {
	b := make([]byte, nBytes)
	if _, err := rand.Read(b); err != nil {
		return "", err
	}
	return base64.RawURLEncoding.EncodeToString(b), nil
}

type cliAuthStartIn struct {
	DeviceName string `json:"device_name"`
	Platform   string `json:"platform"`
}

type cliAuthStartOut struct {
	SessionID string    `json:"session_id"`
	PollToken string    `json:"poll_token"`
	Code      string    `json:"code"`
	VerifyURL string    `json:"verify_url"`
	ExpiresAt time.Time `json:"expires_at"`
}

type cliAuthPollOut struct {
	Status      cliAuthStatus `json:"status"`
	DeviceID    *uuid.UUID    `json:"device_id,omitempty"`
	DeviceName  string        `json:"device_name,omitempty"`
	DeviceToken string        `json:"device_token,omitempty"`
	HostName    string        `json:"host_name,omitempty"`
}

func (s *Server) cliAuthRoutes(mux *http.ServeMux) {
	mux.HandleFunc("POST "+CLIAuthStartPath, s.handleCLIAuthStart)
	mux.HandleFunc("GET "+CLIAuthPollPrefix+"{id}", s.handleCLIAuthPoll)
	mux.HandleFunc("GET "+CLIAuthVerifyPrefix+"{code}", s.handleCLIAuthVerifyPage)
	mux.HandleFunc("POST "+CLIAuthVerifyPrefix+"{code}/approve", s.handleCLIAuthApprove)
	mux.HandleFunc("POST "+CLIAuthVerifyPrefix+"{code}/deny", s.handleCLIAuthDeny)
}

func (s *Server) handleCLIAuthStart(w http.ResponseWriter, r *http.Request) {
	if crossOriginWrite(r) {
		writeError(w, http.StatusForbidden, api.Forbidden, "cross-origin writes are refused", "")
		return
	}
	var in cliAuthStartIn
	if r.Body != nil {
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8*1024)).Decode(&in); err != nil && !errors.Is(err, http.ErrBodyReadAfterClose) && err.Error() != "EOF" {
			writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
			return
		}
	}
	deviceName := strings.TrimSpace(in.DeviceName)
	if deviceName == "" {
		deviceName = "vesper-tui"
	}
	if len(deviceName) > 80 {
		deviceName = deviceName[:80]
	}
	platform := strings.ToLower(strings.TrimSpace(in.Platform))
	if platform != "cli" && platform != "tui" {
		platform = "tui"
	}

	sessionID, err := randomURLToken(18)
	if err != nil {
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	pollToken, err := randomURLToken(24)
	if err != nil {
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	code, err := randomURLToken(12)
	if err != nil {
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	csrfToken, err := randomURLToken(18)
	if err != nil {
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}

	st := s.cliAuthSessions()
	st.mu.Lock()
	now := st.now()
	st.pruneLocked(now)
	if len(st.byID) >= cliAuthMaxPending {
		st.mu.Unlock()
		writeError(w, http.StatusTooManyRequests, api.Conflict, "too many pending CLI sign-in requests; try again shortly", "")
		return
	}
	expiresAt := now.Add(cliAuthSessionTTL)
	sess := &cliAuthSession{
		ID:         sessionID,
		Code:       code,
		PollToken:  pollToken,
		CSRFToken:  csrfToken,
		DeviceName: deviceName,
		Platform:   platform,
		Status:     cliAuthPending,
		ExpiresAt:  expiresAt,
	}
	st.byID[sessionID] = sess
	st.byCode[code] = sess
	st.mu.Unlock()

	verifyURL := cliAuthVerifyURL(r, code)
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusCreated)
	_ = json.NewEncoder(w).Encode(cliAuthStartOut{
		SessionID: sessionID,
		PollToken: pollToken,
		Code:      code,
		VerifyURL: verifyURL,
		ExpiresAt: expiresAt,
	})
}

func cliAuthVerifyURL(r *http.Request, code string) string {
	scheme := "http"
	if r.TLS != nil || strings.EqualFold(r.Header.Get("X-Forwarded-Proto"), "https") {
		scheme = "https"
	}
	host := r.Host
	if host == "" {
		host = "localhost:8000"
	}
	return fmt.Sprintf("%s://%s%s%s", scheme, host, CLIAuthVerifyPrefix, url.PathEscape(code))
}

func (s *Server) handleCLIAuthPoll(w http.ResponseWriter, r *http.Request) {
	id := strings.TrimSpace(r.PathValue("id"))
	pollToken := strings.TrimSpace(r.Header.Get(cliAuthPollTokenHeader))
	if id == "" || pollToken == "" {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, "missing poll token", "")
		return
	}

	st := s.cliAuthSessions()
	st.mu.Lock()
	defer st.mu.Unlock()
	now := st.now()
	st.pruneLocked(now)

	sess, ok := st.byID[id]
	if !ok {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(cliAuthPollOut{Status: cliAuthExpired})
		return
	}
	if subtle.ConstantTimeCompare([]byte(sess.PollToken), []byte(pollToken)) != 1 {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, "invalid poll token", "")
		return
	}

	out := cliAuthPollOut{Status: sess.Status}
	switch sess.Status {
	case cliAuthApproved:
		devID := sess.DeviceID
		out.DeviceID = &devID
		out.DeviceName = sess.DeviceName
		out.DeviceToken = sess.DeviceToken
		out.HostName = sess.HostName
		// One-time delivery: clear plaintext token and evict session.
		sess.DeviceToken = ""
		sess.Consumed = true
		delete(st.byID, sess.ID)
		delete(st.byCode, sess.Code)
	case cliAuthDenied:
		sess.Consumed = true
		delete(st.byID, sess.ID)
		delete(st.byCode, sess.Code)
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(out)
}

func (s *Server) browserSessionSignedIn(r *http.Request) (bool, error) {
	if s.AnonymousAPI {
		return true, nil
	}
	if c, err := r.Cookie(auth.SessionCookie); err == nil && c.Value != "" {
		return auth.ValidSession(r.Context(), s.Q, c.Value)
	}
	return false, nil
}

func (s *Server) handleCLIAuthVerifyPage(w http.ResponseWriter, r *http.Request) {
	signedIn, err := s.browserSessionSignedIn(r)
	if err != nil {
		s.Log.Error("cli-auth session check", "err", err)
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	if !signedIn {
		http.Redirect(w, r, SignInPage+"?next="+url.QueryEscape(r.URL.RequestURI()), http.StatusSeeOther)
		return
	}

	code := strings.TrimSpace(r.PathValue("code"))
	st := s.cliAuthSessions()
	st.mu.Lock()
	st.pruneLocked(st.now())
	sess, ok := st.byCode[code]
	var deviceName, platform, csrf string
	var status cliAuthStatus
	if ok {
		deviceName = sess.DeviceName
		platform = sess.Platform
		csrf = sess.CSRFToken
		status = sess.Status
	}
	st.mu.Unlock()

	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	if !ok || status != cliAuthPending {
		w.WriteHeader(http.StatusNotFound)
		_, _ = fmt.Fprint(w, cliAuthHTML("Sign-in link expired", "This Vesper CLI sign-in link has expired or was already used. Start a new login from your terminal."))
		return
	}

	escapedCode := url.PathEscape(code)
	body := fmt.Sprintf(
		`<p>Approve terminal sign-in for <strong>%s</strong> (<code>%s</code>)?</p>
<form method="POST" action="%s%s/approve" style="display:inline-block;margin-right:12px;">
  <input type="hidden" name="csrf" value="%s" />
  <button type="submit" style="padding:8px 18px;font-weight:600;cursor:pointer;">Approve</button>
</form>
<form method="POST" action="%s%s/deny" style="display:inline-block;">
  <input type="hidden" name="csrf" value="%s" />
  <button type="submit" style="padding:8px 18px;cursor:pointer;">Deny</button>
</form>`,
		html.EscapeString(deviceName),
		html.EscapeString(platform),
		CLIAuthVerifyPrefix, escapedCode, html.EscapeString(csrf),
		CLIAuthVerifyPrefix, escapedCode, html.EscapeString(csrf),
	)
	_, _ = fmt.Fprint(w, cliAuthHTML("Approve Vesper CLI sign-in", body))
}

func (s *Server) handleCLIAuthApprove(w http.ResponseWriter, r *http.Request) {
	s.handleCLIAuthDecision(w, r, true)
}

func (s *Server) handleCLIAuthDeny(w http.ResponseWriter, r *http.Request) {
	s.handleCLIAuthDecision(w, r, false)
}

func (s *Server) handleCLIAuthDecision(w http.ResponseWriter, r *http.Request, approve bool) {
	if crossOriginWrite(r) {
		http.Error(w, "cross-origin writes are refused", http.StatusForbidden)
		return
	}
	signedIn, err := s.browserSessionSignedIn(r)
	if err != nil {
		s.Log.Error("cli-auth session check", "err", err)
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	if !signedIn {
		http.Error(w, signInMessage, http.StatusUnauthorized)
		return
	}
	if err := r.ParseForm(); err != nil {
		http.Error(w, "invalid form", http.StatusBadRequest)
		return
	}
	code := strings.TrimSpace(r.PathValue("code"))
	csrf := strings.TrimSpace(r.FormValue("csrf"))

	st := s.cliAuthSessions()
	st.mu.Lock()
	st.pruneLocked(st.now())
	sess, ok := st.byCode[code]
	if !ok || sess.Status != cliAuthPending {
		st.mu.Unlock()
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.WriteHeader(http.StatusNotFound)
		_, _ = fmt.Fprint(w, cliAuthHTML("Sign-in link expired", "This Vesper CLI sign-in link has expired or was already used."))
		return
	}
	if subtle.ConstantTimeCompare([]byte(sess.CSRFToken), []byte(csrf)) != 1 {
		st.mu.Unlock()
		http.Error(w, "invalid confirmation token", http.StatusForbidden)
		return
	}
	if !approve {
		sess.Status = cliAuthDenied
		st.mu.Unlock()
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_, _ = fmt.Fprint(w, cliAuthHTML("Sign-in denied", "The terminal sign-in request was denied. You can close this tab."))
		return
	}
	deviceName := sess.DeviceName
	platform := sess.Platform
	st.mu.Unlock()

	u, err := s.Q.GetLocalUser(r.Context())
	if errors.Is(err, pgx.ErrNoRows) {
		http.Error(w, "no workspace user yet", http.StatusServiceUnavailable)
		return
	}
	if err != nil {
		s.Log.Error("cli-auth local user lookup", "err", err)
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}

	dev, token, err := companion.MintDeviceToken(r.Context(), s.Q, u.ID, deviceName, platform)
	if err != nil {
		s.Log.Error("cli-auth mint device token", "err", err)
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	hostName, _ := os.Hostname()

	st.mu.Lock()
	if cur, exists := st.byCode[code]; exists && cur.Status == cliAuthPending {
		cur.Status = cliAuthApproved
		cur.DeviceID = dev.ID
		cur.DeviceToken = token
		cur.HostName = hostName
	}
	st.mu.Unlock()

	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	_, _ = fmt.Fprint(w, cliAuthHTML("Approved", fmt.Sprintf("Signed in <strong>%s</strong>. You can close this tab and return to your terminal.", html.EscapeString(deviceName))))
}

func cliAuthHTML(title, body string) string {
	return fmt.Sprintf(`<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>%s — Vesper</title>
<style>body{font-family:system-ui,-apple-system,sans-serif;max-width:460px;margin:12vh auto;padding:0 20px;line-height:1.5;}</style>
</head>
<body><h1>%s</h1>%s</body>
</html>`, html.EscapeString(title), html.EscapeString(title), body)
}
