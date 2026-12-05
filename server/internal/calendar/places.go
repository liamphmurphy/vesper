package calendar

import (
	"context"
	"errors"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// SavedPlace represents a user's saved geographic anchor or favorite place:
// home, work, saved favorite, or a dated hotel/trip stay.
type SavedPlace struct {
	ID            uuid.UUID `json:"id"`
	WorkspaceID   uuid.UUID `json:"workspace_id"`
	UserID        uuid.UUID `json:"user_id"`
	Label         string    `json:"label"`
	Kind          string    `json:"kind"` // home, work, saved, stay
	LocationTitle string    `json:"location_title"`
	Address       string    `json:"address"`
	Lat           float64   `json:"lat"`
	Lng           float64   `json:"lng"`
	ActiveFrom    *string   `json:"active_from,omitempty"` // YYYY-MM-DD
	ActiveTo      *string   `json:"active_to,omitempty"`   // YYYY-MM-DD
	Notes         string    `json:"notes"`
	CreatedAt     time.Time `json:"created_at"`
	UpdatedAt     time.Time `json:"updated_at"`
}

// UpsertSavedPlaceInput creates or updates a saved place.
type UpsertSavedPlaceInput struct {
	ID            *uuid.UUID `json:"id,omitempty"`
	Label         string     `json:"label"`
	Kind          string     `json:"kind,omitempty"`
	LocationTitle string     `json:"location_title,omitempty"`
	Address       string     `json:"address,omitempty"`
	Lat           float64    `json:"lat"`
	Lng           float64    `json:"lng"`
	ActiveFrom    *string    `json:"active_from,omitempty"`
	ActiveTo      *string    `json:"active_to,omitempty"`
	Notes         string     `json:"notes,omitempty"`
}

func normalizePlaceKind(kind string) (string, error) {
	k := strings.ToLower(strings.TrimSpace(kind))
	if k == "" {
		return "saved", nil
	}
	switch k {
	case "home", "work", "saved", "stay":
		return k, nil
	default:
		return "", apperr.Invalid("kind", "must be one of home, work, saved, stay")
	}
}

func parseOptionalDate(field string, raw *string) (*time.Time, error) {
	if raw == nil {
		return nil, nil
	}
	s := strings.TrimSpace(*raw)
	if s == "" {
		return nil, nil
	}
	t, err := time.Parse("2006-01-02", s)
	if err != nil {
		return nil, apperr.Invalid(field, "must be YYYY-MM-DD")
	}
	return &t, nil
}

func validateCoords(lat, lng float64) error {
	if lat < -90 || lat > 90 {
		return apperr.Invalid("lat", "must be between -90 and 90")
	}
	if lng < -180 || lng > 180 {
		return apperr.Invalid("lng", "must be between -180 and 180")
	}
	return nil
}

// ListSavedPlaces returns the user's saved places ordered by kind (home, work, stay, saved) then label.
func (s *Service) ListSavedPlaces(ctx context.Context, ws, user uuid.UUID, kind string) ([]SavedPlace, error) {
	var (
		rows pgx.Rows
		err  error
	)
	k := strings.ToLower(strings.TrimSpace(kind))
	if k != "" {
		if _, err := normalizePlaceKind(k); err != nil {
			return nil, err
		}
		rows, err = s.Pool.Query(ctx, `
			SELECT id, workspace_id, user_id, label, kind, location_title, address,
			       lat, lng, active_from, active_to, notes, created_at, updated_at
			FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2 AND kind = $3
			ORDER BY active_from DESC NULLS LAST, label ASC`, ws, user, k)
	} else {
		rows, err = s.Pool.Query(ctx, `
			SELECT id, workspace_id, user_id, label, kind, location_title, address,
			       lat, lng, active_from, active_to, notes, created_at, updated_at
			FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2
			ORDER BY
				CASE kind
					WHEN 'home' THEN 0
					WHEN 'work' THEN 1
					WHEN 'stay' THEN 2
					ELSE 3
				END,
				active_from DESC NULLS LAST,
				label ASC`, ws, user)
	}
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []SavedPlace{}
	for rows.Next() {
		p, err := scanSavedPlace(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

// UpsertSavedPlace creates or updates a saved place. For kind="home" without an explicit ID,
// it updates the existing home record if one exists so the user has a single Home anchor.
func (s *Service) UpsertSavedPlace(ctx context.Context, ws, user uuid.UUID, in UpsertSavedPlaceInput) (SavedPlace, error) {
	var zero SavedPlace
	label := strings.TrimSpace(in.Label)
	kind, err := normalizePlaceKind(in.Kind)
	if err != nil {
		return zero, err
	}
	if label == "" {
		switch kind {
		case "home":
			label = "Home"
		case "work":
			label = "Work"
		default:
			return zero, apperr.Invalid("label", "is required")
		}
	}
	if err := validateCoords(in.Lat, in.Lng); err != nil {
		return zero, err
	}
	activeFrom, err := parseOptionalDate("active_from", in.ActiveFrom)
	if err != nil {
		return zero, err
	}
	activeTo, err := parseOptionalDate("active_to", in.ActiveTo)
	if err != nil {
		return zero, err
	}
	if activeFrom != nil && activeTo != nil && activeTo.Before(*activeFrom) {
		return zero, apperr.Invalid("active_to", "must not be before active_from")
	}

	locTitle := strings.TrimSpace(in.LocationTitle)
	address := strings.TrimSpace(in.Address)
	notes := strings.TrimSpace(in.Notes)

	targetID := uuid.Nil
	if in.ID != nil && *in.ID != uuid.Nil {
		targetID = *in.ID
	} else if kind == "home" {
		var existingID uuid.UUID
		err := s.Pool.QueryRow(ctx, `
			SELECT id FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2 AND kind = 'home'
			ORDER BY created_at ASC LIMIT 1`, ws, user).Scan(&existingID)
		if err == nil {
			targetID = existingID
		} else if !errors.Is(err, pgx.ErrNoRows) {
			return zero, err
		}
	}

	if targetID != uuid.Nil {
		row := s.Pool.QueryRow(ctx, `
			UPDATE saved_places
			SET label = $4, kind = $5, location_title = $6, address = $7,
			    lat = $8, lng = $9, active_from = $10, active_to = $11,
			    notes = $12, updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING id, workspace_id, user_id, label, kind, location_title, address,
			          lat, lng, active_from, active_to, notes, created_at, updated_at`,
			targetID, ws, user, label, kind, locTitle, address,
			in.Lat, in.Lng, activeFrom, activeTo, notes,
		)
		p, err := scanSavedPlace(row)
		if errors.Is(err, pgx.ErrNoRows) {
			return zero, apperr.ErrNotFound
		}
		return p, err
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO saved_places (
			workspace_id, user_id, label, kind, location_title, address,
			lat, lng, active_from, active_to, notes
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
		RETURNING id, workspace_id, user_id, label, kind, location_title, address,
		          lat, lng, active_from, active_to, notes, created_at, updated_at`,
		ws, user, label, kind, locTitle, address,
		in.Lat, in.Lng, activeFrom, activeTo, notes,
	)
	return scanSavedPlace(row)
}

// DeleteSavedPlace removes a saved place by ID.
func (s *Service) DeleteSavedPlace(ctx context.Context, ws, user, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM saved_places
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

func scanSavedPlace(r rowScanner) (SavedPlace, error) {
	var (
		p          SavedPlace
		activeFrom *time.Time
		activeTo   *time.Time
	)
	err := r.Scan(
		&p.ID, &p.WorkspaceID, &p.UserID, &p.Label, &p.Kind,
		&p.LocationTitle, &p.Address, &p.Lat, &p.Lng,
		&activeFrom, &activeTo, &p.Notes, &p.CreatedAt, &p.UpdatedAt,
	)
	if err != nil {
		return SavedPlace{}, err
	}
	if activeFrom != nil {
		s := activeFrom.Format("2006-01-02")
		p.ActiveFrom = &s
	}
	if activeTo != nil {
		s := activeTo.Format("2006-01-02")
		p.ActiveTo = &s
	}
	return p, nil
}
