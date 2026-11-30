package localmodel

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

const (
	KindOllama          = "ollama"
	KindMLX             = "mlx"
	KindOpenAICompat    = "openai_compat"
	KindAppleFoundation = "apple_foundation"
)

// ValidKind reports whether kind is a supported local model provider kind.
func ValidKind(kind string) bool {
	switch kind {
	case KindOllama, KindMLX, KindOpenAICompat, KindAppleFoundation:
		return true
	default:
		return false
	}
}

// Provider is a workspace-scoped local/offline LLM provider configuration.
type Provider struct {
	ID                   uuid.UUID         `json:"id"`
	WorkspaceID          uuid.UUID         `json:"workspace_id"`
	Name                 string            `json:"name"`
	Kind                 string            `json:"kind"`
	BaseURL              string            `json:"base_url"`
	HasAPIKey            bool              `json:"has_api_key"`
	DefaultModel         string            `json:"default_model"`
	FastModel            string            `json:"fast_model"`
	DeepModel            string            `json:"deep_model"`
	Enabled              bool              `json:"enabled"`
	AutoFallback         bool              `json:"auto_fallback"`
	BackgroundTasksLocal bool              `json:"background_tasks_local"`
	DiscoveredModels     []DiscoveredModel `json:"discovered_models"`
	LastCheckedAt        *time.Time        `json:"last_checked_at,omitempty"`
	LastStatus           string            `json:"last_status"`
	LastError            string            `json:"last_error"`
	CreatedAt            time.Time         `json:"created_at"`
	UpdatedAt            time.Time         `json:"updated_at"`
}

// UpsertProviderInput creates or replaces a local model provider.
type UpsertProviderInput struct {
	ID                   *uuid.UUID `json:"id,omitempty"`
	Name                 string     `json:"name"`
	Kind                 string     `json:"kind"`
	BaseURL              string     `json:"base_url"`
	APIKey               *string    `json:"api_key,omitempty"`
	DefaultModel         string     `json:"default_model"`
	FastModel            string     `json:"fast_model"`
	DeepModel            string     `json:"deep_model"`
	Enabled              *bool      `json:"enabled,omitempty"`
	AutoFallback         *bool      `json:"auto_fallback,omitempty"`
	BackgroundTasksLocal *bool      `json:"background_tasks_local,omitempty"`
}

// PatchProviderInput partially updates an existing local model provider.
type PatchProviderInput struct {
	Name                 *string `json:"name,omitempty"`
	Kind                 *string `json:"kind,omitempty"`
	BaseURL              *string `json:"base_url,omitempty"`
	APIKey               *string `json:"api_key,omitempty"`
	DefaultModel         *string `json:"default_model,omitempty"`
	FastModel            *string `json:"fast_model,omitempty"`
	DeepModel            *string `json:"deep_model,omitempty"`
	Enabled              *bool   `json:"enabled,omitempty"`
	AutoFallback         *bool   `json:"auto_fallback,omitempty"`
	BackgroundTasksLocal *bool   `json:"background_tasks_local,omitempty"`
}

// CatalogModel is a local model exposed to the workspace model catalog.
type CatalogModel struct {
	ProviderID    uuid.UUID `json:"provider_id"`
	ProviderName  string    `json:"provider_name"`
	ProviderKind  string    `json:"provider_kind"`
	ModelID       string    `json:"model_id"`
	OwnedBy       string    `json:"owned_by,omitempty"`
	ContextWindow int       `json:"context_window,omitempty"`
	Tiers         []string  `json:"tiers,omitempty"`
}

// PrivacyLockItem identifies a space or persona with local_only enabled.
type PrivacyLockItem struct {
	ID        uuid.UUID `json:"id"`
	Name      string    `json:"name"`
	LocalOnly bool      `json:"local_only"`
}

// PrivacyLocks lists the spaces and personas currently locked to local models.
type PrivacyLocks struct {
	Spaces   []PrivacyLockItem `json:"spaces"`
	Personas []PrivacyLockItem `json:"personas"`
}

// Service manages local model providers, probing, routing, and local-only
// privacy locks in Postgres.
type Service struct {
	Pool       *pgxpool.Pool
	Box        *secrets.Box
	HTTPClient *http.Client
}

func (s *Service) client() *Client {
	return NewClient(s.HTTPClient)
}

func apiKeyScope(id uuid.UUID) string {
	return "local_model_provider:" + id.String()
}

func (s *Service) sealAPIKey(ws, id uuid.UUID, key string) ([]byte, error) {
	if key == "" {
		return nil, nil
	}
	if s.Box == nil {
		return nil, secrets.ErrNoKey
	}
	nonce, ct, err := s.Box.Seal(ws, apiKeyScope(id), []byte(key))
	if err != nil {
		return nil, err
	}
	if len(nonce) > 255 {
		return nil, errors.New("localmodel: unexpected nonce length")
	}
	buf := make([]byte, 0, 1+len(nonce)+len(ct))
	buf = append(buf, byte(len(nonce)))
	buf = append(buf, nonce...)
	buf = append(buf, ct...)
	return buf, nil
}

func (s *Service) openAPIKey(ws, id uuid.UUID, blob []byte) (string, error) {
	if len(blob) == 0 {
		return "", nil
	}
	if s.Box == nil {
		return "", secrets.ErrNoKey
	}
	nlen := int(blob[0])
	if nlen == 0 || len(blob) < 1+nlen {
		return "", errors.New("localmodel: corrupted api_key_enc payload")
	}
	pt, err := s.Box.Open(ws, apiKeyScope(id), blob[1:1+nlen], blob[1+nlen:])
	if err != nil {
		return "", err
	}
	return string(pt), nil
}

func scanProvider(row pgx.Row) (Provider, []byte, error) {
	var (
		p          Provider
		apiKeyEnc  []byte
		modelsJSON []byte
	)
	err := row.Scan(
		&p.ID,
		&p.WorkspaceID,
		&p.Name,
		&p.Kind,
		&p.BaseURL,
		&apiKeyEnc,
		&p.DefaultModel,
		&p.FastModel,
		&p.DeepModel,
		&p.Enabled,
		&p.AutoFallback,
		&p.BackgroundTasksLocal,
		&modelsJSON,
		&p.LastCheckedAt,
		&p.LastStatus,
		&p.LastError,
		&p.CreatedAt,
		&p.UpdatedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return Provider{}, nil, apperr.ErrNotFound
		}
		return Provider{}, nil, err
	}
	p.HasAPIKey = len(apiKeyEnc) > 0
	if len(modelsJSON) > 0 {
		_ = json.Unmarshal(modelsJSON, &p.DiscoveredModels)
	}
	if p.DiscoveredModels == nil {
		p.DiscoveredModels = []DiscoveredModel{}
	}
	return p, apiKeyEnc, nil
}

const providerSelectCols = `
	id, workspace_id, name, kind, base_url, api_key_enc,
	default_model, fast_model, deep_model,
	enabled, auto_fallback, background_tasks_local,
	discovered_models_json, last_checked_at, last_status, last_error,
	created_at, updated_at`

// ListProviders returns all local model providers configured in a workspace.
func (s *Service) ListProviders(ctx context.Context, ws uuid.UUID) ([]Provider, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT `+providerSelectCols+`
		FROM local_model_providers
		WHERE workspace_id = $1
		ORDER BY created_at ASC, id ASC`, ws)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Provider{}
	for rows.Next() {
		p, _, err := scanProvider(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

// GetProvider returns a single provider by ID within a workspace.
func (s *Service) GetProvider(ctx context.Context, ws, id uuid.UUID) (Provider, error) {
	p, _, err := s.getProviderWithKey(ctx, ws, id)
	return p, err
}

func (s *Service) getProviderWithKey(ctx context.Context, ws, id uuid.UUID) (Provider, []byte, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT `+providerSelectCols+`
		FROM local_model_providers
		WHERE workspace_id = $1 AND id = $2`, ws, id)
	return scanProvider(row)
}

// UpsertProvider creates a new local model provider or updates an existing one.
func (s *Service) UpsertProvider(ctx context.Context, ws uuid.UUID, in UpsertProviderInput) (Provider, error) {
	name := strings.TrimSpace(in.Name)
	if name == "" {
		return Provider{}, apperr.Invalid("name", "is required")
	}
	kind := strings.TrimSpace(in.Kind)
	if !ValidKind(kind) {
		return Provider{}, apperr.Invalid("kind", "must be one of ollama, mlx, openai_compat, apple_foundation")
	}
	baseURL := strings.TrimSpace(in.BaseURL)
	if err := ValidateLocalBaseURL(baseURL); err != nil {
		return Provider{}, apperr.Invalid("base_url", "%s", err.Error())
	}

	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	autoFallback := false
	if in.AutoFallback != nil {
		autoFallback = *in.AutoFallback
	}
	bgLocal := false
	if in.BackgroundTasksLocal != nil {
		bgLocal = *in.BackgroundTasksLocal
	}

	if in.ID == nil || *in.ID == uuid.Nil {
		id := uuid.Must(uuid.NewV7())
		var enc []byte
		if in.APIKey != nil && *in.APIKey != "" {
			var err error
			enc, err = s.sealAPIKey(ws, id, *in.APIKey)
			if err != nil {
				return Provider{}, err
			}
		}
		row := s.Pool.QueryRow(ctx, `
			INSERT INTO local_model_providers (
				id, workspace_id, name, kind, base_url, api_key_enc,
				default_model, fast_model, deep_model,
				enabled, auto_fallback, background_tasks_local
			) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
			RETURNING `+providerSelectCols,
			id, ws, name, kind, baseURL, enc,
			strings.TrimSpace(in.DefaultModel), strings.TrimSpace(in.FastModel), strings.TrimSpace(in.DeepModel),
			enabled, autoFallback, bgLocal,
		)
		p, _, err := scanProvider(row)
		return p, err
	}

	// Update existing provider.
	id := *in.ID
	_, existingEnc, err := s.getProviderWithKey(ctx, ws, id)
	if err != nil {
		return Provider{}, err
	}
	enc := existingEnc
	if in.APIKey != nil {
		if *in.APIKey == "" {
			enc = nil
		} else {
			enc, err = s.sealAPIKey(ws, id, *in.APIKey)
			if err != nil {
				return Provider{}, err
			}
		}
	}

	row := s.Pool.QueryRow(ctx, `
		UPDATE local_model_providers
		SET name = $3,
		    kind = $4,
		    base_url = $5,
		    api_key_enc = $6,
		    default_model = $7,
		    fast_model = $8,
		    deep_model = $9,
		    enabled = $10,
		    auto_fallback = $11,
		    background_tasks_local = $12,
		    updated_at = now()
		WHERE workspace_id = $1 AND id = $2
		RETURNING `+providerSelectCols,
		ws, id, name, kind, baseURL, enc,
		strings.TrimSpace(in.DefaultModel), strings.TrimSpace(in.FastModel), strings.TrimSpace(in.DeepModel),
		enabled, autoFallback, bgLocal,
	)
	p, _, err := scanProvider(row)
	return p, err
}

// PatchProvider applies partial updates to an existing local model provider.
func (s *Service) PatchProvider(ctx context.Context, ws, id uuid.UUID, in PatchProviderInput) (Provider, error) {
	cur, _, err := s.getProviderWithKey(ctx, ws, id)
	if err != nil {
		return Provider{}, err
	}
	upsert := UpsertProviderInput{
		ID:                   &id,
		Name:                 cur.Name,
		Kind:                 cur.Kind,
		BaseURL:              cur.BaseURL,
		APIKey:               in.APIKey,
		DefaultModel:         cur.DefaultModel,
		FastModel:            cur.FastModel,
		DeepModel:            cur.DeepModel,
		Enabled:              &cur.Enabled,
		AutoFallback:         &cur.AutoFallback,
		BackgroundTasksLocal: &cur.BackgroundTasksLocal,
	}
	if in.Name != nil {
		upsert.Name = *in.Name
	}
	if in.Kind != nil {
		upsert.Kind = *in.Kind
	}
	if in.BaseURL != nil {
		upsert.BaseURL = *in.BaseURL
	}
	if in.DefaultModel != nil {
		upsert.DefaultModel = *in.DefaultModel
	}
	if in.FastModel != nil {
		upsert.FastModel = *in.FastModel
	}
	if in.DeepModel != nil {
		upsert.DeepModel = *in.DeepModel
	}
	if in.Enabled != nil {
		upsert.Enabled = in.Enabled
	}
	if in.AutoFallback != nil {
		upsert.AutoFallback = in.AutoFallback
	}
	if in.BackgroundTasksLocal != nil {
		upsert.BackgroundTasksLocal = in.BackgroundTasksLocal
	}
	return s.UpsertProvider(ctx, ws, upsert)
}

// DeleteProvider removes a local model provider from a workspace.
func (s *Service) DeleteProvider(ctx context.Context, ws, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM local_model_providers
		WHERE workspace_id = $1 AND id = $2`, ws, id)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ProbeProvider checks connectivity to a provider, discovers available models,
// and caches the result (discovered_models_json, last_checked_at, last_status,
// last_error) in Postgres.
func (s *Service) ProbeProvider(ctx context.Context, ws, id uuid.UUID) (Provider, error) {
	p, enc, err := s.getProviderWithKey(ctx, ws, id)
	if err != nil {
		return Provider{}, err
	}
	var apiKey string
	if len(enc) > 0 {
		apiKey, err = s.openAPIKey(ws, id, enc)
		if err != nil {
			return Provider{}, err
		}
	}
	apiKey = EffectiveAPIKey(p.Kind, p.BaseURL, apiKey)

	models, probeErr := s.client().DiscoverModels(ctx, p.BaseURL, apiKey)
	if probeErr != nil {
		row := s.Pool.QueryRow(ctx, `
			UPDATE local_model_providers
			SET last_checked_at = now(),
			    last_status = 'error',
			    last_error = $3,
			    updated_at = now()
			WHERE workspace_id = $1 AND id = $2
			RETURNING `+providerSelectCols,
			ws, id, probeErr.Error(),
		)
		updated, _, uerr := scanProvider(row)
		if uerr != nil {
			return Provider{}, uerr
		}
		return updated, nil
	}

	rawJSON, err := json.Marshal(models)
	if err != nil {
		return Provider{}, err
	}
	row := s.Pool.QueryRow(ctx, `
		UPDATE local_model_providers
		SET discovered_models_json = $3::jsonb,
		    last_checked_at = now(),
		    last_status = 'ok',
		    last_error = '',
		    updated_at = now()
		WHERE workspace_id = $1 AND id = $2
		RETURNING `+providerSelectCols,
		ws, id, string(rawJSON),
	)
	updated, _, err := scanProvider(row)
	return updated, err
}

// EffectiveLocalOnly returns true plus the lock reason ("session", "space", or
// "persona") if ANY of the session, its space, or its persona has local_only
// enabled. When sessionID is provided, its linked space_id and persona_id are
// also resolved automatically if not explicitly passed.
func (s *Service) EffectiveLocalOnly(ctx context.Context, ws uuid.UUID, spaceID, personaID, sessionID *uuid.UUID) (bool, string, error) {
	if sessionID != nil && *sessionID != uuid.Nil {
		var (
			sessLocal     bool
			sessSpaceID   *uuid.UUID
			sessPersonaID *uuid.UUID
		)
		err := s.Pool.QueryRow(ctx, `
			SELECT local_only, space_id, persona_id
			FROM chat_sessions
			WHERE workspace_id = $1 AND id = $2`, ws, *sessionID).Scan(&sessLocal, &sessSpaceID, &sessPersonaID)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return false, "", err
		}
		if err == nil {
			if sessLocal {
				return true, "session", nil
			}
			if (spaceID == nil || *spaceID == uuid.Nil) && sessSpaceID != nil {
				spaceID = sessSpaceID
			}
			if (personaID == nil || *personaID == uuid.Nil) && sessPersonaID != nil {
				personaID = sessPersonaID
			}
		}
	}

	if spaceID != nil && *spaceID != uuid.Nil {
		var (
			spaceLocal     bool
			spacePersonaID *uuid.UUID
		)
		err := s.Pool.QueryRow(ctx, `
			SELECT local_only, persona_id
			FROM chat_spaces
			WHERE workspace_id = $1 AND id = $2`, ws, *spaceID).Scan(&spaceLocal, &spacePersonaID)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return false, "", err
		}
		if err == nil {
			if spaceLocal {
				return true, "space", nil
			}
			if (personaID == nil || *personaID == uuid.Nil) && spacePersonaID != nil {
				personaID = spacePersonaID
			}
		}
	}

	if personaID != nil && *personaID != uuid.Nil {
		var personaLocal bool
		err := s.Pool.QueryRow(ctx, `
			SELECT local_only
			FROM personas
			WHERE workspace_id = $1 AND id = $2`, ws, *personaID).Scan(&personaLocal)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return false, "", err
		}
		if err == nil && personaLocal {
			return true, "persona", nil
		}
	}

	return false, "", nil
}

// SetSpaceLocalOnly toggles the local_only privacy lock on a space.
func (s *Service) SetSpaceLocalOnly(ctx context.Context, ws, spaceID uuid.UUID, localOnly bool) error {
	tag, err := s.Pool.Exec(ctx, `
		UPDATE chat_spaces
		SET local_only = $3, updated_at = now()
		WHERE workspace_id = $1 AND id = $2`, ws, spaceID, localOnly)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// SetPersonaLocalOnly toggles the local_only privacy lock on a persona.
func (s *Service) SetPersonaLocalOnly(ctx context.Context, ws, personaID uuid.UUID, localOnly bool) error {
	tag, err := s.Pool.Exec(ctx, `
		UPDATE personas
		SET local_only = $3, updated_at = now()
		WHERE workspace_id = $1 AND id = $2`, ws, personaID, localOnly)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// SetSessionLocalOnly toggles the local_only privacy lock on a chat session.
func (s *Service) SetSessionLocalOnly(ctx context.Context, ws, sessionID uuid.UUID, localOnly bool) error {
	tag, err := s.Pool.Exec(ctx, `
		UPDATE chat_sessions
		SET local_only = $3, updated_at = now()
		WHERE workspace_id = $1 AND id = $2`, ws, sessionID, localOnly)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ListPrivacyLocks lists spaces and personas with local_only enabled.
func (s *Service) ListPrivacyLocks(ctx context.Context, ws uuid.UUID) (PrivacyLocks, error) {
	out := PrivacyLocks{
		Spaces:   []PrivacyLockItem{},
		Personas: []PrivacyLockItem{},
	}

	spaceRows, err := s.Pool.Query(ctx, `
		SELECT id, name, local_only
		FROM chat_spaces
		WHERE workspace_id = $1 AND local_only = true
		ORDER BY name ASC`, ws)
	if err != nil {
		return out, err
	}
	defer spaceRows.Close()
	for spaceRows.Next() {
		var item PrivacyLockItem
		if err := spaceRows.Scan(&item.ID, &item.Name, &item.LocalOnly); err != nil {
			return out, err
		}
		out.Spaces = append(out.Spaces, item)
	}
	if err := spaceRows.Err(); err != nil {
		return out, err
	}

	personaRows, err := s.Pool.Query(ctx, `
		SELECT id, name, local_only
		FROM personas
		WHERE workspace_id = $1 AND local_only = true
		ORDER BY name ASC`, ws)
	if err != nil {
		return out, err
	}
	defer personaRows.Close()
	for personaRows.Next() {
		var item PrivacyLockItem
		if err := personaRows.Scan(&item.ID, &item.Name, &item.LocalOnly); err != nil {
			return out, err
		}
		out.Personas = append(out.Personas, item)
	}
	return out, personaRows.Err()
}

// ValidateHarnessForScope enforces fail-closed local-only privacy locks.
// If any of the session, its space, or its persona has local_only enabled and
// harnessName != "local", it returns an apperr.Conflict error.
func (s *Service) ValidateHarnessForScope(ctx context.Context, ws uuid.UUID, harnessName string, spaceID, personaID, sessionID *uuid.UUID) error {
	locked, reason, err := s.EffectiveLocalOnly(ctx, ws, spaceID, personaID, sessionID)
	if err != nil {
		return err
	}
	if locked && strings.TrimSpace(harnessName) != "local" {
		return apperr.Conflict("local-only privacy lock is active on %s: harness %q is not permitted; switch to a local model", reason, harnessName)
	}
	return nil
}

// ResolveLocalModel picks an enabled local provider and model name for a tier
// ("fast", "deep", "default", "") or an explicit model ID, and decrypts the
// provider's API key if one is stored.
func (s *Service) ResolveLocalModel(ctx context.Context, ws uuid.UUID, tier string) (Provider, string, string, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT `+providerSelectCols+`
		FROM local_model_providers
		WHERE workspace_id = $1 AND enabled = true
		ORDER BY created_at ASC, id ASC`, ws)
	if err != nil {
		return Provider{}, "", "", err
	}
	defer rows.Close()

	type provWithKey struct {
		p   Provider
		enc []byte
	}
	var enabled []provWithKey
	for rows.Next() {
		p, enc, err := scanProvider(rows)
		if err != nil {
			return Provider{}, "", "", err
		}
		enabled = append(enabled, provWithKey{p: p, enc: enc})
	}
	if err := rows.Err(); err != nil {
		return Provider{}, "", "", err
	}
	if len(enabled) == 0 {
		return Provider{}, "", "", fmt.Errorf("localmodel: no enabled local providers: %w", apperr.ErrNotFound)
	}

	pickKey := func(pk provWithKey, model string) (Provider, string, string, error) {
		var apiKey string
		if len(pk.enc) > 0 {
			var err error
			apiKey, err = s.openAPIKey(ws, pk.p.ID, pk.enc)
			if err != nil {
				return Provider{}, "", "", err
			}
		}
		apiKey = EffectiveAPIKey(pk.p.Kind, pk.p.BaseURL, apiKey)
		return pk.p, model, apiKey, nil
	}

	firstModel := func(p Provider) string {
		if p.DefaultModel != "" {
			return p.DefaultModel
		}
		if p.FastModel != "" {
			return p.FastModel
		}
		if p.DeepModel != "" {
			return p.DeepModel
		}
		if len(p.DiscoveredModels) > 0 {
			return p.DiscoveredModels[0].ID
		}
		return ""
	}

	t := strings.TrimSpace(tier)
	switch strings.ToLower(t) {
	case "fast":
		for _, pk := range enabled {
			if pk.p.FastModel != "" {
				return pickKey(pk, pk.p.FastModel)
			}
		}
		for _, pk := range enabled {
			if m := firstModel(pk.p); m != "" {
				return pickKey(pk, m)
			}
		}
	case "deep":
		for _, pk := range enabled {
			if pk.p.DeepModel != "" {
				return pickKey(pk, pk.p.DeepModel)
			}
		}
		for _, pk := range enabled {
			if m := firstModel(pk.p); m != "" {
				return pickKey(pk, m)
			}
		}
	case "", "default":
		for _, pk := range enabled {
			if pk.p.DefaultModel != "" {
				return pickKey(pk, pk.p.DefaultModel)
			}
		}
		for _, pk := range enabled {
			if m := firstModel(pk.p); m != "" {
				return pickKey(pk, m)
			}
		}
	default:
		// Explicit model name: prefer a provider that advertises or configures it.
		for _, pk := range enabled {
			if pk.p.DefaultModel == t || pk.p.FastModel == t || pk.p.DeepModel == t {
				return pickKey(pk, t)
			}
			for _, dm := range pk.p.DiscoveredModels {
				if dm.ID == t {
					return pickKey(pk, t)
				}
			}
		}
		// Fallback to the first enabled provider with the explicit model name.
		return pickKey(enabled[0], t)
	}

	return Provider{}, "", "", fmt.Errorf("localmodel: no model configured or discovered on enabled local providers: %w", apperr.ErrNotFound)
}

// LocalModelsForCatalog returns all discovered and configured models across
// enabled local providers in a workspace.
func (s *Service) LocalModelsForCatalog(ctx context.Context, ws uuid.UUID) ([]CatalogModel, error) {
	providers, err := s.ListProviders(ctx, ws)
	if err != nil {
		return nil, err
	}
	out := []CatalogModel{}
	for _, p := range providers {
		if !p.Enabled {
			continue
		}
		byID := map[string]*CatalogModel{}
		var order []string
		ensure := func(modelID, ownedBy string, cw int) *CatalogModel {
			if cm, ok := byID[modelID]; ok {
				if cm.OwnedBy == "" {
					cm.OwnedBy = ownedBy
				}
				if cm.ContextWindow == 0 {
					cm.ContextWindow = cw
				}
				return cm
			}
			cm := &CatalogModel{
				ProviderID:    p.ID,
				ProviderName:  p.Name,
				ProviderKind:  p.Kind,
				ModelID:       modelID,
				OwnedBy:       ownedBy,
				ContextWindow: cw,
			}
			byID[modelID] = cm
			order = append(order, modelID)
			return cm
		}
		addTier := func(modelID, tier string) {
			modelID = strings.TrimSpace(modelID)
			if modelID == "" {
				return
			}
			cm := ensure(modelID, "", 0)
			for _, existing := range cm.Tiers {
				if existing == tier {
					return
				}
			}
			cm.Tiers = append(cm.Tiers, tier)
		}

		for _, dm := range p.DiscoveredModels {
			ensure(dm.ID, dm.OwnedBy, dm.ContextWindow)
		}
		addTier(p.DefaultModel, "default")
		addTier(p.FastModel, "fast")
		addTier(p.DeepModel, "deep")

		for _, id := range order {
			out = append(out, *byID[id])
		}
	}
	return out, nil
}
