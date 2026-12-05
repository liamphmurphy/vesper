package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"golang.org/x/net/websocket"

	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (r *Runner) logWarn(msg string, args ...any) {
	if r.Log != nil {
		r.Log.Warn(msg, args...)
	}
}

func (r *Runner) runPTYBackend() (RunPTYBackend, bool) {
	rb, ok := r.Backend.(RunPTYBackend)
	return rb, ok
}

// InitChatDevSessions clears stale Step Into Run PTY ports left over from an
// earlier runner process so the UI never tries to dial a dead port.
func (r *Runner) InitChatDevSessions(ctx context.Context) {
	pb, ok := r.Backend.(PlaygroundBackend)
	if !ok {
		return
	}
	if err := r.q().StopStackChatDevSessions(ctx, refOf(pb.StackName())); err != nil && ctx.Err() == nil {
		r.Log.Warn("step into run: reset stack state", "err", err)
	}
}

func (r *Runner) tickChatDevSession(ctx context.Context) {
	if _, ok := r.runPTYBackend(); !ok {
		return
	}
	if !r.chatDevBusy.CompareAndSwap(false, true) {
		return
	}
	r.wg.Add(1)
	go func() {
		defer r.wg.Done()
		defer r.chatDevBusy.Store(false)
		var stack *string
		if pb, ok := r.Backend.(PlaygroundBackend); ok {
			s := pb.StackName()
			stack = &s
		}
		row, err := r.q().ClaimChatDevSessionAction(ctx, store.ClaimChatDevSessionActionParams{
			RunnerID: &r.Cfg.ID,
			Stack:    stack,
		})
		if err == nil {
			r.runChatDevSessionAction(ctx, row)
			return
		}
		if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
			r.Log.Warn("step into run: claim action", "err", err)
			return
		}
		// Refresh live human-edit summaries for attached sessions every ~3s.
		now := time.Now().Unix()
		last := r.chatDevPollAt.Load()
		if now-last >= 3 && r.chatDevPollAt.CompareAndSwap(last, now) {
			r.refreshAttachedChatDevSessions(ctx, stack)
		}
	}()
}

func (r *Runner) runChatDevSessionAction(ctx context.Context, row store.ClaimChatDevSessionActionRow) {
	rb, ok := r.runPTYBackend()
	if !ok {
		return
	}
	action := ""
	if row.ClaimedAction != nil {
		action = *row.ClaimedAction
	}
	portKey := chatDevPortKey(row.ChatID)
	fail := func(msg string) {
		r.releaseChatDevPort(portKey)
		if _, err := r.q().UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
			ChatID: row.ChatID,
			State:  "error",
			Error:  &msg,
		}); err != nil {
			r.Log.Warn("step into run: save error state", "chat", row.ChatID, "err", err)
		}
	}

	if action == "detach" {
		r.releaseChatDevPort(portKey)
		if _, err := r.q().UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
			ChatID: row.ChatID,
			State:  "stopped",
		}); err != nil {
			r.Log.Warn("step into run: save detach state", "chat", row.ChatID, "err", err)
		}
		return
	}

	if row.RunID == nil {
		fail("This chat has no active run microVM to attach to.")
		return
	}
	runID := row.RunID.String()

	switch action {
	case "attach":
		baseSha, branch, files := r.inspectRunGit(ctx, rb, runID, row.RepoDir)
		filesJSON, _ := json.Marshal(files)
		port, ok := r.acquireChatDevPort(portKey, runID, row.RepoDir)
		if !ok {
			fail("No free terminal port available in RUNNER_PLAYGROUND_PORTS.")
			return
		}
		p32 := int32(port)
		if _, err := r.q().UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
			ChatID:        row.ChatID,
			State:         "attached",
			Port:          &p32,
			BaseSha:       baseSha,
			Branch:        branch,
			IncCheckpoint: true,
			EditedFiles:   filesJSON,
		}); err != nil {
			r.Log.Warn("step into run: save attached state", "chat", row.ChatID, "err", err)
		}

	case "revert":
		script := "git checkout -- . 2>/dev/null || true; git clean -fd -e .vesper-run 2>/dev/null || true"
		if out, code, err := rb.ExecRunGit(ctx, runID, row.RepoDir, script); err != nil || code != 0 {
			fail(fmt.Sprintf("Could not revert edits: %v %s", err, strings.TrimSpace(out)))
			return
		}
		_, branch, files := r.inspectRunGit(ctx, rb, runID, row.RepoDir)
		filesJSON, _ := json.Marshal(files)
		var portPtr *int32
		if row.Port != nil {
			portPtr = row.Port
		} else if p, ok := r.acquireChatDevPort(portKey, runID, row.RepoDir); ok {
			p32 := int32(p)
			portPtr = &p32
		}
		if _, err := r.q().UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
			ChatID:      row.ChatID,
			State:       "attached",
			Port:        portPtr,
			Branch:      branch,
			EditedFiles: filesJSON,
		}); err != nil {
			r.Log.Warn("step into run: save post-revert state", "chat", row.ChatID, "err", err)
		}

	case "hand_back":
		var payload runs.HandBackPayload
		_ = json.Unmarshal(row.ActionPayload, &payload)

		_, branch, files := r.inspectRunGit(ctx, rb, runID, row.RepoDir)
		diffOut, _, _ := rb.ExecRunGit(ctx, runID, row.RepoDir, "git diff --no-color")
		if len(diffOut) > runs.MaxHandoffDiffBytes {
			diffOut = diffOut[:runs.MaxHandoffDiffBytes] + "\n... [diff truncated]\n"
		}
		filesJSON, _ := json.Marshal(files)
		r.releaseChatDevPort(portKey)

		if _, err := r.q().UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
			ChatID:          row.ChatID,
			State:           "stopped",
			Branch:          branch,
			EditedFiles:     filesJSON,
			LastHandoffDiff: &diffOut,
			MarkHandoff:     true,
		}); err != nil {
			r.Log.Warn("step into run: save hand_back state", "chat", row.ChatID, "err", err)
		}

		// Resume the chat turn cleanly with the human handoff summary when requested.
		if payload.Message != "" || payload.RunGates || len(files) > 0 {
			body := runs.FormatHumanEditsHandoff(row.BaseSha, files, diffOut, payload.Message, payload.RunGates)
			svc := &runs.Service{Pool: r.Pool}
			if _, err := svc.PostChatMessage(ctx, row.WorkspaceID, row.UserID, row.ChatID, runs.ChatMessageInput{
				Body: body,
			}); err != nil {
				r.logWarn("step into run: resume chat after hand_back", "chat", row.ChatID, "err", err)
			}
		}
	}
}

func (r *Runner) inspectRunGit(ctx context.Context, rb RunPTYBackend, runID, repoDir string) (headSha, branch string, files []runs.DevSessionEditedFile) {
	headOut, _, _ := rb.ExecRunGit(ctx, runID, repoDir, "git rev-parse HEAD 2>/dev/null || true")
	headSha = strings.TrimSpace(headOut)
	branchOut, _, _ := rb.ExecRunGit(ctx, runID, repoDir, "git rev-parse --abbrev-ref HEAD 2>/dev/null || true")
	branch = strings.TrimSpace(branchOut)
	numstatOut, _, _ := rb.ExecRunGit(ctx, runID, repoDir, "git diff --numstat 2>/dev/null || true")
	porcelainOut, _, _ := rb.ExecRunGit(ctx, runID, repoDir, "git status --porcelain 2>/dev/null || true")
	files = runs.ParseGitNumstatAndStatus(numstatOut, porcelainOut)
	return headSha, branch, files
}

func (r *Runner) refreshAttachedChatDevSessions(ctx context.Context, stack *string) {
	rb, ok := r.runPTYBackend()
	if !ok {
		return
	}
	rows, err := r.q().ListAttachedChatDevSessions(ctx, stack)
	if err != nil {
		return
	}
	for _, row := range rows {
		if row.RunID == nil {
			continue
		}
		_, branch, files := r.inspectRunGit(ctx, rb, row.RunID.String(), row.RepoDir)
		filesJSON, _ := json.Marshal(files)
		if string(filesJSON) == string(row.EditedFiles) && (branch == "" || branch == row.Branch) {
			continue
		}
		if err := r.q().UpdateChatDevSessionEdits(ctx, store.UpdateChatDevSessionEditsParams{
			ChatID:      row.ChatID,
			EditedFiles: filesJSON,
			Column3:     branch,
		}); err != nil && ctx.Err() == nil {
			r.Log.Warn("step into run: refresh edits", "chat", row.ChatID, "err", err)
		}
	}
}

// chatDevPortKey namespaces chat dev session ports away from workspace-level
// dev workspaces and chat playgrounds inside the shared gateway port map.
func chatDevPortKey(chatID uuid.UUID) uuid.UUID {
	return uuid.NewSHA1(uuid.NameSpaceOID, []byte("vesper-chat-dev:"+chatID.String()))
}

func (r *Runner) acquireChatDevPort(portKey uuid.UUID, runID, repoDir string) (int, bool) {
	if r.playgrounds == nil {
		return 0, false
	}
	handler := r.chatDevSessionHandler(runID, repoDir)
	r.playgrounds.mu.Lock()
	if p, ok := r.playgrounds.ports[portKey]; ok {
		r.playgrounds.mu.Unlock()
		r.playgrounds.gateway.RegisterCustomHandler(p, handler)
		return p, true
	}
	r.playgrounds.mu.Unlock()

	p, ok := r.playgrounds.take(portKey)
	if !ok {
		return 0, false
	}
	r.playgrounds.done(portKey)
	r.playgrounds.gateway.RegisterCustomHandler(p, handler)
	return p, true
}

func (r *Runner) releaseChatDevPort(portKey uuid.UUID) {
	if r.playgrounds == nil {
		return
	}
	r.playgrounds.mu.Lock()
	p, ok := r.playgrounds.ports[portKey]
	r.playgrounds.mu.Unlock()
	if ok {
		r.playgrounds.gateway.UnregisterCustomHandler(p)
		r.playgrounds.release(portKey)
	}
}

func (r *Runner) chatDevSessionHandler(runID, repoDir string) http.Handler {
	wsServer := websocket.Server{
		Handshake: func(_ *websocket.Config, _ *http.Request) error {
			return nil // origin and session checked below
		},
		Handler: func(ws *websocket.Conn) {
			defer ws.Close()
			rb, ok := r.runPTYBackend()
			if !ok {
				return
			}
			cols, _ := strconv.Atoi(ws.Request().URL.Query().Get("cols"))
			rows, _ := strconv.Atoi(ws.Request().URL.Query().Get("rows"))
			if cols <= 0 {
				cols = 120
			}
			if rows <= 0 {
				rows = 36
			}
			ctx, cancel := context.WithCancel(ws.Request().Context())
			defer cancel()
			pty, err := rb.OpenRunPTY(ctx, runID, repoDir, cols, rows)
			if err != nil {
				_, _ = ws.Write([]byte("\r\n[vesper] failed to attach run microVM terminal: " + err.Error() + "\r\n"))
				return
			}
			defer pty.Close()

			var wg sync.WaitGroup
			wg.Add(2)
			go func() {
				defer wg.Done()
				defer ws.Close()
				buf := make([]byte, 32*1024)
				for {
					n, rerr := pty.Read(buf)
					if n > 0 {
						if werr := websocket.Message.Send(ws, buf[:n]); werr != nil {
							return
						}
					}
					if rerr != nil {
						return
					}
				}
			}()
			go func() {
				defer wg.Done()
				defer pty.Close()
				for {
					var raw []byte
					if rerr := websocket.Message.Receive(ws, &raw); rerr != nil {
						return
					}
					if len(raw) > 0 && raw[0] == '{' {
						var ctrl struct {
							Type string `json:"type"`
							Cols int    `json:"cols"`
							Rows int    `json:"rows"`
						}
						if json.Unmarshal(raw, &ctrl) == nil && ctrl.Type == "resize" {
							_ = pty.Resize(ctx, ctrl.Cols, ctrl.Rows)
							continue
						}
					}
					if _, werr := pty.Write(raw); werr != nil && !errors.Is(werr, io.EOF) {
						return
					}
				}
			}()
			wg.Wait()
		},
	}

	return http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		if !slices.Contains(r.Cfg.Playgrounds.Origins, req.Header.Get("Origin")) {
			http.Error(w, "Forbidden", http.StatusForbidden)
			return
		}
		c, err := req.Cookie(auth.SessionCookie)
		if err != nil || c.Value == "" {
			http.Error(w, "Unauthorized", http.StatusUnauthorized)
			return
		}
		ok, err := auth.ValidSession(req.Context(), r.q(), c.Value)
		if err != nil || !ok {
			http.Error(w, "Unauthorized", http.StatusUnauthorized)
			return
		}
		if req.URL.Path == "/ws" {
			wsServer.ServeHTTP(w, req)
			return
		}
		http.NotFound(w, req)
	})
}
