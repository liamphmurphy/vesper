package runs

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	MaxHandoffDiffBytes   = 64 << 10
	maxHandBackNoteRunes  = 8000
)

// DevSessionEditedFile summarizes one file modified by the person while stepped
// into a chat run's microVM workspace.
type DevSessionEditedFile struct {
	Path      string `json:"path"`
	Additions int    `json:"additions"`
	Deletions int    `json:"deletions"`
	Status    string `json:"status"` // added, modified, deleted, untracked
}

// DevSessionView combines the persisted chat_dev_sessions row (if any) with
// whether the chat currently has a run or attached repository that Step Into
// Run can mount.
type DevSessionView struct {
	Session   store.ChatDevSession
	Available bool
	HasRow    bool
}

// HandBackInput configures handing control back from /dev to the persona.
type HandBackInput struct {
	Message  string
	Revert   bool
	RunGates bool
}

// HandBackPayload is persisted in chat_dev_sessions.action_payload for the
// runner worker to consume when executing hand_back or revert.
type HandBackPayload struct {
	Message  string `json:"message,omitempty"`
	RunGates bool   `json:"run_gates,omitempty"`
}

// ParseDevSessionEditedFiles decodes the JSONB edited_files array safely.
func ParseDevSessionEditedFiles(raw []byte) []DevSessionEditedFile {
	if len(raw) == 0 {
		return []DevSessionEditedFile{}
	}
	var out []DevSessionEditedFile
	if err := json.Unmarshal(raw, &out); err != nil || out == nil {
		return []DevSessionEditedFile{}
	}
	return out
}

// ParseGitNumstatAndStatus builds a deterministic list of human-edited files
// from `git diff --numstat` and `git status --porcelain` outputs.
func ParseGitNumstatAndStatus(numstat, porcelain string) []DevSessionEditedFile {
	byPath := map[string]*DevSessionEditedFile{}
	order := []string{}
	ensure := func(p string) *DevSessionEditedFile {
		if f, ok := byPath[p]; ok {
			return f
		}
		f := &DevSessionEditedFile{Path: p, Status: "modified"}
		byPath[p] = f
		order = append(order, p)
		return f
	}
	for _, line := range strings.Split(numstat, "\n") {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		parts := strings.Split(line, "\t")
		if len(parts) < 3 {
			continue
		}
		add, _ := strconv.Atoi(parts[0])
		del, _ := strconv.Atoi(parts[1])
		p := strings.TrimSpace(parts[len(parts)-1])
		if p == "" {
			continue
		}
		f := ensure(p)
		f.Additions += add
		f.Deletions += del
	}
	for _, raw := range strings.Split(porcelain, "\n") {
		if len(raw) < 4 {
			continue
		}
		code := raw[:2]
		p := strings.TrimSpace(raw[3:])
		if idx := strings.Index(p, " -> "); idx >= 0 {
			p = strings.TrimSpace(p[idx+4:])
		}
		p = strings.Trim(p, `"`)
		if p == "" || strings.HasPrefix(p, ".vesper-run/") {
			continue
		}
		f := ensure(p)
		switch {
		case code == "??":
			f.Status = "untracked"
		case strings.Contains(code, "A"):
			f.Status = "added"
		case strings.Contains(code, "D"):
			f.Status = "deleted"
		default:
			f.Status = "modified"
		}
	}
	out := make([]DevSessionEditedFile, 0, len(order))
	for _, p := range order {
		out = append(out, *byPath[p])
	}
	return out
}

// FormatHumanEditsHandoff produces the concise, vendor-agnostic handoff message
// posted to the chat when the person hands back from Step Into Run.
func FormatHumanEditsHandoff(baseSha string, files []DevSessionEditedFile, diff string, userNote string, runGates bool) string {
	var b strings.Builder
	shortSha := baseSha
	if len(shortSha) > 7 {
		shortSha = shortSha[:7]
	}
	if shortSha != "" {
		fmt.Fprintf(&b, "[Handed back from Step Into Run (/dev) · base %s]\n", shortSha)
	} else {
		b.WriteString("[Handed back from Step Into Run (/dev)]\n")
	}
	if len(files) > 0 {
		adds, dels := 0, 0
		names := make([]string, 0, len(files))
		for _, f := range files {
			adds += f.Additions
			dels += f.Deletions
			names = append(names, fmt.Sprintf("`%s` (+%d −%d)", f.Path, f.Additions, f.Deletions))
		}
		fmt.Fprintf(&b, "Manual edits synced (%d files, +%d −%d): %s\n", len(files), adds, dels, strings.Join(names, ", "))
		b.WriteString("Call `sync_workspace_edits` if you need the full unified diff before editing further.\n")
	} else {
		b.WriteString("No uncommitted file edits were made in `/dev`.\n")
	}
	if note := strings.TrimSpace(userNote); note != "" {
		b.WriteString("\n")
		b.WriteString(note)
	}
	if runGates {
		b.WriteString("\n\nPlease commit any remaining changes and run `run_pr_gates` to verify.")
	}
	if len(files) > 0 && strings.TrimSpace(diff) != "" && len(diff) <= 4000 {
		b.WriteString("\n\n```diff\n")
		b.WriteString(strings.TrimRight(diff, "\n"))
		b.WriteString("\n```")
	}
	return strings.TrimSpace(b.String())
}

func resolveChatDevTarget(ctx context.Context, q *store.Queries, chat store.ChatSession, requestedRepo string) (repoURL, repoDir, branch string, available bool, err error) {
	repos, err := q.ChatRepositories(ctx, chat.ID)
	if err != nil {
		return "", "", "", false, err
	}
	requestedRepo = strings.TrimSpace(requestedRepo)
	var chosen *store.ChatRepository
	if requestedRepo != "" {
		for i := range repos {
			if repos[i].RepoUrl == requestedRepo {
				chosen = &repos[i]
				break
			}
		}
	}
	if chosen == nil && chat.RepoUrl != nil && *chat.RepoUrl != "" {
		for i := range repos {
			if repos[i].RepoUrl == *chat.RepoUrl {
				chosen = &repos[i]
				break
			}
		}
	}
	if chosen == nil && len(repos) > 0 {
		chosen = &repos[0]
	}
	if chosen != nil {
		repoURL = chosen.RepoUrl
		repoDir = chosen.Directory
	} else if chat.RepoUrl != nil {
		repoURL = *chat.RepoUrl
	}
	if reviews, rerr := q.ChatCodeReviews(ctx, chat.ID); rerr == nil {
		for _, cr := range reviews {
			if (repoURL == "" || cr.RepoUrl == repoURL) && cr.Branch != nil && *cr.Branch != "" {
				branch = *cr.Branch
				break
			}
		}
	}
	available = chat.CurrentRunID != nil && !chat.Archived && chat.ParentChatID == nil
	return repoURL, repoDir, branch, available, nil
}

// GetChatDevSession returns the chat's current Step Into Run co-editing state.
func (s *Service) GetChatDevSession(ctx context.Context, ws, user, chatID uuid.UUID) (DevSessionView, error) {
	q := store.New(s.Pool)
	chat, err := readOwnChat(ctx, q, ws, user, chatID)
	if err != nil {
		return DevSessionView{}, err
	}
	repoURL, repoDir, branch, available, err := resolveChatDevTarget(ctx, q, chat, "")
	if err != nil {
		return DevSessionView{}, err
	}
	row, err := q.GetChatDevSession(ctx, chat.ID)
	if errors.Is(err, pgx.ErrNoRows) {
		return DevSessionView{
			Session: store.ChatDevSession{
				ChatID:      chat.ID,
				WorkspaceID: ws,
				UserID:      user,
				RunID:       chat.CurrentRunID,
				RepoUrl:     repoURL,
				RepoDir:     repoDir,
				Branch:      branch,
				State:       "stopped",
				EditedFiles: []byte("[]"),
				UpdatedAt:   time.Now().UTC(),
			},
			Available: available,
			HasRow:    false,
		}, nil
	}
	if err != nil {
		return DevSessionView{}, err
	}
	if row.RepoUrl == "" {
		row.RepoUrl = repoURL
	}
	if row.RepoDir == "" {
		row.RepoDir = repoDir
	}
	if row.Branch == "" {
		row.Branch = branch
	}
	return DevSessionView{Session: row, Available: available, HasRow: true}, nil
}

// AttachChatDevSession queues attaching /dev (Nix + LazyVim + tmux) directly to
// the chat's live microVM workspace. If a reply turn is running, it pauses the
// turn cleanly at a safe boundary so human and agent edits never collide.
func (s *Service) AttachChatDevSession(ctx context.Context, ws, user, chatID uuid.UUID, repoURL string) (DevSessionView, error) {
	var view DevSessionView
	err := s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		if chat.Archived {
			return apperr.Conflict("archived chats cannot attach a dev session")
		}
		if chat.ParentChatID != nil {
			return apperr.Conflict("aside threads share their parent workspace; step into the parent chat instead")
		}
		if chat.CurrentRunID == nil {
			return apperr.Conflict("send a message first so this chat has a workspace microVM to attach to")
		}
		if chat.State == "running" {
			if _, _, _, err := stopChatTurn(ctx, q, chat); err != nil {
				return err
			}
		}
		rURL, rDir, branch, _, err := resolveChatDevTarget(ctx, q, chat, repoURL)
		if err != nil {
			return err
		}
		step := "Pausing turn and attaching microVM PTY"
		action := "attach"
		row, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
			ChatID:        chat.ID,
			WorkspaceID:   ws,
			UserID:        user,
			RunID:         chat.CurrentRunID,
			RepoUrl:       rURL,
			RepoDir:       rDir,
			Branch:        branch,
			State:         "attaching",
			Action:        &action,
			ActionPayload: []byte("{}"),
			Step:          &step,
		})
		if err != nil {
			return err
		}
		if _, err := q.BumpChatRevision(ctx, chat.ID); err != nil {
			return err
		}
		view = DevSessionView{Session: row, Available: true, HasRow: true}
		return nil
	})
	return view, err
}

// HandBackChatDevSession queues computing the human-authored diff (or reverting
// manual edits since base_sha), detaching the PTY, and optionally resuming the
// chat with the synced edits.
func (s *Service) HandBackChatDevSession(ctx context.Context, ws, user, chatID uuid.UUID, in HandBackInput) (DevSessionView, error) {
	in.Message = strings.TrimSpace(in.Message)
	if len([]rune(in.Message)) > maxHandBackNoteRunes {
		return DevSessionView{}, apperr.Invalid("message", "must be at most 8000 characters")
	}
	var view DevSessionView
	err := s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		existing, err := q.GetChatDevSession(ctx, chat.ID)
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.Conflict("no active Step Into Run session for this chat")
		}
		if err != nil {
			return err
		}
		if existing.State != "attached" && existing.State != "attaching" {
			return apperr.Conflict("Step Into Run session is not attached")
		}
		action := "hand_back"
		step := "Syncing manual edits and detaching PTY"
		if in.Revert {
			action = "revert"
			step = "Reverting manual edits back to checkpoint"
		}
		payloadBytes, err := json.Marshal(HandBackPayload{Message: in.Message, RunGates: in.RunGates})
		if err != nil {
			return err
		}
		row, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
			ChatID:        chat.ID,
			WorkspaceID:   ws,
			UserID:        user,
			RunID:         existing.RunID,
			RepoUrl:       existing.RepoUrl,
			RepoDir:       existing.RepoDir,
			Branch:        existing.Branch,
			State:         "handing_back",
			Action:        &action,
			ActionPayload: payloadBytes,
			Step:          &step,
		})
		if err != nil {
			return err
		}
		if _, err := q.BumpChatRevision(ctx, chat.ID); err != nil {
			return err
		}
		view = DevSessionView{Session: row, Available: chat.CurrentRunID != nil, HasRow: true}
		return nil
	})
	return view, err
}

// DetachChatDevSession closes the Step Into Run PTY without discarding edits or
// starting a follow-up turn.
func (s *Service) DetachChatDevSession(ctx context.Context, ws, user, chatID uuid.UUID) (DevSessionView, error) {
	var view DevSessionView
	err := s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		existing, err := q.GetChatDevSession(ctx, chat.ID)
		if errors.Is(err, pgx.ErrNoRows) {
			rURL, rDir, branch, avail, rerr := resolveChatDevTarget(ctx, q, chat, "")
			if rerr != nil {
				return rerr
			}
			view = DevSessionView{
				Session: store.ChatDevSession{
					ChatID:      chat.ID,
					WorkspaceID: ws,
					UserID:      user,
					RunID:       chat.CurrentRunID,
					RepoUrl:     rURL,
					RepoDir:     rDir,
					Branch:      branch,
					State:       "stopped",
					EditedFiles: []byte("[]"),
					UpdatedAt:   time.Now().UTC(),
				},
				Available: avail,
			}
			return nil
		}
		if err != nil {
			return err
		}
		action := "detach"
		step := "Detaching PTY"
		row, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
			ChatID:        chat.ID,
			WorkspaceID:   ws,
			UserID:        user,
			RunID:         existing.RunID,
			RepoUrl:       existing.RepoUrl,
			RepoDir:       existing.RepoDir,
			Branch:        existing.Branch,
			State:         "stopped",
			Action:        &action,
			ActionPayload: []byte("{}"),
			Step:          &step,
		})
		if err != nil {
			return err
		}
		if _, err := q.BumpChatRevision(ctx, chat.ID); err != nil {
			return err
		}
		view = DevSessionView{Session: row, Available: chat.CurrentRunID != nil, HasRow: true}
		return nil
	})
	return view, err
}
