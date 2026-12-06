package runner

import (
	"context"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/slides"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// Sweep ends idle chat segments, removes workspaces of runs that ended between
// turns, and runs periodic garbage-collection passes.
func (r *Runner) Sweep(ctx context.Context) {
	r.sweepFast(ctx)
	r.sweepGC(ctx)
}

// sweepFast handles state transitions and workspace cleanup that should settle
// within a minute even if an in-flight notification was missed.
func (r *Runner) sweepFast(ctx context.Context) {
	defer r.sweepPlaygrounds(ctx)
	defer r.advanceLearning(ctx)
	defer r.advanceResearch(ctx)
	defer r.advanceWorkflows(ctx)
	defer r.advanceChatTicketRuns(ctx)
	defer r.processMailTriage(ctx, time.Now())
	defer r.processSkillMining(ctx)
	r.expireIdleChats(ctx)
	ids, err := r.q().EndedRunsWithWorkspace(ctx, append([]uuid.UUID{}, r.otherBackend...))
	if err != nil {
		return
	}
	for _, id := range ids {
		// Only the backend holding a workspace can save and remove it.
		if has, err := r.Backend.HasWorkspace(ctx, id.String()); err == nil && !has {
			r.otherBackend = append(r.otherBackend, id)
			continue
		}
		r.warmSessions.evict(id)
		r.cleanup(ctx, id)
	}
}

// sweepGC runs low-frequency garbage collection (24h–90d TTLs) and periodic
// conversation-starter refreshes.
func (r *Runner) sweepGC(ctx context.Context) {
	defer r.sweepChatAttachments(ctx)
	defer r.sweepTemporaryChats(ctx)
	defer r.sweepChatVideos(ctx)
	defer r.sweepDeckBlobs(ctx)
	defer r.sweepLinkPreviews(ctx)
	defer r.refreshNixpkgsPins(ctx)
	defer r.pruneNixCacheLRU(ctx)
	r.refreshChatSuggestions(ctx, time.Now())
}

// TemporaryChatTTL is how long a temporary chat may sit idle before the sweep
// deletes it.
const TemporaryChatTTL = 24 * time.Hour

// sweepTemporaryChats deletes a batch of temporary chats idle for
// TemporaryChatTTL. Deleting goes through runs.Service so a chat is removed
// exactly as the person deleting it would.
func (r *Runner) sweepTemporaryChats(ctx context.Context) {
	if r.Scheduled == nil {
		return
	}
	cutoff := time.Now().Add(-TemporaryChatTTL)
	rows, err := r.q().ExpiredTemporaryChats(ctx, store.ExpiredTemporaryChatsParams{Cutoff: &cutoff, RowLimit: 50})
	if err != nil {
		r.Log.Warn("sweep temporary chats", "err", err)
		return
	}
	for _, row := range rows {
		if ctx.Err() != nil {
			return
		}
		if _, err := r.Scheduled.DeleteIdleTemporaryChat(ctx, row.WorkspaceID, row.ID, cutoff); err != nil {
			r.Log.Warn("delete temporary chat", "chat", row.ID, "err", err)
		}
	}
}

// StaleChatAttachmentAge is how long an upload may sit unsent (or detached by
// its chat's deletion) before the sweep deletes it and its object.
const StaleChatAttachmentAge = 24 * time.Hour

// sweepChatAttachments deletes a batch of stale uploads: the rows first, so
// one can't be bound to a message after its object is gone. An object whose
// delete fails is logged and left behind.
func (r *Runner) sweepChatAttachments(ctx context.Context) {
	if r.Attachments == nil {
		return
	}
	keys, err := r.q().DeleteStaleChatAttachments(ctx, store.DeleteStaleChatAttachmentsParams{Cutoff: time.Now().Add(-StaleChatAttachmentAge), RowLimit: 200})
	if err != nil {
		r.Log.Warn("sweep chat attachments", "err", err)
		return
	}
	for _, k := range keys {
		if err := r.Attachments.Delete(ctx, r.Cfg.AttachmentBucket, k); err != nil {
			r.Log.Warn("delete chat attachment object", "key", k, "err", err)
		}
	}
}

// sweepChatVideos removes a batch of videos whose chat was deleted, with the
// objects only they held (their frames, and their video unless the Library
// keeps it).
func (r *Runner) sweepChatVideos(ctx context.Context) {
	if r.Attachments == nil {
		return
	}
	keys, err := r.q().DeleteDetachedChatVideoJobs(ctx, 50)
	if err != nil {
		r.Log.Warn("sweep chat videos", "err", err)
		return
	}
	audio, err := r.q().DeleteDetachedChatAudioJobs(ctx, 50)
	if err != nil {
		r.Log.Warn("sweep chat audio", "err", err)
	}
	for _, k := range append(keys, audio...) {
		if err := r.Attachments.Delete(ctx, r.Cfg.AttachmentBucket, k); err != nil {
			r.Log.Warn("delete chat video object", "key", k, "err", err)
		}
	}
}

// sweepDeckBlobs deletes a batch of Slides image blobs no deck uses any more
// (slides.SweepBlobs). A failed delete is logged and retried by a later sweep.
func (r *Runner) sweepDeckBlobs(ctx context.Context) {
	if r.Attachments == nil {
		return
	}
	if _, err := slides.SweepBlobs(ctx, r.Pool, r.Attachments, r.Cfg.AttachmentBucket, time.Now().Add(-slides.BlobSweepDelay), 100); err != nil {
		r.Log.Warn("sweep deck blobs", "err", err)
	}
}

// StaleLinkPreviewAge is how long a fetched preview is kept. A reply opened
// after that just fetches its card again.
const StaleLinkPreviewAge = 90 * 24 * time.Hour

// sweepLinkPreviews retires a batch of old link previews and their images.
func (r *Runner) sweepLinkPreviews(ctx context.Context) {
	if r.Attachments == nil {
		return
	}
	keys, err := r.q().DeleteStaleLinkPreviews(ctx, store.DeleteStaleLinkPreviewsParams{Before: time.Now().Add(-StaleLinkPreviewAge), RowLimit: 100})
	if err != nil {
		r.Log.Warn("sweep link previews", "err", err)
		return
	}
	for _, k := range keys {
		if k == "" {
			continue
		}
		if err := r.Attachments.Delete(ctx, r.Cfg.AttachmentBucket, k); err != nil {
			r.Log.Warn("delete link preview object", "key", k, "err", err)
		}
	}
}
