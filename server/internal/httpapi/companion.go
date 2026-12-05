package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"path"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/push"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// CompanionPairPath is the unauthenticated one-time pairing redemption endpoint.
const CompanionPairPath = "/api/v1/companion/pair"

// CompanionRuntimeInfo describes the active companion TLS listener (if enabled).
type CompanionRuntimeInfo struct {
	Enabled           bool
	Port              int
	CertFingerprint   string
	DiscoverNetworkFn func(context.Context) companion.NetworkInfo
}

type companionDeviceOut struct {
	ID                     uuid.UUID `json:"id"`
	Name                   string    `json:"name"`
	Platform               string    `json:"platform"`
	CreatedAt              time.Time `json:"created_at"`
	LastUsedAt             time.Time `json:"last_used_at"`
	APNSRegistered         bool      `json:"apns_registered"`
	APNSEnvironment        string    `json:"apns_environment,omitempty"`
	LiveActivityRegistered bool      `json:"live_activity_registered"`
}

type companionStatusOut struct {
	Enabled            bool                 `json:"enabled"`
	Port               int                  `json:"port"`
	HostName           string               `json:"host_name"`
	BonjourService     string               `json:"bonjour_service"`
	CertFingerprint    string               `json:"cert_fingerprint"`
	LANAddresses       []string             `json:"lan_addresses"`
	TailscaleAddresses []string             `json:"tailscale_addresses"`
	TailscaleDNS       string               `json:"tailscale_dns,omitempty"`
	Devices            []companionDeviceOut `json:"devices"`
}

type companionPairingCodeOut struct {
	Code       string                   `json:"code"`
	ExpiresAt  time.Time                `json:"expires_at"`
	PayloadURI string                   `json:"payload_uri"`
	Payload    companion.PairingPayload `json:"payload"`
}

type companionPairIn struct {
	Code       string `json:"code"`
	DeviceName string `json:"device_name"`
	Platform   string `json:"platform"`
}

type companionPairOut struct {
	DeviceID    uuid.UUID `json:"device_id"`
	DeviceName  string    `json:"device_name"`
	DeviceToken string    `json:"device_token"`
	HostName    string    `json:"host_name"`
}

type companionPushTokenIn struct {
	Token       string `json:"token"`
	Environment string `json:"environment"`
}

func (s *Server) PushService() *push.Service {
	if s.Push != nil {
		return s.Push
	}
	s.pushOnce.Do(func() {
		var box *secrets.Box
		if s.Secrets != nil {
			box = s.Secrets.Box
		}
		s.pushSvc = &push.Service{
			Pool: s.Pool,
			Q:    s.Q,
			Box:  box,
			Log:  s.Log,
		}
	})
	return s.pushSvc
}

func (s *Server) companionRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/companion/status", s.handleCompanionStatus)
	mux.HandleFunc("POST /api/v1/companion/pairing-code", s.handleCompanionPairingCode)
	mux.HandleFunc("GET /api/v1/companion/devices", s.handleCompanionListDevices)
	mux.HandleFunc("DELETE /api/v1/companion/devices/{id}", s.handleCompanionRevokeDevice)
	mux.HandleFunc("POST "+CompanionPairPath, s.handleCompanionPair)
	mux.HandleFunc("PUT /api/v1/companion/push-token", s.handleCompanionRegisterPushToken)
	mux.HandleFunc("DELETE /api/v1/companion/push-token", s.handleCompanionClearPushToken)
	mux.HandleFunc("PUT /api/v1/companion/live-activity-start-token", s.handleCompanionRegisterLiveActivityStartToken)
	mux.HandleFunc("DELETE /api/v1/companion/live-activity-start-token", s.handleCompanionClearLiveActivityStartToken)
	mux.HandleFunc("PUT /api/v1/companion/live-activities/{run_id}/token", s.handleCompanionRegisterLiveActivityToken)
	mux.HandleFunc("DELETE /api/v1/companion/live-activities/{run_id}/token", s.handleCompanionClearLiveActivityToken)
	mux.HandleFunc("GET /api/v1/companion/apns", s.handleCompanionGetAPNS)
	mux.HandleFunc("PUT /api/v1/companion/apns", s.handleCompanionSaveAPNS)
	mux.HandleFunc("DELETE /api/v1/companion/apns", s.handleCompanionDeleteAPNS)
	mux.HandleFunc("POST /api/v1/companion/apns/test", s.handleCompanionTestAPNS)
}

func (s *Server) companionNetworkInfo(ctx context.Context) companion.NetworkInfo {
	if s.Companion != nil && s.Companion.DiscoverNetworkFn != nil {
		return s.Companion.DiscoverNetworkFn(ctx)
	}
	return companion.DiscoverNetwork(ctx)
}

func mapCompanionDevices(rows []store.CompanionDevice) []companionDeviceOut {
	out := make([]companionDeviceOut, 0, len(rows))
	for _, r := range rows {
		env := ""
		if r.ApnsToken != "" || r.LiveActivityStartToken != "" {
			env = r.ApnsEnvironment
		}
		out = append(out, companionDeviceOut{
			ID:                     r.ID,
			Name:                   r.Name,
			Platform:               r.Platform,
			CreatedAt:              r.CreatedAt,
			LastUsedAt:             r.LastUsedAt,
			APNSRegistered:         r.ApnsToken != "",
			APNSEnvironment:        env,
			LiveActivityRegistered: r.LiveActivityStartToken != "",
		})
	}
	return out
}

func (s *Server) handleCompanionStatus(w http.ResponseWriter, r *http.Request) {
	u, ok := auth.UserFrom(r.Context())
	if !ok {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, signInMessage, "")
		return
	}
	rows, err := s.Q.ListActiveCompanionDevices(r.Context(), u.ID)
	if err != nil {
		s.Log.Error("list companion devices", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	netInfo := s.companionNetworkInfo(r.Context())
	out := companionStatusOut{
		HostName:           netInfo.HostName,
		BonjourService:     companion.BonjourServiceType,
		LANAddresses:       netInfo.LANAddresses,
		TailscaleAddresses: netInfo.TailscaleAddresses,
		TailscaleDNS:       netInfo.TailscaleDNS,
		Devices:            mapCompanionDevices(rows),
	}
	if s.Companion != nil && s.Companion.Enabled {
		out.Enabled = true
		out.Port = s.Companion.Port
		out.CertFingerprint = s.Companion.CertFingerprint
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(out)
}

func (s *Server) handleCompanionPairingCode(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to mint pairing codes", "")
		return
	}
	if !s.companionEnabled() {
		writeError(w, http.StatusConflict, api.Conflict, "companion access is disabled; enable it in Settings -> iPhone Companion first", "")
		return
	}
	code, expiresAt, err := companion.NewPairingCode(r.Context(), s.Q)
	if err != nil {
		s.Log.Error("mint companion pairing code", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	netInfo := s.companionNetworkInfo(r.Context())
	tsHosts := make([]string, 0, len(netInfo.TailscaleAddresses)+1)
	if netInfo.TailscaleDNS != "" {
		tsHosts = append(tsHosts, netInfo.TailscaleDNS)
	}
	tsHosts = append(tsHosts, netInfo.TailscaleAddresses...)

	payload := companion.PairingPayload{
		Version:        1,
		Name:           netInfo.HostName,
		Port:           s.Companion.Port,
		CertSHA256:     s.Companion.CertFingerprint,
		Code:           code,
		LANHosts:       netInfo.LANAddresses,
		TailscaleHosts: tsHosts,
		BonjourService: companion.BonjourServiceType,
	}
	uri, err := companion.EncodePairingURI(payload)
	if err != nil {
		s.Log.Error("encode companion pairing uri", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}

	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusCreated)
	_ = json.NewEncoder(w).Encode(companionPairingCodeOut{
		Code:       code,
		ExpiresAt:  expiresAt,
		PayloadURI: uri,
		Payload:    payload,
	})
}

func (s *Server) handleCompanionListDevices(w http.ResponseWriter, r *http.Request) {
	u, ok := auth.UserFrom(r.Context())
	if !ok {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, signInMessage, "")
		return
	}
	rows, err := s.Q.ListActiveCompanionDevices(r.Context(), u.ID)
	if err != nil {
		s.Log.Error("list companion devices", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{"devices": mapCompanionDevices(rows)})
}

func (s *Server) handleCompanionRevokeDevice(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to revoke devices", "")
		return
	}
	u, ok := auth.UserFrom(r.Context())
	if !ok {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, signInMessage, "")
		return
	}
	id, err := uuid.Parse(r.PathValue("id"))
	if err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid device id", "id")
		return
	}
	if _, err := s.Q.RevokeCompanionDevice(r.Context(), store.RevokeCompanionDeviceParams{
		ID:     id,
		UserID: u.ID,
	}); errors.Is(err, pgx.ErrNoRows) {
		writeError(w, http.StatusNotFound, api.NotFound, "device not found", "")
		return
	} else if err != nil {
		s.Log.Error("revoke companion device", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	_ = s.Q.DeleteCompanionLiveActivityTokensForDevice(r.Context(), id)
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleCompanionPair(w http.ResponseWriter, r *http.Request) {
	if crossOriginWrite(r) {
		writeError(w, http.StatusForbidden, api.Forbidden, "cross-origin writes are refused", "")
		return
	}
	if !s.companionEnabled() {
		writeError(w, http.StatusConflict, api.Conflict, "companion access is disabled; enable it in Settings -> iPhone Companion first", "")
		return
	}
	u, ok := auth.UserFrom(r.Context())
	if !ok {
		writeError(w, http.StatusServiceUnavailable, api.NoUser, "no workspace user yet", "")
		return
	}
	var in companionPairIn
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 16*1024)).Decode(&in); err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
		return
	}
	dev, token, err := companion.RedeemPairingCode(r.Context(), s.Q, u.ID, in.Code, in.DeviceName, in.Platform)
	if errors.Is(err, companion.ErrBadPairingCode) {
		writeError(w, http.StatusUnauthorized, api.Unauthenticated, "invalid or expired pairing code", "")
		return
	}
	if err != nil {
		s.Log.Error("redeem companion pairing code", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	netInfo := s.companionNetworkInfo(r.Context())
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusCreated)
	_ = json.NewEncoder(w).Encode(companionPairOut{
		DeviceID:    dev.ID,
		DeviceName:  dev.Name,
		DeviceToken: token,
		HostName:    netInfo.HostName,
	})
}

type companionAuthCtxKey struct{}
type companionDeviceIDCtxKey struct{}

// withCompanionAuth marks ctx as authenticated via a paired mobile companion
// device bearer token (vcd_...) and attaches the authenticated device's ID.
func withCompanionAuth(ctx context.Context, deviceID uuid.UUID) context.Context {
	ctx = context.WithValue(ctx, companionAuthCtxKey{}, true)
	return context.WithValue(ctx, companionDeviceIDCtxKey{}, deviceID)
}

// isCompanionAuth reports whether the request was authenticated via a paired
// companion device bearer token.
func isCompanionAuth(ctx context.Context) bool {
	v, _ := ctx.Value(companionAuthCtxKey{}).(bool)
	return v
}

// companionDeviceID returns the paired device's ID when authenticated via a
// companion bearer token.
func companionDeviceID(ctx context.Context) (uuid.UUID, bool) {
	id, ok := ctx.Value(companionDeviceIDCtxKey{}).(uuid.UUID)
	return id, ok && id != uuid.Nil
}

func (s *Server) handleCompanionRegisterPushToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "push tokens can only be registered by a paired companion device", "")
		return
	}
	var in companionPushTokenIn
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8*1024)).Decode(&in); err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
		return
	}
	dev, err := s.PushService().RegisterDeviceToken(r.Context(), devID, in.Token, in.Environment)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{
		"device_id":   dev.ID,
		"registered":  dev.ApnsToken != "",
		"environment": dev.ApnsEnvironment,
	})
}

func (s *Server) handleCompanionClearPushToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "push tokens can only be cleared by a paired companion device", "")
		return
	}
	if err := s.PushService().ClearDeviceToken(r.Context(), devID); err != nil {
		s.Log.Error("clear companion push token", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleCompanionRegisterLiveActivityStartToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "live activity tokens can only be registered by a paired companion device", "")
		return
	}
	var in companionPushTokenIn
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8*1024)).Decode(&in); err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
		return
	}
	dev, err := s.PushService().RegisterLiveActivityStartToken(r.Context(), devID, in.Token, in.Environment)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{
		"device_id":   dev.ID,
		"registered":  dev.LiveActivityStartToken != "",
		"environment": dev.ApnsEnvironment,
	})
}

func (s *Server) handleCompanionClearLiveActivityStartToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "live activity tokens can only be cleared by a paired companion device", "")
		return
	}
	if err := s.PushService().ClearLiveActivityStartToken(r.Context(), devID); err != nil {
		s.Log.Error("clear companion live activity start token", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleCompanionRegisterLiveActivityToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "live activity tokens can only be registered by a paired companion device", "")
		return
	}
	runID, err := uuid.Parse(r.PathValue("run_id"))
	if err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid run_id", "run_id")
		return
	}
	var in struct {
		Token string `json:"token"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8*1024)).Decode(&in); err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
		return
	}
	row, err := s.PushService().RegisterLiveActivityToken(r.Context(), devID, runID, in.Token)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{
		"device_id":  row.DeviceID,
		"run_id":     row.RunID,
		"registered": row.PushToken != "",
	})
}

func (s *Server) handleCompanionClearLiveActivityToken(w http.ResponseWriter, r *http.Request) {
	devID, ok := companionDeviceID(r.Context())
	if !ok {
		writeError(w, http.StatusForbidden, api.Forbidden, "live activity tokens can only be cleared by a paired companion device", "")
		return
	}
	runID, err := uuid.Parse(r.PathValue("run_id"))
	if err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid run_id", "run_id")
		return
	}
	if err := s.PushService().ClearLiveActivityToken(r.Context(), devID, runID); err != nil {
		s.Log.Error("clear companion live activity token", "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleCompanionGetAPNS(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to read APNs configuration", "")
		return
	}
	u, _, ws := me(r.Context())
	view, err := s.PushService().GetConfig(r.Context(), ws, u.ID)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(view)
}

func (s *Server) handleCompanionSaveAPNS(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to configure APNs", "")
		return
	}
	u, _, ws := me(r.Context())
	var in push.ConfigInput
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 32*1024)).Decode(&in); err != nil {
		writeError(w, http.StatusBadRequest, api.Invalid, "invalid JSON body", "")
		return
	}
	view, err := s.PushService().SaveConfig(r.Context(), ws, u.ID, in)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(view)
}

func (s *Server) handleCompanionDeleteAPNS(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to delete APNs configuration", "")
		return
	}
	_, _, ws := me(r.Context())
	if err := s.PushService().DeleteConfig(r.Context(), ws); err != nil {
		s.writePushError(w, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleCompanionTestAPNS(w http.ResponseWriter, r *http.Request) {
	if isCompanionAuth(r.Context()) {
		writeError(w, http.StatusForbidden, api.Forbidden, "companion devices are not permitted to trigger test pushes", "")
		return
	}
	u, _, ws := me(r.Context())
	results, err := s.PushService().SendTest(r.Context(), ws, u.ID)
	if err != nil {
		s.writePushError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{"results": results})
}

func (s *Server) writePushError(w http.ResponseWriter, err error) {
	var ve *apperr.ValidationError
	if errors.As(err, &ve) {
		writeError(w, http.StatusUnprocessableEntity, api.Invalid, ve.Msg, ve.Field)
		return
	}
	var ce *apperr.ConflictError
	if errors.As(err, &ce) {
		writeError(w, http.StatusConflict, api.Conflict, ce.Msg, ce.Field)
		return
	}
	if errors.Is(err, apperr.ErrNotFound) {
		writeError(w, http.StatusNotFound, api.NotFound, "not found", "")
		return
	}
	if errors.Is(err, push.ErrNotConfigured) {
		writeError(w, http.StatusConflict, api.Conflict, "APNs is not configured; upload your .p8 Auth Key first", "")
		return
	}
	if errors.Is(err, push.ErrDisabled) {
		writeError(w, http.StatusConflict, api.Conflict, "APNs push delivery is disabled", "")
		return
	}
	s.Log.Error("companion push error", "err", err)
	writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
}

func (s *Server) companionEnabled() bool {
	return s.Companion != nil && s.Companion.Enabled
}

func companionBearerToken(r *http.Request) string {
	h := strings.TrimSpace(r.Header.Get("Authorization"))
	if len(h) > 7 && strings.EqualFold(h[:7], "Bearer ") {
		tok := strings.TrimSpace(h[7:])
		if strings.HasPrefix(tok, companion.DeviceTokenPrefix) {
			return tok
		}
	}
	return ""
}

// companionBlockedPrefixes are high-privilege, exfiltration, credential, or
// desktop-only administrative surfaces that paired mobile companion tokens
// must never access (requiring an owner desktop/browser session instead).
var companionBlockedPrefixes = []string{
	// Whole-instance backup/export and backup encryption key management.
	"/api/v1/instance",
	// Bulk data export/import.
	"/api/v1/wiki/export",
	"/api/v1/wiki/import",
	"/api/v1/memories/export",
	"/api/v1/memories/import",
	// Secrets, user API secrets, secret approvals (Touch ID-gated on macOS),
	// mail account credentials, and MCP connector registration/OAuth.
	"/api/v1/secrets",
	"/api/v1/api-secrets",
	"/api/v1/api-secret-approvals",
	"/api/v1/api-secret-proposals",
	"/api/v1/user-secrets",
	"/api/v1/mail/account",
	"/api/v1/connectors",
	"/api/v1/connector-approvals",
	"/api/v1/connector-proposals",
	// Companion device pairing/revocation, APNs credentials, owner auth/sign-in, extension tokens.
	"/api/v1/companion/pairing-code",
	"/api/v1/companion/devices",
	"/api/v1/companion/apns",
	"/api/v1/sign-in",
	"/api/v1/sign-ins",
	"/api/v1/auth",
	"/api/v1/browser-extension-token",
	// Desktop/host runner, dev workspace, push policies, local-only privacy
	// locks, host folder syncs/imports, automations, custom apps, and host browser.
	"/api/v1/runner",
	"/api/v1/vm-deps",
	"/api/v1/vm-dependency-requests",
	"/api/v1/dev-workspace",
	"/api/v1/repository-push-policies",
	"/api/v1/knowledge/folder-syncs",
	"/api/v1/knowledge/imports",
	"/api/v1/local-models",
	"/api/v1/automations/triggers",
	"/api/v1/custom-apps",
	"/api/v1/http",
	"/api/v1/browser-copilot",
	"/api/v1/db-studio",
}

func hasPathPrefix(cleanPath, prefix string) bool {
	return cleanPath == prefix || strings.HasPrefix(cleanPath, prefix+"/")
}

// companionRouteBlocked reports whether a request authenticated via a mobile
// companion bearer token must be refused with 403 Forbidden.
func companionRouteBlocked(_ string, rawPath string) bool {
	p := strings.ToLower(path.Clean("/" + rawPath))
	for _, prefix := range companionBlockedPrefixes {
		if hasPathPrefix(p, prefix) {
			return true
		}
	}
	// Block nested sensitive sub-resources:
	// - Agent MCP bearer token management: /api/v1/agents/{handle}/tokens...
	if hasPathPrefix(p, "/api/v1/agents") && (strings.HasSuffix(p, "/tokens") || strings.Contains(p, "/tokens/")) {
		return true
	}
	// - Media provider API key mutations: /api/v1/media/providers/{id}/secret
	if hasPathPrefix(p, "/api/v1/media/providers") && (strings.HasSuffix(p, "/secret") || strings.Contains(p, "/secret/")) {
		return true
	}
	// - Chat-scoped API secret & connector management/approvals: /api/v1/chats/{id}/{api-secret*,connector-*}
	if hasPathPrefix(p, "/api/v1/chats") && (strings.Contains(p, "/api-secrets") || strings.Contains(p, "/api-secret-approvals") || strings.Contains(p, "/api-secret-proposals") || strings.Contains(p, "/connector-approvals") || strings.Contains(p, "/connector-proposals")) {
		return true
	}
	// - Local-only privacy lock toggles: /api/v1/{spaces,personas,chats}/{id}/local-only
	if strings.HasSuffix(p, "/local-only") {
		return true
	}
	return false
}
