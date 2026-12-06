package calendar

import (
	"context"
	"errors"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// Two-way Apple sync. Changes made in Vesper to items Apple should hold are
// queued in calendar_writebacks; the Mac app's EventKit bridge receives them
// with each sync, applies them through EventKit, and acknowledges. Apple's own
// changes keep arriving through IngestEventKitSync.
//
// Apple holds an item when the person connected EventKit and the item is
// either Vesper's own (no source yet: it is created in Apple, then linked to
// Apple's identifier) or came from Apple. Items from a CalDAV source stay put.

const (
	writebackKindEvent    = "event"
	writebackKindReminder = "reminder"

	writebackOpCreate = "create"
	writebackOpUpdate = "update"
	writebackOpDelete = "delete"

	// maxWritebackAttempts stops redelivering a change Apple keeps refusing.
	maxWritebackAttempts = 5
	// maxWritebacksPerSync bounds one sync response.
	maxWritebacksPerSync = 100
	maxWritebackErrorLen = 500
)

// dbtx is what the calendar's queries need from a pool or a transaction.
type dbtx interface {
	Exec(ctx context.Context, sql string, args ...any) (pgconn.CommandTag, error)
	QueryRow(ctx context.Context, sql string, args ...any) pgx.Row
}

// Writeback is one Vesper change for the EventKit bridge to apply to Apple.
// Event or Reminder carries the item's current state for creates and updates.
type Writeback struct {
	ID         uuid.UUID `json:"id"`
	ItemKind   string    `json:"item_kind"`
	Op         string    `json:"op"`
	ExternalID string    `json:"external_id,omitempty"`
	// QueuedAt is echoed back in the acknowledgement, so a change made while
	// Apple was applying this one isn't lost.
	QueuedAt time.Time `json:"queued_at"`
	Event    *Event    `json:"event,omitempty"`
	Reminder *Reminder `json:"reminder,omitempty"`
}

// WritebackAck reports how applying one Writeback went.
type WritebackAck struct {
	ID       uuid.UUID `json:"id"`
	OK       bool      `json:"ok"`
	QueuedAt time.Time `json:"queued_at"`
	// ExternalID is Apple's identifier for a created item, or the updated
	// identifier when an update changes it (e.g. moving a recurring occurrence).
	ExternalID string `json:"external_id,omitempty"`
	// CalendarName is the Apple calendar or list a created or updated item landed in.
	CalendarName string `json:"calendar_name,omitempty"`
	Error        string `json:"error,omitempty"`
}

// WritebackAckInput is the body of an acknowledgement batch.
type WritebackAckInput struct {
	Results []WritebackAck `json:"results"`
}

// WritebackAckResult counts how a batch of acknowledgements was applied.
type WritebackAckResult struct {
	Applied int `json:"applied"`
	Failed  int `json:"failed"`
}

// eventKitSourceID returns the person's EventKit source, or nil when they
// haven't connected Apple Calendar & Reminders.
func eventKitSourceID(ctx context.Context, q dbtx, ws, user uuid.UUID) (*uuid.UUID, error) {
	var id uuid.UUID
	err := q.QueryRow(ctx, `
		SELECT id FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2 AND kind = 'eventkit' AND enabled
		ORDER BY created_at ASC
		LIMIT 1`, ws, user).Scan(&id)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return &id, nil
}

// queueWriteback records that Vesper created or changed an item. A Vesper-own
// item is created in Apple; an Apple item is updated there. A pending create
// or update absorbs a later change, since the payload is read at delivery.
func queueWriteback(ctx context.Context, q dbtx, ws, user uuid.UUID, kind string, itemID uuid.UUID, sourceID *uuid.UUID, externalID string) error {
	ek, err := eventKitSourceID(ctx, q, ws, user)
	if err != nil || ek == nil {
		return err
	}
	var op string
	switch {
	case sourceID == nil:
		op = writebackOpCreate
	case *sourceID == *ek && externalID != "":
		op = writebackOpUpdate
	default:
		return nil
	}
	_, err = q.Exec(ctx, `
		INSERT INTO calendar_writebacks (workspace_id, user_id, item_kind, op, item_id, external_id)
		VALUES ($1, $2, $3, $4, $5, $6)
		ON CONFLICT (item_kind, item_id) WHERE op <> 'delete'
		DO UPDATE SET queued_at = now(), attempts = 0, last_error = ''`,
		ws, user, kind, op, itemID, externalID)
	return err
}

// queueWritebackDelete records that Vesper deleted an item. Pending changes
// to it are dropped; an item Apple holds is deleted there too.
func queueWritebackDelete(ctx context.Context, q dbtx, ws, user uuid.UUID, kind string, itemID uuid.UUID, sourceID *uuid.UUID, externalID string) error {
	if _, err := q.Exec(ctx, `
		DELETE FROM calendar_writebacks
		WHERE item_kind = $1 AND item_id = $2 AND op <> 'delete'`, kind, itemID); err != nil {
		return err
	}
	if sourceID == nil || externalID == "" {
		return nil
	}
	ek, err := eventKitSourceID(ctx, q, ws, user)
	if err != nil || ek == nil || *ek != *sourceID {
		return err
	}
	_, err = q.Exec(ctx, `
		INSERT INTO calendar_writebacks (workspace_id, user_id, item_kind, op, item_id, external_id)
		VALUES ($1, $2, $3, 'delete', $4, $5)`,
		ws, user, kind, itemID, externalID)
	return err
}

// inTx runs fn in a transaction and commits it.
func (s *Service) inTx(ctx context.Context, fn func(tx pgx.Tx) error) error {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return err
	}
	defer tx.Rollback(ctx)
	if err := fn(tx); err != nil {
		return err
	}
	return tx.Commit(ctx)
}

// pendingWriteback is an outbox row that changes Apple's copy of an item, so
// an incoming Apple version must be weighed against it.
type pendingWriteback struct {
	id       uuid.UUID
	queuedAt time.Time
}

// pendingAppleChanges maps the Apple identifiers of a source's items to the
// Vesper update or delete still waiting to reach Apple.
func pendingAppleChanges(ctx context.Context, tx pgx.Tx, ws, user, sourceID uuid.UUID, kind string) (map[string]pendingWriteback, error) {
	table := "calendar_events"
	if kind == writebackKindReminder {
		table = "reminders"
	}
	rows, err := tx.Query(ctx, `
		SELECT w.id, w.queued_at, w.external_id
		FROM calendar_writebacks w
		WHERE w.workspace_id = $1 AND w.user_id = $2 AND w.item_kind = $3
		  AND w.op = 'delete' AND w.external_id <> ''
		UNION ALL
		SELECT w.id, w.queued_at, i.external_id
		FROM calendar_writebacks w
		JOIN `+table+` i ON i.id = w.item_id
		WHERE w.workspace_id = $1 AND w.user_id = $2 AND w.item_kind = $3
		  AND w.op = 'update' AND i.source_id = $4 AND i.external_id <> ''`,
		ws, user, kind, sourceID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]pendingWriteback{}
	for rows.Next() {
		var p pendingWriteback
		var ext string
		if err := rows.Scan(&p.id, &p.queuedAt, &ext); err != nil {
			return nil, err
		}
		out[ext] = p
	}
	return out, rows.Err()
}

// appleWins decides a conflict between an incoming Apple version and a
// Vesper change still waiting to reach Apple: the later change wins. With no
// modification date from Apple, Vesper's queued change wins.
func appleWins(appleModified *time.Time, pending pendingWriteback) bool {
	return appleModified != nil && appleModified.After(pending.queuedAt)
}

// pendingWritebacks lists the changes waiting for Apple, with each item's
// current state, dropping changes whose item has since disappeared.
func pendingWritebacks(ctx context.Context, tx pgx.Tx, ws, user uuid.UUID) ([]Writeback, error) {
	rows, err := tx.Query(ctx, `
		SELECT id, item_kind, op, item_id, external_id, queued_at
		FROM calendar_writebacks
		WHERE workspace_id = $1 AND user_id = $2 AND attempts < $3
		ORDER BY created_at ASC
		LIMIT $4`, ws, user, maxWritebackAttempts, maxWritebacksPerSync)
	if err != nil {
		return nil, err
	}
	type queued struct {
		Writeback
		itemID uuid.UUID
	}
	var all []queued
	for rows.Next() {
		var w queued
		if err := rows.Scan(&w.ID, &w.ItemKind, &w.Op, &w.itemID, &w.ExternalID, &w.QueuedAt); err != nil {
			rows.Close()
			return nil, err
		}
		all = append(all, w)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return nil, err
	}

	out := make([]Writeback, 0, len(all))
	for _, w := range all {
		if w.Op != writebackOpDelete {
			var err error
			switch w.ItemKind {
			case writebackKindEvent:
				var ev Event
				ev, err = scanEvent(tx.QueryRow(ctx, `
					SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
					       title, notes, location, location_title, location_lat, location_lng,
					       url, start_at, end_at, all_day, timezone,
					       status, attendees_json, recurrence_rule, created_at, updated_at
					FROM calendar_events WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, w.itemID, ws, user))
				w.Event = &ev
				if err == nil {
					w.ExternalID = ev.ExternalID
				}
			case writebackKindReminder:
				var r Reminder
				r, err = scanReminder(tx.QueryRow(ctx, `
					SELECT id, workspace_id, user_id, source_id, external_id, list_name,
					       title, notes, due_at, priority, completed, completed_at, created_at, updated_at
					FROM reminders WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, w.itemID, ws, user))
				w.Reminder = &r
				if err == nil {
					w.ExternalID = r.ExternalID
				}
			}
			if errors.Is(err, pgx.ErrNoRows) {
				if _, err := tx.Exec(ctx, `DELETE FROM calendar_writebacks WHERE id = $1`, w.ID); err != nil {
					return nil, err
				}
				continue
			}
			if err != nil {
				return nil, err
			}
		}
		out = append(out, w.Writeback)
	}
	return out, nil
}

// countFailedWritebacks counts the changes Apple refused too often to retry.
func countFailedWritebacks(ctx context.Context, tx pgx.Tx, ws, user uuid.UUID) (int, error) {
	var n int
	err := tx.QueryRow(ctx, `
		SELECT count(*)::int FROM calendar_writebacks
		WHERE workspace_id = $1 AND user_id = $2 AND attempts >= $3`,
		ws, user, maxWritebackAttempts).Scan(&n)
	return n, err
}

// AckEventKitWritebacks records how the EventKit bridge applied a batch of
// writebacks. A created item is linked to Apple's identifier so its Apple copy
// updates it instead of arriving as a duplicate. A change Vesper made after
// the delivery stays queued.
func (s *Service) AckEventKitWritebacks(ctx context.Context, ws, user uuid.UUID, in WritebackAckInput) (WritebackAckResult, error) {
	var res WritebackAckResult
	if len(in.Results) > maxWritebacksPerSync {
		return res, apperr.Invalid("results", "at most %d results", maxWritebacksPerSync)
	}
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		ek, err := eventKitSourceID(ctx, tx, ws, user)
		if err != nil {
			return err
		}
		for _, a := range in.Results {
			var (
				kind, op string
				itemID   uuid.UUID
				queuedAt time.Time
			)
			err := tx.QueryRow(ctx, `
				SELECT item_kind, op, item_id, queued_at FROM calendar_writebacks
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				FOR UPDATE`, a.ID, ws, user).Scan(&kind, &op, &itemID, &queuedAt)
			if errors.Is(err, pgx.ErrNoRows) {
				continue
			}
			if err != nil {
				return err
			}
			if !a.OK {
				res.Failed++
				msg := strings.TrimSpace(a.Error)
				if r := []rune(msg); len(r) > maxWritebackErrorLen {
					msg = string(r[:maxWritebackErrorLen])
				}
				if _, err := tx.Exec(ctx, `
					UPDATE calendar_writebacks SET attempts = attempts + 1, last_error = $2
					WHERE id = $1`, a.ID, msg); err != nil {
					return err
				}
				continue
			}
			res.Applied++
			changedSince := queuedAt.After(a.QueuedAt)
			switch op {
			case writebackOpCreate:
				ext := strings.TrimSpace(a.ExternalID)
				if ext == "" || ek == nil {
					return apperr.Invalid("external_id", "a created item needs Apple's identifier")
				}
				if err := linkCreatedItem(ctx, tx, ws, user, *ek, kind, itemID, ext, strings.TrimSpace(a.CalendarName)); err != nil {
					return err
				}
				if changedSince {
					// The person changed it again while Apple created it.
					if _, err := tx.Exec(ctx, `
						UPDATE calendar_writebacks SET op = 'update', external_id = $2, attempts = 0, last_error = ''
						WHERE id = $1`, a.ID, ext); err != nil {
						return err
					}
					continue
				}
			case writebackOpUpdate:
				ext := strings.TrimSpace(a.ExternalID)
				calName := strings.TrimSpace(a.CalendarName)
				if ext != "" && ek != nil {
					if err := linkCreatedItem(ctx, tx, ws, user, *ek, kind, itemID, ext, calName); err != nil {
						return err
					}
					if changedSince {
						if _, err := tx.Exec(ctx, `
							UPDATE calendar_writebacks SET external_id = $2
							WHERE id = $1`, a.ID, ext); err != nil {
							return err
						}
						continue
					}
				} else if calName != "" {
					table, nameCol := "calendar_events", "calendar_name"
					if kind == writebackKindReminder {
						table, nameCol = "reminders", "list_name"
					}
					if _, err := tx.Exec(ctx, `
						UPDATE `+table+`
						SET `+nameCol+` = $4, updated_at = now()
						WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
						itemID, ws, user, calName); err != nil {
						return err
					}
					if changedSince {
						continue
					}
				} else if changedSince {
					continue
				}
			default:
				if changedSince {
					continue
				}
			}
			if _, err := tx.Exec(ctx, `DELETE FROM calendar_writebacks WHERE id = $1`, a.ID); err != nil {
				return err
			}
		}
		return nil
	})
	return res, err
}

// linkCreatedItem points a Vesper-own item at the Apple copy just created
// from it, removing a copy a sync may already have imported under that ID.
func linkCreatedItem(ctx context.Context, tx pgx.Tx, ws, user, ek uuid.UUID, kind string, itemID uuid.UUID, ext, calendarName string) error {
	table, nameCol := "calendar_events", "calendar_name"
	if kind == writebackKindReminder {
		table, nameCol = "reminders", "list_name"
	}
	if _, err := tx.Exec(ctx, `
		DELETE FROM `+table+`
		WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3 AND external_id = $4 AND id <> $5`,
		ws, user, ek, ext, itemID); err != nil {
		return err
	}
	_, err := tx.Exec(ctx, `
		UPDATE `+table+`
		SET source_id = $4, external_id = $5,
		    `+nameCol+` = CASE WHEN $6::text <> '' THEN $6::text ELSE `+nameCol+` END,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		itemID, ws, user, ek, ext, calendarName)
	return err
}
