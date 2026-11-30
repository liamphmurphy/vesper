package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/url"
	"strconv"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/mail"
)

func (s *Server) mailClientRoutes(mux *http.ServeMux) {
	writeJSONStatus := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}
	handle := func(pattern string, status int, fn func(*http.Request) (any, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			res, err := fn(r)
			if err != nil {
				if errors.Is(err, pgx.ErrNoRows) {
					err = apperr.ErrNotFound
				}
				s.responseError(w, r, err)
				return
			}
			if status == http.StatusNoContent {
				w.Header().Set("Cache-Control", "no-store")
				w.WriteHeader(http.StatusNoContent)
				return
			}
			writeJSONStatus(w, status, res)
		})
	}

	// Provider presets (iCloud, Fastmail, Gmail XOAUTH2, JMAP, Custom IMAP).
	handle("GET /api/v1/mail/providers", http.StatusOK, func(_ *http.Request) (any, error) {
		return map[string]any{"providers": mail.ProviderPresets()}, nil
	})

	// Multi-account CRUD & sync.
	handle("GET /api/v1/mail/accounts", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		accounts, err := s.mailService().ListAccounts(r.Context(), ws, u.ID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"accounts": accounts}, nil
	})

	handle("POST /api/v1/mail/accounts", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in mail.CreateAccountInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().CreateAccount(r.Context(), ws, u.ID, in)
	})

	handle("PATCH /api/v1/mail/accounts/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var in mail.UpdateAccountInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().UpdateAccount(r.Context(), ws, u.ID, id, in)
	})

	handle("DELETE /api/v1/mail/accounts/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		return nil, s.mailService().DeleteAccountByID(r.Context(), ws, u.ID, id)
	})

	handle("POST /api/v1/mail/accounts/{id}/primary", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		return s.mailService().SetPrimaryAccount(r.Context(), ws, u.ID, id)
	})

	handle("POST /api/v1/mail/accounts/{id}/sync", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		return s.mailService().SyncAccount(r.Context(), ws, u.ID, id)
	})

	// Local synced folders & inbox messages.
	handle("GET /api/v1/mail/folders", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var accountID *uuid.UUID
		if raw := strings.TrimSpace(r.URL.Query().Get("account_id")); raw != "" {
			id, err := parseMailUUID(raw)
			if err != nil {
				return nil, apperr.Invalid("account_id", "must be a valid UUID")
			}
			accountID = &id
		}
		folders, err := s.mailService().ListFolders(r.Context(), ws, u.ID, accountID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"folders": folders}, nil
	})

	handle("GET /api/v1/mail/messages", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		filter := mail.ListMessagesFilter{
			Folder:          strings.TrimSpace(q.Get("folder")),
			Query:           strings.TrimSpace(q.Get("q")),
			UnreadOnly:      parseMailBoolQuery(q.Get("unread")),
			FlaggedOnly:     parseMailBoolQuery(q.Get("flagged")),
			NewslettersOnly: parseMailBoolQuery(q.Get("newsletters")),
			IncludeArchived: parseMailBoolQuery(q.Get("include_archived")),
			ScreenerOnly:    parseMailBoolQuery(q.Get("screener")),
			Limit:           parseMailIntQuery(q.Get("limit"), 50),
			Offset:          parseMailIntQuery(q.Get("offset"), 0),
		}
		if raw := strings.TrimSpace(q.Get("account_id")); raw != "" {
			id, err := parseMailUUID(raw)
			if err != nil {
				return nil, apperr.Invalid("account_id", "must be a valid UUID")
			}
			filter.AccountID = &id
		}
		msgs, err := s.mailService().ListMessages(r.Context(), ws, u.ID, filter)
		if err != nil {
			return nil, err
		}
		return map[string]any{"messages": msgs}, nil
	})

	handle("PATCH /api/v1/mail/messages/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var patch mail.MessageStatePatch
		if err := decodeStrictJSON(r, &patch); err != nil {
			return nil, err
		}
		return s.mailService().UpdateMessageState(r.Context(), ws, u.ID, id, patch)
	})

	// Waiting-For & Snooze Radar.
	handle("GET /api/v1/mail/followups", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		status := strings.TrimSpace(q.Get("status"))
		kind := strings.TrimSpace(q.Get("kind"))
		limit := parseMailIntQuery(q.Get("limit"), 50)
		items, err := s.mailService().ListFollowups(r.Context(), ws, u.ID, status, kind, limit)
		if err != nil {
			return nil, err
		}
		return map[string]any{"followups": items}, nil
	})

	handle("POST /api/v1/mail/followups", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in mail.CreateFollowupInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().CreateFollowup(r.Context(), ws, u.ID, in)
	})

	handle("PATCH /api/v1/mail/followups/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailUUID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var in mail.UpdateFollowupInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().UpdateFollowup(r.Context(), ws, u.ID, id, in)
	})

	handle("GET /api/v1/mail/followups/due", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		limit := parseMailIntQuery(r.URL.Query().Get("limit"), 50)
		items, err := s.mailService().ListDueFollowups(r.Context(), ws, u.ID, limit)
		if err != nil {
			return nil, err
		}
		return map[string]any{"followups": items}, nil
	})

	// Newsletter Rollup, Sender Screener & RFC 8058 Unsubscribe.
	handle("GET /api/v1/mail/newsletters/digest", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		limit := parseMailIntQuery(r.URL.Query().Get("limit"), 100)
		return s.mailService().GetNewsletterDigest(r.Context(), ws, u.ID, limit)
	})

	handle("GET /api/v1/mail/senders", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		senders, err := s.mailService().ListSenderDecisions(r.Context(), ws, u.ID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"senders": senders}, nil
	})

	handle("PUT /api/v1/mail/senders/{email}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		rawEmail := r.PathValue("email")
		if decoded, err := url.PathUnescape(rawEmail); err == nil {
			rawEmail = decoded
		}
		var in struct {
			Decision string `json:"decision"`
			Note     string `json:"note"`
		}
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().SetSenderDecision(r.Context(), ws, u.ID, rawEmail, in.Decision, in.Note)
	})

	handle("POST /api/v1/mail/unsubscribe", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in struct {
			SenderEmail     string `json:"sender_email"`
			UnsubscribeURL  string `json:"unsubscribe_url"`
			UnsubscribePost string `json:"unsubscribe_post"`
			DryRun          bool   `json:"dry_run"`
		}
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().UnsubscribeSender(r.Context(), ws, u.ID, in.SenderEmail, in.UnsubscribeURL, in.UnsubscribePost, in.DryRun)
	})
}

func parseMailUUID(raw string) (uuid.UUID, error) {
	id, err := uuid.Parse(strings.TrimSpace(raw))
	if err != nil {
		return uuid.Nil, apperr.Invalid("id", "must be a valid UUID")
	}
	return id, nil
}

func parseMailBoolQuery(raw string) bool {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "1", "true", "yes":
		return true
	default:
		return false
	}
}

func parseMailIntQuery(raw string, def int) int {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return def
	}
	n, err := strconv.Atoi(raw)
	if err != nil {
		return def
	}
	return n
}
