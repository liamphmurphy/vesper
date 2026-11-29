package httpapi

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/mail"
)

func (s *Server) mailComposeRoutes(mux *http.ServeMux) {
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

	// Read full sanitized thread + attachment list.
	handle("GET /api/v1/mail/messages/{folder}/{uid}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		folder := strings.TrimSpace(r.PathValue("folder"))
		uid, err := parseMailUID(r.PathValue("uid"))
		if err != nil {
			return nil, err
		}
		return s.mailService().ReadThread(r.Context(), ws, u.ID, folder, uid)
	})

	// Download attachment bytes.
	mux.HandleFunc("GET /api/v1/mail/messages/{folder}/{uid}/attachments/{part}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		folder := strings.TrimSpace(r.PathValue("folder"))
		uid, err := parseMailUID(r.PathValue("uid"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		partID := strings.TrimSpace(r.PathValue("part"))
		att, err := s.mailService().GetAttachment(r.Context(), ws, u.ID, folder, uid, partID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		ct := att.ContentType
		if ct == "" {
			ct = "application/octet-stream"
		}
		w.Header().Set("Content-Type", ct)
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Content-Disposition", mime.FormatMediaType("attachment", map[string]string{"filename": att.Filename}))
		w.Header().Set("Content-Length", strconv.Itoa(len(att.Data)))
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write(att.Data)
	})

	// Save attachment directly into the person's Library.
	handle("POST /api/v1/mail/messages/{folder}/{uid}/attachments/{part}/save", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		folder := strings.TrimSpace(r.PathValue("folder"))
		uid, err := parseMailUID(r.PathValue("uid"))
		if err != nil {
			return nil, err
		}
		partID := strings.TrimSpace(r.PathValue("part"))
		var body struct {
			Title  string `json:"title"`
			Detail string `json:"detail"`
		}
		if err := decodeOptionalJSON(r, &body); err != nil {
			return nil, err
		}
		att, err := s.mailService().GetAttachment(r.Context(), ws, u.ID, folder, uid, partID)
		if err != nil {
			return nil, err
		}
		head := att.Data[:min(len(att.Data), 512)]
		detail := strings.TrimSpace(body.Detail)
		if detail == "" {
			detail = fmt.Sprintf("Saved from email (%s #%d)", folder, uid)
		}
		item, err := s.keepFile(
			r.Context(), u.ID, ws,
			bytes.NewReader(att.Data), int64(len(att.Data)),
			att.Filename, head,
			fileOrigin{
				source: "upload",
				title:  strings.TrimSpace(body.Title),
				detail: detail,
			},
		)
		if err != nil {
			return nil, err
		}
		return toLibraryItem(libraryRow(item)), nil
	})

	// SMTP configuration.
	handle("GET /api/v1/mail/smtp", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		return s.mailService().GetSMTPConfig(r.Context(), ws, u.ID)
	})

	handle("PUT /api/v1/mail/smtp", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in struct {
			SMTPHost string `json:"smtp_host"`
			SMTPPort int    `json:"smtp_port"`
		}
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().UpdateSMTPConfig(r.Context(), ws, u.ID, in.SMTPHost, in.SMTPPort)
	})

	// Gated outbound drafts.
	handle("GET /api/v1/mail/drafts", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		status := strings.TrimSpace(r.URL.Query().Get("status"))
		limit := 50
		if raw := strings.TrimSpace(r.URL.Query().Get("limit")); raw != "" {
			if n, err := strconv.Atoi(raw); err == nil {
				limit = n
			}
		}
		drafts, err := s.mailService().ListDrafts(r.Context(), ws, u.ID, status, limit)
		if err != nil {
			return nil, err
		}
		return map[string]any{"drafts": drafts}, nil
	})

	handle("POST /api/v1/mail/drafts", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in mail.DraftInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().CreateDraft(r.Context(), ws, u.ID, in)
	})

	handle("PATCH /api/v1/mail/drafts/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailDraftID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var in mail.DraftInput
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().UpdateDraft(r.Context(), ws, u.ID, id, in)
	})

	handle("DELETE /api/v1/mail/drafts/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailDraftID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		return nil, s.mailService().DeleteDraft(r.Context(), ws, u.ID, id)
	})

	handle("POST /api/v1/mail/drafts/{id}/approve", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailDraftID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var in struct {
			Mode string `json:"mode"`
		}
		if err := decodeStrictJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().ApproveDraft(r.Context(), ws, u.ID, id, in.Mode)
	})

	handle("POST /api/v1/mail/drafts/{id}/reject", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := parseMailDraftID(r.PathValue("id"))
		if err != nil {
			return nil, err
		}
		var in struct {
			Reason string `json:"reason"`
		}
		if err := decodeOptionalJSON(r, &in); err != nil {
			return nil, err
		}
		return s.mailService().RejectDraft(r.Context(), ws, u.ID, id, in.Reason)
	})
}

func parseMailUID(raw string) (uint32, error) {
	v, err := strconv.ParseUint(strings.TrimSpace(raw), 10, 32)
	if err != nil || v == 0 {
		return 0, apperr.Invalid("uid", "must be a positive integer UID")
	}
	return uint32(v), nil
}

func parseMailDraftID(raw string) (uuid.UUID, error) {
	id, err := uuid.Parse(strings.TrimSpace(raw))
	if err != nil {
		return uuid.Nil, apperr.Invalid("id", "must be a valid UUID")
	}
	return id, nil
}

func decodeStrictJSON(r *http.Request, dst any) error {
	if r.Body == nil {
		return apperr.Invalid("body", "request body is required")
	}
	dec := json.NewDecoder(io.LimitReader(r.Body, 2<<20))
	if err := dec.Decode(dst); err != nil {
		return apperr.Invalid("body", "invalid JSON: %s", err.Error())
	}
	return nil
}

func decodeOptionalJSON(r *http.Request, dst any) error {
	if r.Body == nil {
		return nil
	}
	dec := json.NewDecoder(io.LimitReader(r.Body, 1<<20))
	if err := dec.Decode(dst); err != nil && !errors.Is(err, io.EOF) {
		return apperr.Invalid("body", "invalid JSON: %s", err.Error())
	}
	return nil
}
