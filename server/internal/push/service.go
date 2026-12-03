package push

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"regexp"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const apnsSecretScope = "apns_p8"

var appleID10Pattern = regexp.MustCompile(`^[A-Z0-9]{10}$`)

// Service manages encrypted APNs .p8 credentials, device push-token registrations,
// and alert delivery through a pluggable Notifier.
type Service struct {
	Pool *pgxpool.Pool
	Q    *store.Queries
	Box  *secrets.Box
	Log  *slog.Logger

	// NotifierOverride replaces the live APNSClient in tests (or with an alternate transport).
	NotifierOverride Notifier
}

// ConfigView is the safe, non-secret APNs configuration returned by the API.
type ConfigView struct {
	Configured         bool       `json:"configured"`
	Enabled            bool       `json:"enabled"`
	TeamID             string     `json:"team_id,omitempty"`
	KeyID              string     `json:"key_id,omitempty"`
	BundleID           string     `json:"bundle_id"`
	DefaultEnvironment string     `json:"default_environment"`
	UpdatedAt          *time.Time `json:"updated_at,omitempty"`
	RegisteredDevices  int        `json:"registered_devices"`
}

// ConfigInput is the write payload for configuring direct APNs delivery.
type ConfigInput struct {
	TeamID             string `json:"team_id"`
	KeyID              string `json:"key_id"`
	BundleID           string `json:"bundle_id"`
	DefaultEnvironment string `json:"default_environment"`
	Enabled            *bool  `json:"enabled"`
	PrivateKeyP8       string `json:"private_key_p8,omitempty"`
}

// DeliveryResult reports the outcome of sending a push notification to one device.
type DeliveryResult struct {
	DeviceID    uuid.UUID `json:"device_id"`
	DeviceName  string    `json:"device_name"`
	Environment string    `json:"environment"`
	Sent        bool      `json:"sent"`
	Error       string    `json:"error,omitempty"`
}

type storedAPNSConfig struct {
	TeamID             string
	KeyID              string
	BundleID           string
	DefaultEnvironment string
	Enabled            bool
	Nonce              []byte
	Ciphertext         []byte
	UpdatedAt          time.Time
}

func (s *Service) log() *slog.Logger {
	if s.Log != nil {
		return s.Log
	}
	return slog.Default()
}

func (s *Service) queries() *store.Queries {
	if s.Q != nil {
		return s.Q
	}
	return store.New(s.Pool)
}

func (s *Service) loadRawConfig(ctx context.Context, workspaceID uuid.UUID) (*storedAPNSConfig, error) {
	var cfg storedAPNSConfig
	err := s.Pool.QueryRow(ctx, `
		SELECT team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at
		FROM apns_configs
		WHERE workspace_id = $1
	`, workspaceID).Scan(
		&cfg.TeamID, &cfg.KeyID, &cfg.BundleID, &cfg.DefaultEnvironment,
		&cfg.Enabled, &cfg.Nonce, &cfg.Ciphertext, &cfg.UpdatedAt,
	)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return &cfg, nil
}

// GetConfig returns the workspace's APNs setup status without exposing the .p8 key.
func (s *Service) GetConfig(ctx context.Context, workspaceID, userID uuid.UUID) (ConfigView, error) {
	devices, err := s.queries().ListPushableCompanionDevices(ctx, userID)
	if err != nil {
		return ConfigView{}, err
	}
	view := ConfigView{
		BundleID:           DefaultBundleID,
		DefaultEnvironment: EnvProduction,
		RegisteredDevices:  len(devices),
	}
	raw, err := s.loadRawConfig(ctx, workspaceID)
	if err != nil {
		return ConfigView{}, err
	}
	if raw == nil {
		return view, nil
	}
	updated := raw.UpdatedAt
	view.Configured = true
	view.Enabled = raw.Enabled
	view.TeamID = raw.TeamID
	view.KeyID = raw.KeyID
	view.BundleID = raw.BundleID
	view.DefaultEnvironment = raw.DefaultEnvironment
	view.UpdatedAt = &updated
	return view, nil
}

// SaveConfig validates and stores the workspace's APNs .p8 Auth Key encrypted with SECRETS_KEY.
func (s *Service) SaveConfig(ctx context.Context, workspaceID, userID uuid.UUID, in ConfigInput) (ConfigView, error) {
	if s.Box == nil {
		return ConfigView{}, apperr.Conflict("SECRETS_KEY is not configured; cannot encrypt APNs private key")
	}

	teamID := strings.ToUpper(strings.TrimSpace(in.TeamID))
	if !appleID10Pattern.MatchString(teamID) {
		return ConfigView{}, apperr.Invalid("team_id", "team_id must be a 10-character Apple Team ID")
	}
	keyID := strings.ToUpper(strings.TrimSpace(in.KeyID))
	if !appleID10Pattern.MatchString(keyID) {
		return ConfigView{}, apperr.Invalid("key_id", "key_id must be a 10-character APNs Key ID")
	}
	bundleID := strings.TrimSpace(in.BundleID)
	if bundleID == "" {
		bundleID = DefaultBundleID
	}
	if len(bundleID) > 200 || strings.ContainsAny(bundleID, " \t\r\n") {
		return ConfigView{}, apperr.Invalid("bundle_id", "invalid bundle_id")
	}
	defaultEnv, err := ValidateEnvironment(in.DefaultEnvironment)
	if err != nil {
		return ConfigView{}, apperr.Invalid("default_environment", "%s", err.Error())
	}
	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}

	existing, err := s.loadRawConfig(ctx, workspaceID)
	if err != nil {
		return ConfigView{}, err
	}

	var nonce, ciphertext []byte
	if strings.TrimSpace(in.PrivateKeyP8) != "" {
		if _, err := ParseP8PrivateKey(in.PrivateKeyP8); err != nil {
			return ConfigView{}, apperr.Invalid("private_key_p8", "%s", err.Error())
		}
		nonce, ciphertext, err = s.Box.Seal(workspaceID, apnsSecretScope, []byte(strings.TrimSpace(in.PrivateKeyP8)))
		if err != nil {
			return ConfigView{}, fmt.Errorf("push: seal APNs key: %w", err)
		}
	} else if existing != nil {
		nonce, ciphertext = existing.Nonce, existing.Ciphertext
	} else {
		return ConfigView{}, apperr.Invalid("private_key_p8", "private_key_p8 is required when configuring APNs")
	}

	if _, err := s.Pool.Exec(ctx, `
		INSERT INTO apns_configs (workspace_id, team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
		ON CONFLICT (workspace_id) DO UPDATE SET
			team_id = EXCLUDED.team_id,
			key_id = EXCLUDED.key_id,
			bundle_id = EXCLUDED.bundle_id,
			default_environment = EXCLUDED.default_environment,
			enabled = EXCLUDED.enabled,
			nonce = EXCLUDED.nonce,
			ciphertext = EXCLUDED.ciphertext,
			updated_at = now()
	`, workspaceID, teamID, keyID, bundleID, defaultEnv, enabled, nonce, ciphertext); err != nil {
		return ConfigView{}, err
	}

	return s.GetConfig(ctx, workspaceID, userID)
}

// DeleteConfig removes the workspace's stored APNs configuration and .p8 key.
func (s *Service) DeleteConfig(ctx context.Context, workspaceID uuid.UUID) error {
	_, err := s.Pool.Exec(ctx, `DELETE FROM apns_configs WHERE workspace_id = $1`, workspaceID)
	return err
}

// RegisterDeviceToken stores a validated APNs device token on an active companion device.
func (s *Service) RegisterDeviceToken(ctx context.Context, deviceID uuid.UUID, rawToken, rawEnv string) (store.CompanionDevice, error) {
	token, err := ValidateDeviceToken(rawToken)
	if err != nil {
		return store.CompanionDevice{}, apperr.Invalid("token", "%s", err.Error())
	}
	env, err := ValidateEnvironment(rawEnv)
	if err != nil {
		return store.CompanionDevice{}, apperr.Invalid("environment", "%s", err.Error())
	}
	dev, err := s.queries().UpdateCompanionDevicePushToken(ctx, store.UpdateCompanionDevicePushTokenParams{
		ID:              deviceID,
		ApnsToken:       token,
		ApnsEnvironment: env,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return store.CompanionDevice{}, apperr.ErrNotFound
	}
	return dev, err
}

// ClearDeviceToken removes the APNs token from a companion device.
func (s *Service) ClearDeviceToken(ctx context.Context, deviceID uuid.UUID) error {
	return s.queries().ClearCompanionDevicePushToken(ctx, deviceID)
}

func (s *Service) notifierFor(ctx context.Context, workspaceID uuid.UUID) (Notifier, string, error) {
	if s.NotifierOverride != nil {
		return s.NotifierOverride, EnvProduction, nil
	}
	raw, err := s.loadRawConfig(ctx, workspaceID)
	if err != nil {
		return nil, "", err
	}
	if raw == nil {
		return nil, "", ErrNotConfigured
	}
	if !raw.Enabled {
		return nil, "", ErrDisabled
	}
	if s.Box == nil {
		return nil, "", apperr.Conflict("SECRETS_KEY is not configured; cannot decrypt APNs private key")
	}
	pemBytes, err := s.Box.Open(workspaceID, apnsSecretScope, raw.Nonce, raw.Ciphertext)
	if err != nil {
		return nil, "", err
	}
	key, err := ParseP8PrivateKey(string(pemBytes))
	if err != nil {
		return nil, "", err
	}
	return NewAPNSClient(raw.TeamID, raw.KeyID, raw.BundleID, key), raw.DefaultEnvironment, nil
}

// SendToUser delivers an alert to all active paired companion devices for userID
// that have registered an APNs token. Stale tokens (410 Gone / BadDeviceToken)
// are automatically cleared.
func (s *Service) SendToUser(ctx context.Context, workspaceID, userID uuid.UUID, alert Alert) ([]DeliveryResult, error) {
	notifier, defaultEnv, err := s.notifierFor(ctx, workspaceID)
	if err != nil {
		return nil, err
	}
	devices, err := s.queries().ListPushableCompanionDevices(ctx, userID)
	if err != nil {
		return nil, err
	}
	results := make([]DeliveryResult, 0, len(devices))
	for _, d := range devices {
		env := d.ApnsEnvironment
		if env == "" {
			env = defaultEnv
		}
		target := DeviceTarget{
			DeviceID:    d.ID,
			DeviceName:  d.Name,
			Token:       d.ApnsToken,
			Environment: env,
		}
		res := DeliveryResult{
			DeviceID:    d.ID,
			DeviceName:  d.Name,
			Environment: env,
		}
		if err := notifier.Send(ctx, target, alert); err != nil {
			res.Error = err.Error()
			if errors.Is(err, ErrUnregistered) {
				s.log().Info("clearing unregistered APNs token", "device_id", d.ID, "device_name", d.Name)
				_ = s.queries().ClearCompanionDevicePushToken(ctx, d.ID)
			} else {
				s.log().Warn("APNs send failed", "device_id", d.ID, "err", err)
			}
		} else {
			res.Sent = true
		}
		results = append(results, res)
	}
	return results, nil
}

// SendTest sends a verification notification to every registered iOS device for userID.
func (s *Service) SendTest(ctx context.Context, workspaceID, userID uuid.UUID) ([]DeliveryResult, error) {
	return s.SendToUser(ctx, workspaceID, userID, Alert{
		ID:       "test:" + uuid.NewString(),
		Title:    "Vesper Push Connected",
		Body:     "Direct APNs notifications from your Mac are working.",
		Badge:    -1,
		Category: CategoryInfo,
		Target: ActionTarget{
			Kind: "test",
			Href: "/inbox",
		},
		CreatedAt: time.Now().UTC(),
	})
}
