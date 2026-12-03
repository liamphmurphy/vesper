package httpapi

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/ingestguard"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

const automationWebhookPrefix = "/api/v1/webhooks/triggers/"

// automationsRoutes mounts event-driven automation trigger, event log, template,
// and secret-authenticated webhook endpoints:
//   - GET    /api/v1/automations/triggers
//   - POST   /api/v1/automations/triggers
//   - PATCH  /api/v1/automations/triggers/{id}
//   - DELETE /api/v1/automations/triggers/{id}
//   - POST   /api/v1/automations/triggers/{id}/rotate-secret
//   - POST   /api/v1/automations/triggers/{id}/test
//   - GET    /api/v1/automations/events
//   - GET    /api/v1/automations/templates
//   - POST   /api/v1/automations/templates/{slug}/install
//   - POST   /api/v1/webhooks/triggers/{id}  (secret-authenticated, no session cookie)
func (s *Server) automationsRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/automations/triggers", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		items, err := s.Runs.ListTriggers(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"triggers": items})
	})

	mux.HandleFunc("POST /api/v1/automations/triggers", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body runs.TriggerCreateInput
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		trig, secret, err := s.Runs.CreateTrigger(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusCreated)
		resp := map[string]any{"trigger": trig}
		if secret != "" {
			resp["webhook_secret"] = secret
		}
		_ = json.NewEncoder(w).Encode(resp)
	})

	mux.HandleFunc("PATCH /api/v1/automations/triggers/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body runs.TriggerUpdateInput
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		trig, err := s.Runs.UpdateTrigger(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, trig)
	})

	mux.HandleFunc("DELETE /api/v1/automations/triggers/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.Runs.DeleteTrigger(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("POST /api/v1/automations/triggers/{id}/rotate-secret", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		trig, secret, err := s.Runs.RotateTriggerSecret(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"trigger":        trig,
			"webhook_secret": secret,
		})
	})

	mux.HandleFunc("POST /api/v1/automations/triggers/{id}/test", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body struct {
			Payload map[string]any `json:"payload"`
			DryRun  *bool          `json:"dry_run"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		dryRun := true
		if body.DryRun != nil {
			dryRun = *body.DryRun
		}
		res, err := s.Runs.TestTrigger(r.Context(), ws, u.ID, id, body.Payload, dryRun)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, res)
	})

	mux.HandleFunc("GET /api/v1/automations/events", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var triggerID *uuid.UUID
		if raw := strings.TrimSpace(r.URL.Query().Get("trigger_id")); raw != "" {
			parsed, err := uuid.Parse(raw)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("trigger_id", "must be a UUID"))
				return
			}
			triggerID = &parsed
		}
		limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
		items, err := s.Runs.ListAutomationEvents(r.Context(), ws, u.ID, triggerID, limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"events": items})
	})

	mux.HandleFunc("GET /api/v1/automations/templates", func(w http.ResponseWriter, r *http.Request) {
		writeSemanticJSON(w, map[string]any{"templates": runs.AutomationTemplates()})
	})

	mux.HandleFunc("POST /api/v1/automations/templates/{slug}/install", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		slug := strings.TrimSpace(r.PathValue("slug"))
		var body struct {
			SpaceID *uuid.UUID `json:"space_id"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		wf, trig, err := s.Runs.InstallAutomationTemplate(r.Context(), ws, u.ID, slug, body.SpaceID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		wfView, err := s.toWorkflow(r.Context(), wf)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusCreated)
		_ = json.NewEncoder(w).Encode(map[string]any{
			"workflow": wfView,
			"trigger":  trig,
		})
	})

	// Secret-authenticated inbound local/Tailscale webhook endpoint.
	mux.HandleFunc("POST /api/v1/webhooks/triggers/{id}", func(w http.ResponseWriter, r *http.Request) {
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		secret := strings.TrimSpace(r.Header.Get("X-Vesper-Webhook-Secret"))
		if secret == "" {
			if authz := strings.TrimSpace(r.Header.Get("Authorization")); strings.HasPrefix(strings.ToLower(authz), "bearer ") {
				secret = strings.TrimSpace(authz[7:])
			}
		}
		if secret == "" {
			writeError(w, http.StatusUnauthorized, "unauthorized", "missing X-Vesper-Webhook-Secret header", "")
			return
		}
		var payload map[string]any
		_ = json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&payload)
		if guard := ingestguard.ScanJSON(ingestguard.SurfaceTrigger, payload); guard.Blocked {
			writeError(w, http.StatusUnprocessableEntity, "ingest_guard_blocked", guard.ErrorMessage(), "")
			return
		}
		dedupKey := strings.TrimSpace(r.Header.Get("X-Vesper-Dedup-Key"))
		res, err := s.Runs.TriggerByWebhook(r.Context(), id, secret, dedupKey, payload)
		if err != nil {
			if strings.Contains(err.Error(), "invalid webhook secret") {
				writeError(w, http.StatusUnauthorized, "unauthorized", "invalid webhook secret", "")
				return
			}
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, res)
	})
}

// wireAutomationHooks connects cross-app vertical callbacks (wiki, mail, recordings)
// to s.Runs.EmitEvent so events trigger matching published workflows automatically.
func (s *Server) wireAutomationHooks() {
	if s.Runs == nil {
		return
	}
	if s.Wiki != nil && s.Wiki.OnPageSaved == nil {
		s.Wiki.OnPageSaved = func(ctx context.Context, ev wiki.PageSavedEvent) {
			uid := ev.UserID
			_, _ = s.Runs.EmitEvent(ctx, runs.AutomationEventInput{
				WorkspaceID: ev.WorkspaceID,
				UserID:      &uid,
				Kind:        runs.TriggerKnowledgeUpdated,
				DedupKey:    fmt.Sprintf("page:%s:%s", ev.PageID, ev.VersionID),
				Summary:     fmt.Sprintf("Knowledge page saved: %s (%s)", ev.Title, ev.Path),
				Payload: map[string]any{
					"page_id":    ev.PageID.String(),
					"version_id": ev.VersionID.String(),
					"path":       ev.Path,
					"title":      ev.Title,
					"tags":       strings.Join(ev.Tags, ", "),
					"note":       ev.Note,
				},
			})
		}
	}
	if s.Mail != nil && s.Mail.OnMailTriaged == nil {
		s.Mail.OnMailTriaged = func(ctx context.Context, ev mail.MailTriagedEvent) {
			uid := ev.UserID
			_, _ = s.Runs.EmitEvent(ctx, runs.AutomationEventInput{
				WorkspaceID: ev.WorkspaceID,
				UserID:      &uid,
				Kind:        runs.TriggerMailMatched,
				DedupKey:    fmt.Sprintf("mail:%s", ev.LogID),
				Untrusted:   true,
				Summary:     fmt.Sprintf("Mail triaged (%s -> %s): %s", ev.Action, ev.TargetFolder, ev.Subject),
				Payload: map[string]any{
					"log_id":        ev.LogID.String(),
					"account_id":    ev.AccountID.String(),
					"from_email":    ev.FromEmail,
					"from_name":     ev.FromName,
					"subject":       ev.Subject,
					"source_folder": ev.SourceFolder,
					"target_folder": ev.TargetFolder,
					"action":        ev.Action,
					"tier":          ev.Tier,
					"reason":        ev.Reason,
					"dry_run":       ev.DryRun,
				},
			})
		}
	}
}

func (s *Server) onRecordingReadyHook(ctx context.Context, rec recordings.Recording) {
	if s.Runs == nil {
		return
	}
	uid := rec.UserID
	_, _ = s.Runs.EmitEvent(ctx, runs.AutomationEventInput{
		WorkspaceID: rec.WorkspaceID,
		UserID:      &uid,
		Kind:        runs.TriggerRecordingFinished,
		DedupKey:    fmt.Sprintf("recording:%s", rec.ID),
		Summary:     fmt.Sprintf("Meeting recording ready: %s (%dm)", rec.Title, max(int64(1), rec.DurationMS/60000)),
		Payload: map[string]any{
			"recording_id": rec.ID.String(),
			"title":        rec.Title,
			"source_kind":  rec.SourceKind,
			"duration_ms":  rec.DurationMS,
			"duration_sec": rec.DurationMS / 1000,
			"summary":      rec.SummaryMD,
			"transcript":   rec.TranscriptText,
		},
	})
}
