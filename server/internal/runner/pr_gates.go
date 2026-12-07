package runner

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/pushreq"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	prGateWorkerPoll        = 40 * time.Millisecond
	prGateOutputTailSize    = 4096
	prGateMaxScanFiles      = 32
	prGateMaxFileBytes      = 65536
	prGateMaxTotalBytes     = 512 * 1024
	prGateHistoryMaxEntries = 512
)

// prGateTier2Cache stores passing Tier 2 gate results produced by in-turn
// run_pr_gates executions so push staging at the end of the same turn can
// reuse them when the exact same clean commit and resolved gate commands are
// being verified. Scoped strictly to a single turn via runCtx.
type prGateTier2Cache struct {
	mu         sync.Mutex
	entries    map[string]prgates.GateResult
	selfChecks map[string]selfCheckRecord
}

// selfCheckRecord is the latest run_pr_gates pass for a branch this turn.
// unreusable says why its Tier 2 results were not cached, if they weren't.
type selfCheckRecord struct {
	summary    prgates.SelfCheck
	unreusable string
}

func newPRGateTier2Cache() *prGateTier2Cache {
	return &prGateTier2Cache{entries: make(map[string]prgates.GateResult), selfChecks: make(map[string]selfCheckRecord)}
}

func (c *prGateTier2Cache) putSelfCheck(branch string, rec selfCheckRecord) {
	if c == nil || branch == "" {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.selfChecks[branch] = rec
}

func (c *prGateTier2Cache) selfCheck(branch string) (selfCheckRecord, bool) {
	if c == nil || branch == "" {
		return selfCheckRecord{}, false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	rec, ok := c.selfChecks[branch]
	return rec, ok
}

func (c *prGateTier2Cache) get(key string) (prgates.GateResult, bool) {
	if c == nil || key == "" {
		return prgates.GateResult{}, false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	res, ok := c.entries[key]
	return res, ok
}

func (c *prGateTier2Cache) put(key string, res prgates.GateResult) {
	if c == nil || key == "" || res.Status != prgates.StatusPassed {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.entries[key] = res
}

type cachedTier2Entry struct {
	key string
	res prgates.GateResult
}

// cachedPRGateCmd records a single passing Tier 2 verification command so both
// same-turn staging and subsequent remediation turns can reuse passing commands
// whose when_changed inputs did not change.
type cachedPRGateCmd struct {
	headSHA       string
	baseSHA       string
	dir           string
	gateID        string
	source        string
	cmd           prgates.CommandSpec
	matchedPaths  []string
	affectedPaths []string
	sub           prgates.SubcommandResult
	fromRunTool   bool
}

type prGateCommandCache struct {
	mu      sync.Mutex
	order   []string
	entries map[string]cachedPRGateCmd
}

func newPRGateCommandCache() *prGateCommandCache {
	return &prGateCommandCache{entries: make(map[string]cachedPRGateCmd)}
}

func (c *prGateCommandCache) get(key string) (cachedPRGateCmd, bool) {
	if c == nil || key == "" {
		return cachedPRGateCmd{}, false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	v, ok := c.entries[key]
	return v, ok
}

func (c *prGateCommandCache) put(key string, entry cachedPRGateCmd) {
	if c == nil || key == "" || entry.sub.Status != prgates.StatusPassed {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if _, exists := c.entries[key]; !exists {
		c.order = append(c.order, key)
	}
	c.entries[key] = entry
	for len(c.entries) > prGateHistoryMaxEntries && len(c.order) > 0 {
		oldest := c.order[0]
		c.order = c.order[1:]
		delete(c.entries, oldest)
	}
}

func (r *Runner) prGateHistoryCache() *prGateCommandCache {
	r.prGateHistOnce.Do(func() {
		r.prGateHist = newPRGateCommandCache()
	})
	return r.prGateHist
}

func prGateSingleCommandKey(wsKey, dir, baseSHA, gateID, source string, cmd prgates.CommandSpec) string {
	if wsKey == "" || !commitRe.MatchString(baseSHA) || strings.TrimSpace(cmd.Run) == "" {
		return ""
	}
	payload := struct {
		WS      string              `json:"ws"`
		Dir     string              `json:"dir"`
		BaseSHA string              `json:"base_sha"`
		GateID  string              `json:"gate_id"`
		Source  string              `json:"source"`
		Cmd     prgates.CommandSpec `json:"cmd"`
	}{
		WS:      wsKey,
		Dir:     filepath.ToSlash(filepath.Clean(dir)),
		BaseSHA: baseSHA,
		GateID:  gateID,
		Source:  source,
		Cmd:     cmd,
	}
	b, err := json.Marshal(payload)
	if err != nil {
		return ""
	}
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func filterPathsForGlobs(globs, paths []string) []string {
	if len(paths) == 0 {
		return nil
	}
	var out []string
	for _, p := range paths {
		if len(globs) == 0 || prgates.MatchAnyGlob(globs, p) {
			out = append(out, p)
		}
	}
	slices.Sort(out)
	return out
}

func shortGateSHA(sha string) string {
	if len(sha) > 8 {
		return sha[:8]
	}
	return sha
}

type laneSignal struct {
	ch   chan struct{}
	once sync.Once
}

func newLaneSignal() *laneSignal { return &laneSignal{ch: make(chan struct{})} }
func (s *laneSignal) close()     { s.once.Do(func() { close(s.ch) }) }

func prGateTier2CommandKey(dir, baseSHA, headSHA, gateID, source string, cmds []prgates.CommandSpec, changedPaths []string) string {
	if !commitRe.MatchString(baseSHA) || !commitRe.MatchString(headSHA) || len(cmds) == 0 {
		return ""
	}
	sortedPaths := append([]string(nil), changedPaths...)
	slices.Sort(sortedPaths)
	payload := struct {
		Dir          string                `json:"dir"`
		BaseSHA      string                `json:"base_sha"`
		HeadSHA      string                `json:"head_sha"`
		GateID       string                `json:"gate_id"`
		Source       string                `json:"source"`
		Commands     []prgates.CommandSpec `json:"commands"`
		ChangedPaths []string              `json:"changed_paths"`
	}{
		Dir:          filepath.ToSlash(filepath.Clean(dir)),
		BaseSHA:      baseSHA,
		HeadSHA:      headSHA,
		GateID:       gateID,
		Source:       source,
		Commands:     cmds,
		ChangedPaths: sortedPaths,
	}
	b, err := json.Marshal(payload)
	if err != nil {
		return ""
	}
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func prGateTier2UnwiredKey(dir, baseSHA, headSHA string, testGlobs, ignoreGlobs, changedPaths []string) string {
	if !commitRe.MatchString(baseSHA) || !commitRe.MatchString(headSHA) {
		return ""
	}
	sortedPaths := append([]string(nil), changedPaths...)
	slices.Sort(sortedPaths)
	payload := struct {
		Dir          string   `json:"dir"`
		BaseSHA      string   `json:"base_sha"`
		HeadSHA      string   `json:"head_sha"`
		GateID       string   `json:"gate_id"`
		TestGlobs    []string `json:"test_globs"`
		IgnoreGlobs  []string `json:"ignore_globs"`
		ChangedPaths []string `json:"changed_paths"`
	}{
		Dir:          filepath.ToSlash(filepath.Clean(dir)),
		BaseSHA:      baseSHA,
		HeadSHA:      headSHA,
		GateID:       prgates.GateNoUnwiredExports,
		TestGlobs:    testGlobs,
		IgnoreGlobs:  ignoreGlobs,
		ChangedPaths: sortedPaths,
	}
	b, err := json.Marshal(payload)
	if err != nil {
		return ""
	}
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func reusedTier2Result(cached prgates.GateResult) prgates.GateResult {
	out := cached
	out.Reused = true
	out.TailLines = nil
	out.TailTotalLines = 0
	out.ActiveDetail = ""
	if len(cached.Subcommands) > 0 {
		out.Subcommands = append([]prgates.SubcommandResult(nil), cached.Subcommands...)
	}
	const tag = "(reused from run_pr_gates)"
	if out.Summary == "" {
		out.Summary = "Passed " + tag
	} else if !strings.Contains(out.Summary, tag) {
		out.Summary += " " + tag
	}
	return out
}

type prGateExecInput struct {
	RunID           uuid.UUID
	ChatID          uuid.UUID
	PushRequestID   *uuid.UUID
	UserID          uuid.UUID
	Policy          prgates.Policy
	PersonaName     string
	RepoURL         string
	Dir             string
	Branch          string
	BaseBranch      string
	BaseSHA         string
	HeadSHA         string
	Title           string
	Body            string
	Draft           bool
	GitToken        string
	Files           []prgates.DiffFile
	Staging         bool
	ReadBaseFile    func(ctx context.Context, relPath string) ([]byte, bool)
	ListBaseFiles   func(ctx context.Context) map[string][]byte
	ReadWorkdirFile func(ctx context.Context, relPath string) ([]byte, bool)
	// SkipReason is set when the person asked to skip the gates for this push;
	// Policy is then the reduced policy and SkippedGateIDs the gates it left out.
	SkipReason     string
	SkippedGateIDs []string

	// WorkflowsModified is the staging push's own finding that the commits
	// change .github/workflows/, on top of what Files shows.
	WorkflowsModified bool
}

// startPRGatesWorker claims queued pr_gate_jobs (infer_repo_gates, run_pr_gates)
// for a running turn and executes them in the credential-free workspace.
func (r *Runner) startPRGatesWorker(ctx context.Context, c runCtx, dir string) func() {
	if r.Pool == nil {
		return func() {}
	}
	wCtx, cancelAll := context.WithCancel(ctx)
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		q := r.q()
		for {
			if wCtx.Err() != nil {
				return
			}
			job, err := q.ClaimNextPRGateJob(wCtx, c.run.ID)
			if err != nil {
				if !errors.Is(err, pgx.ErrNoRows) && wCtx.Err() == nil {
					r.Log.Warn("claim pr gate job", "run", c.run.ID, "err", err)
				}
				if wCtx.Err() != nil {
					return
				}
				t := time.NewTimer(prGateWorkerPoll)
				select {
				case <-wCtx.Done():
					t.Stop()
					return
				case <-t.C:
				}
				continue
			}
			r.runPRGateJob(wCtx, c, job, dir)
		}
	}()

	return func() {
		cancelAll()
		wg.Wait()
		cctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		if err := r.q().CancelPendingPRGateJobsForRun(cctx, store.CancelPendingPRGateJobsForRunParams{
			RunID: c.run.ID,
			Error: "parent turn ended",
		}); err != nil {
			r.Log.Warn("cancel pending pr gate jobs", "run", c.run.ID, "err", err)
		}
	}
}

func (r *Runner) runPRGateJob(ctx context.Context, c runCtx, job store.PrGateJob, defaultDir string) {
	// Finalize with a fresh timeout at write time: the job itself can run for
	// minutes, so an entry-scoped controlTimeout (3s) expires before completion
	// and leaves pr_gate_jobs stuck in 'running' until the caller's poll timeout.
	fail := func(err error) {
		finCtx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		if ferr := r.q().FailPRGateJob(finCtx, store.FailPRGateJobParams{
			ID:    job.ID,
			Error: err.Error(),
		}); ferr != nil {
			r.Log.Warn("fail pr gate job", "job", job.ID, "err", ferr)
		}
	}

	var out any
	switch job.Op {
	case "infer":
		var params agentapi.PRGateInferJobParams
		if len(job.Params) > 0 {
			if err := json.Unmarshal(job.Params, &params); err != nil {
				fail(fmt.Errorf("invalid infer params: %w", err))
				return
			}
		}
		targetDir := params.Directory
		if targetDir == "" {
			targetDir = defaultDir
		}
		files := r.scanRepoGateFilesInWorkdir(ctx, c.run.ID, targetDir)
		inf := prgates.Infer(files)
		var savedStorage string
		var savedInternal prgates.RepoConfig
		if uid, err := uuid.Parse(params.UserID); err == nil && uid != uuid.Nil && strings.TrimSpace(params.Repository) != "" {
			if pol, perr := r.q().GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{
				UserID:  uid,
				RepoUrl: strings.TrimSpace(params.Repository),
			}); perr == nil {
				savedStorage = pol.GateStorage
				savedInternal = prgates.ParseRepoConfigJSON(pol.GateConfig)
			}
		}
		inf.ApplyStorageState(savedStorage, savedInternal)
		out = inf

	case "run":
		var params agentapi.PRGateRunJobParams
		if len(job.Params) > 0 {
			if err := json.Unmarshal(job.Params, &params); err != nil {
				fail(fmt.Errorf("invalid run params: %w", err))
				return
			}
		}
		targetDir := params.Directory
		if targetDir == "" {
			targetDir = defaultDir
		}
		uid, _ := uuid.Parse(params.UserID)
		report, err := r.runInTurnPRGates(ctx, c, uid, params, targetDir)
		if err != nil {
			fail(err)
			return
		}
		out = report

	default:
		fail(fmt.Errorf("unknown pr gate op %q", job.Op))
		return
	}

	raw, err := json.Marshal(out)
	if err != nil {
		fail(fmt.Errorf("marshal pr gate result: %w", err))
		return
	}
	finCtx, cancel := context.WithTimeout(context.Background(), controlTimeout)
	defer cancel()
	if err := r.q().CompletePRGateJob(finCtx, store.CompletePRGateJobParams{
		ID:     job.ID,
		Result: raw,
	}); err != nil {
		r.Log.Warn("complete pr gate job", "job", job.ID, "err", err)
	}
}

func (r *Runner) runInTurnPRGates(ctx context.Context, c runCtx, userID uuid.UUID, params agentapi.PRGateRunJobParams, dir string) (prgates.Report, error) {
	rc := inRepository(ctx, dir)
	runID := c.run.ID.String()

	branch := params.Branch
	if branch == "" {
		branch = r.gitLine(rc, runID, "rev-parse", "--abbrev-ref", "HEAD")
	}
	headSHA := ""
	if branch != "" && branch != "HEAD" {
		headSHA = r.gitLine(rc, runID, "rev-parse", "--verify", "-q", "refs/heads/"+branch)
	}
	if headSHA == "" {
		headSHA = r.gitLine(rc, runID, "rev-parse", "--verify", "-q", "HEAD")
	}
	baseSHA := r.gitLine(rc, runID, "merge-base", headSHA, "origin/HEAD")
	if baseSHA == "" {
		baseSHA = r.gitLine(rc, runID, "config", "--get", "vesper.base")
	}
	if baseSHA == "" {
		baseSHA = r.gitLine(rc, runID, "rev-parse", "--verify", "-q", "HEAD~1")
	}
	var chatID uuid.UUID
	if r.Pool != nil {
		if chat, cerr := r.q().ChatSessionForRun(ctx, &c.run.ID); cerr == nil {
			chatID = chat.ID
		}
	}

	var diffFiles []prgates.DiffFile
	if commitRe.MatchString(baseSHA) {
		numstat, numCut, numCode, numErr := r.gitCmd(rc, runID, nil, 1<<20, "diff", "--no-ext-diff", "--no-textconv", "-M", "--src-prefix=a/", "--dst-prefix=b/", "--numstat", "-z", baseSHA, "--")
		rawPatch, patchCut, patchCode, patchErr := r.gitCmd(rc, runID, nil, codeDiffReadLimit, "diff", "--no-ext-diff", "--no-textconv", "-M", "--src-prefix=a/", "--dst-prefix=b/", "-p", "--unified=3", baseSHA, "--")
		if numErr == nil && numCode == 0 && !numCut && patchErr == nil && patchCode == 0 {
			if parsed, perr := ParseCodeChanges(numstat, string(rawPatch), patchCut); perr == nil {
				diffFiles = codeChangesToDiffFiles(parsed)
			}
		}
		if len(diffFiles) == 0 && patchErr == nil && patchCode == 0 {
			diffFiles = prgates.ParseUnifiedDiff(string(rawPatch))
		}
	}

	readBase := func(ctx context.Context, relPath string) ([]byte, bool) {
		if !commitRe.MatchString(baseSHA) {
			return nil, false
		}
		b, _, code, err := r.gitCmd(inRepository(ctx, dir), runID, nil, prGateMaxFileBytes, "show", baseSHA+":"+relPath)
		if err != nil || code != 0 {
			return nil, false
		}
		return b, true
	}
	readWorkdir := func(ctx context.Context, relPath string) ([]byte, bool) {
		files := r.scanSpecificFilesInWorkdir(ctx, c.run.ID, dir, []string{relPath})
		b, ok := files[relPath]
		return b, ok
	}

	return r.executePRGates(ctx, c, prGateExecInput{
		RunID:        c.run.ID,
		ChatID:       chatID,
		UserID:       userID,
		Policy:       params.Policy,
		PersonaName:  params.PersonaName,
		RepoURL:      params.Repository,
		Dir:          dir,
		Branch:       branch,
		BaseSHA:      baseSHA,
		HeadSHA:      headSHA,
		Title:        params.Title,
		Body:         params.Body,
		Draft:        params.Draft,
		Files:        diffFiles,
		Staging:      false,
		ReadBaseFile: readBase,
		ListBaseFiles: func(ctx context.Context) map[string][]byte {
			return r.scanRepoGateFilesInWorkdir(ctx, c.run.ID, dir)
		},
		ReadWorkdirFile: readWorkdir,
	}), nil
}

// evaluatePushGates runs the speaker persona's configured PR quality gates
// independently during push staging (both sandbox and host-git paths).
// Returns nil raw JSON when no gates are enabled and neither internal storage,
// .vesper/gates.yaml modification nor a workflow change was triggered.
// workflowsChanged is the staging push's own finding that a commit touches
// .github/workflows/ (the diff in changes is checked too, so either suffices).
func (r *Runner) evaluatePushGates(
	ctx context.Context,
	c runCtx,
	req store.PushRequest,
	dir, baseBranch, baseSHA, headSHA, token string,
	changes []CodeChange,
	workflowsChanged bool,
	readBaseFile func(ctx context.Context, relPath string) ([]byte, bool),
	listBasePaths func(ctx context.Context) []string,
) []byte {
	policy := prgates.PresetPolicy(prgates.PresetOff)
	personaName := ""
	if req.PersonaID != nil {
		if persona, err := r.q().GetPersona(ctx, store.GetPersonaParams{
			ID:          *req.PersonaID,
			WorkspaceID: req.WorkspaceID,
			UserID:      req.UserID,
		}); err == nil {
			policy = prgates.ParsePolicy(persona.PrGates)
			personaName = persona.Name
		}
	}
	diffFiles := codeChangesToDiffFiles(changes)
	changedPaths := make([]string, 0, len(diffFiles))
	for _, f := range diffFiles {
		changedPaths = append(changedPaths, f.Path)
	}
	workflowsChanged = workflowsChanged || prgates.DiffModifiesWorkflows(changedPaths)
	if !policy.AnyEnabled() {
		return r.evaluateOffPresetPushGates(ctx, req, policy, personaName, diffFiles, changedPaths, workflowsChanged)
	}

	// request_push records the person's request to skip the gates on the
	// push request's initial report; restaging keeps it on the report it writes.
	var skipReason string
	var skippedIDs []string
	if requested := pushRequestSkipReason(req.GateReport); requested != "" {
		policy, skippedIDs = policy.WithGatesSkipped()
		skipReason = requested
	}

	reqID := req.ID
	report := r.executePRGates(ctx, c, prGateExecInput{
		RunID:         c.run.ID,
		ChatID:        req.ChatID,
		PushRequestID: &reqID,
		UserID:        req.UserID,
		Policy:        policy,
		PersonaName:   personaName,
		RepoURL:       req.RepoUrl,
		Dir:           dir,
		Branch:        req.Branch,
		BaseBranch:    baseBranch,
		BaseSHA:       baseSHA,
		HeadSHA:       headSHA,
		Title:         req.Title,
		Body:          req.Body,
		Draft:         req.Draft,
		GitToken:      token,
		Files:         diffFiles,
		Staging:       true,
		ReadBaseFile:  readBaseFile,
		ListBaseFiles: func(ctx context.Context) map[string][]byte {
			return r.scanRepoGateFilesAtCommit(ctx, readBaseFile, listBasePaths)
		},
		SkipReason:     skipReason,
		SkippedGateIDs: skippedIDs,

		WorkflowsModified: workflowsChanged,
	})
	raw, err := json.Marshal(report)
	if err != nil {
		return nil
	}
	return raw
}

func (r *Runner) evaluateOffPresetPushGates(ctx context.Context, req store.PushRequest, policy prgates.Policy, personaName string, diffFiles []prgates.DiffFile, changedPaths []string, workflowsChanged bool) []byte {
	repoStorage := prgates.StorageUnset
	if req.UserID != uuid.Nil && req.RepoUrl != "" {
		if pol, err := r.q().GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{UserID: req.UserID, RepoUrl: req.RepoUrl}); err == nil {
			repoStorage = prgates.NormalizeGateStorage(pol.GateStorage)
		}
	}
	violation := prgates.CheckGateStoragePolicy(repoStorage, diffFiles)
	modified := prgates.DiffModifiesGatesConfig(changedPaths)
	if violation == nil && !modified && !workflowsChanged {
		return nil
	}
	report := prgates.NewPendingReport(policy, personaName, req.RepoUrl, req.Branch)
	report.ConfigModified = modified
	report.WorkflowsModified = workflowsChanged
	if violation != nil {
		report.ConfigSource = prgates.SourceRepoSettings
		report.SetCheck(*violation)
	}
	report.Recount(true)
	raw, _ := json.Marshal(report)
	return raw
}

func (r *Runner) executePRGates(ctx context.Context, c runCtx, in prGateExecInput) prgates.Report {
	if c.chatID == uuid.Nil && in.ChatID != uuid.Nil {
		c.chatID = in.ChatID
	}
	report := prgates.NewPendingReport(in.Policy, in.PersonaName, in.RepoURL, in.Branch)
	if commitRe.MatchString(in.HeadSHA) {
		report.HeadSHA = in.HeadSHA
	}
	selfCheck, haveSelfCheck := selfCheckRecord{}, false
	if in.Staging {
		if selfCheck, haveSelfCheck = c.prGateCache.selfCheck(in.Branch); haveSelfCheck {
			summary := selfCheck.summary
			report.SelfCheck = &summary
		}
	}
	if in.SkipReason != "" {
		report.MarkGatesSkipped(in.SkipReason, in.SkippedGateIDs)
	}
	changedPaths := make([]string, 0, len(in.Files))
	for _, f := range in.Files {
		changedPaths = append(changedPaths, f.Path)
	}
	report.WorkflowsModified = in.WorkflowsModified || prgates.DiffModifiesWorkflows(changedPaths)
	if !in.Policy.AnyEnabled() {
		report.Recount(true)
		return report
	}

	report.ConfigModified = prgates.DiffModifiesGatesConfig(changedPaths)

	// Resolve 3-tier repo config:
	//   1. Per-repo override saved in Vesper (repository_push_policies.gate_config)
	//   2. Checked-in .vesper/gates.yaml read from baseSHA (NEVER untrusted PR head during staging; skipped when gate_storage=="internal")
	//   3. Auto-inferred baseline commands from repo manifests
	var repoOverride prgates.RepoConfig
	repoStorage := prgates.StorageUnset
	repoAutoPush := false
	if in.UserID != uuid.Nil && in.RepoURL != "" {
		if pol, err := r.q().GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{
			UserID:  in.UserID,
			RepoUrl: in.RepoURL,
		}); err == nil {
			repoOverride = prgates.ParseRepoConfigJSON(pol.GateConfig)
			repoStorage = prgates.NormalizeGateStorage(pol.GateStorage)
			repoAutoPush = pol.AutoPush
		}
	}

	var checkedIn prgates.RepoConfig
	if repoStorage != prgates.StorageInternal && in.ReadBaseFile != nil {
		for _, p := range []string{".vesper/gates.yaml", ".vesper/gates.yml"} {
			if raw, ok := in.ReadBaseFile(ctx, p); ok {
				if cfg, err := prgates.ParseYAML(raw); err == nil {
					checkedIn = cfg
				} else {
					r.Log.Warn("parse base gates.yaml", "path", p, "err", err)
				}
				break
			}
		}
	}
	// During mid-turn run_pr_gates self-check only (never staging), if base has
	// no gates.yaml yet and the repo isn't internal-only, allow testing a newly
	// authored working-tree gates.yaml. Never cache Tier 2 results derived from
	// a working-tree gates.yaml so staging always verifies strictly against base.
	usedWorkdirGatesYAML := false
	if repoStorage != prgates.StorageInternal && !in.Staging && checkedIn.Empty() && in.ReadWorkdirFile != nil {
		for _, p := range []string{".vesper/gates.yaml", ".vesper/gates.yml"} {
			if raw, ok := in.ReadWorkdirFile(ctx, p); ok {
				if cfg, err := prgates.ParseYAML(raw); err == nil {
					checkedIn = cfg
					usedWorkdirGatesYAML = true
				} else {
					r.Log.Warn("parse workdir gates.yaml", "path", p, "err", err)
				}
				break
			}
		}
	}

	var inferred prgates.RepoConfig
	inferredLabel := "inferred"
	if in.ListBaseFiles != nil {
		scanFiles := in.ListBaseFiles(ctx)
		if len(scanFiles) > 0 {
			inf := prgates.Infer(scanFiles)
			inferred = inf.SuggestedConfig
			inferredLabel = inf.InferredSourceLabel()
		}
	}

	resolved := prgates.Resolve(repoOverride, checkedIn, inferred, inferredLabel)
	report.ConfigSource = resolved.PrimarySource

	var reportMu sync.Mutex
	var lastStagingPushUpdate time.Time
	// The run card shows the self-check; the push card owns staging. Tag live
	// events so the app keeps them apart.
	gateStage := "self_check"
	if in.Staging {
		gateStage = "staging"
	}

	emit := func(phase string) {
		reportMu.Lock()
		payload := prGateEventPayload(report, phase, false)
		payload["stage"] = gateStage
		payloadBytes, _ := json.Marshal(payload)
		var stagingBytes []byte
		if in.PushRequestID != nil {
			stagingBytes, _ = json.Marshal(report)
			lastStagingPushUpdate = time.Now()
		}
		reportMu.Unlock()

		r.eventJSON(ctx, in.RunID, "lifecycle", payloadBytes)
		r.publishRunEvent(c, "lifecycle", payloadBytes)
		if in.PushRequestID != nil && len(stagingBytes) > 0 {
			if err := r.q().UpdatePushRequestGateReport(ctx, store.UpdatePushRequestGateReportParams{
				ID:         *in.PushRequestID,
				GateReport: stagingBytes,
			}); err != nil {
				r.Log.Warn("update push gate report", "id", *in.PushRequestID, "err", err)
			}
		}
	}

	// emitProgress publishes throttled ephemeral live progress frames over SSE
	// without inserting noisy rows into run_events. During post-turn push staging
	// it also updates push_requests.gate_report at a slower cadence so the push
	// request card can stream live sub-commands, progress, and output tail.
	emitProgress := func(res prgates.GateResult, forceStagingUpdate bool) {
		reportMu.Lock()
		report.SetCheck(res)
		payload := prGateEventPayload(report, "progress", true)
		payload["stage"] = gateStage
		payloadBytes, _ := json.Marshal(payload)
		var stagingBytes []byte
		if in.PushRequestID != nil && (forceStagingUpdate || time.Since(lastStagingPushUpdate) >= prGateStagingReportInterval) {
			stagingRep := report
			stagingRep.Checks = make([]prgates.GateResult, len(report.Checks))
			copy(stagingRep.Checks, report.Checks)
			for i := range stagingRep.Checks {
				if len(stagingRep.Checks[i].TailLines) > prGateStagingTailMaxLines {
					stagingRep.Checks[i].TailLines = append([]string(nil), stagingRep.Checks[i].TailLines[len(stagingRep.Checks[i].TailLines)-prGateStagingTailMaxLines:]...)
				}
			}
			stagingBytes, _ = json.Marshal(stagingRep)
			lastStagingPushUpdate = time.Now()
		}
		reportMu.Unlock()

		r.publishRunEvent(c, "lifecycle", payloadBytes)
		if in.PushRequestID != nil && len(stagingBytes) > 0 {
			if err := r.q().UpdatePushRequestGateReport(ctx, store.UpdatePushRequestGateReportParams{
				ID:         *in.PushRequestID,
				GateReport: stagingBytes,
			}); err != nil {
				r.Log.Warn("update live push gate report", "id", *in.PushRequestID, "err", err)
			}
		}
	}

	emit("started")

	storageViolation := prgates.CheckGateStoragePolicy(repoStorage, in.Files)
	if storageViolation != nil {
		reportMu.Lock()
		report.SetCheck(*storageViolation)
		reportMu.Unlock()
		emit("check_done")
	}

	runCheck := func(id, name string, tier int, category, source, cmdLabel string, fn func() prgates.GateResult) {
		start := time.Now().UTC()
		reportMu.Lock()
		report.SetCheck(prgates.GateResult{
			ID:           id,
			Name:         name,
			Tier:         tier,
			Category:     category,
			Status:       prgates.StatusRunning,
			Command:      cmdLabel,
			Source:       source,
			Blocking:     true,
			StartedAt:    &start,
			LastOutputAt: &start,
		})
		reportMu.Unlock()
		emit("running")

		res := fn()
		res.ID = id
		if res.Name == "" {
			res.Name = name
		}
		res.Tier = tier
		res.Category = category
		if res.Source == "" {
			res.Source = source
		}
		if res.Command == "" {
			res.Command = cmdLabel
		}
		if res.StartedAt == nil {
			res.StartedAt = &start
		}
		res.DurationMs = max(0, time.Since(start).Milliseconds())
		res.Blocking = true
		res.TailLines = nil
		res.TailTotalLines = 0
		res.ActiveDetail = ""
		reportMu.Lock()
		report.SetCheck(res)
		reportMu.Unlock()
		emit("check_done")
	}

	// Tier 1 gates.
	if in.Policy.PRContract {
		runCheck(prgates.GatePRContract, "PR contract enforced", 1, "structure", "persona", "", func() prgates.GateResult {
			if !in.Staging && strings.TrimSpace(in.Title) == "" && strings.TrimSpace(in.Body) == "" {
				return prgates.GateResult{
					Status:  prgates.StatusSkipped,
					Summary: "Pass title and body to run_pr_gates to pre-check the PR contract",
				}
			}
			return prgates.CheckPRContract(in.Policy, in.Title, in.Body, in.Draft)
		})
	}
	worktreeCleanChecked := false
	worktreeClean := false
	if in.Policy.CleanWorktree {
		runCheck(prgates.GateCleanWorktree, "Clean worktree", 1, "structure", "git", "git status --porcelain", func() prgates.GateResult {
			res := r.checkCleanWorktree(ctx, c, in.Dir)
			worktreeCleanChecked = true
			worktreeClean = res.Status == prgates.StatusPassed
			return res
		})
	}
	if in.Policy.DiffBudget {
		runCheck(prgates.GateDiffBudget, "Diff size budget", 1, "structure", resolved.PrimarySource, "", func() prgates.GateResult {
			return prgates.CheckDiffBudget(in.Policy, resolved.Config, in.Files, in.Draft)
		})
	}
	if in.Policy.TestPaired {
		runCheck(prgates.GateTestPaired, "Test-paired code changes", 1, "structure", resolved.PrimarySource, "", func() prgates.GateResult {
			return prgates.CheckTestPaired(resolved.Config, in.Files)
		})
	}
	secretsChecked := false
	secretsFailed := false
	if in.Policy.NoSecretsAndPatterns {
		runCheck(prgates.GateNoSecretsAndPatterns, "No secrets or forbidden patterns", 1, "security", resolved.PrimarySource, "", func() prgates.GateResult {
			res := prgates.CheckSecretsAndPatterns(resolved.Config, in.Files)
			secretsChecked = true
			secretsFailed = res.Status == prgates.StatusFailed
			return res
		})
	}

	// Tier 2 verification runs against the exact staged commit. When HEAD
	// already matches HeadSHA (the common single-branch case), run directly in
	// in.Dir to preserve warm caches and node_modules. If the workspace moved to
	// another branch during a multi-branch turn, spin up a temporary detached
	// worktree at HeadSHA so Tier 2 commands and CodeGraph verify the right tree.
	verifyDir := in.Dir
	needTier2 := in.Policy.Build || in.Policy.Lint || in.Policy.Tests || in.Policy.CodegenSync || in.Policy.NoUnwiredExports

	// Back up committed work as a draft PR BEFORE slow Tier 2 checks start on
	// auto-push repos (never if secrets/forbidden patterns failed, gates.yaml
	// was modified/violated, or workflows changed: a draft PR's branch would run
	// them unreviewed) so no work is lost if gates stall, crash, or fail.
	if needTier2 && repoAutoPush && !report.ConfigModified && !report.WorkflowsModified && storageViolation == nil && personas.ValidWorkBranch(in.Branch) && commitRe.MatchString(in.HeadSHA) {
		if !secretsChecked {
			secretsFailed = prgates.CheckSecretsAndPatterns(resolved.Config, in.Files).Status == prgates.StatusFailed
			secretsChecked = true
		}
		if !secretsFailed {
			r.backupDraftPRBeforeTier2(ctx, c, in, &report, emit)
		}
	}
	validSHAs := commitRe.MatchString(in.BaseSHA) && commitRe.MatchString(in.HeadSHA)
	currentHead := ""
	if needTier2 && commitRe.MatchString(in.HeadSHA) && (in.Staging || c.prGateCache != nil) {
		currentHead = r.gitLine(inRepository(ctx, in.Dir), c.run.ID.String(), "rev-parse", "--verify", "-q", "HEAD")
	}
	if in.Staging && needTier2 && commitRe.MatchString(in.HeadSHA) {
		if currentHead != "" && currentHead != in.HeadSHA {
			if wtDir, cleanup, werr := r.preparePRGateWorktree(ctx, c.run.ID, in.Dir, in.HeadSHA); werr == nil {
				verifyDir = wtDir
				defer cleanup()
			} else {
				r.Log.Warn("prepare detached pr gate worktree", "branch", in.Branch, "head", in.HeadSHA, "err", werr)
			}
		}
	}

	// Clean-worktree executions on an exact verified commit with base-only
	// config may read and write both the same-turn cache (run_pr_gates ->
	// staging) and the runner's cross-turn per-command cache (remediation turns
	// skip commands whose when_changed inputs did not change).
	canUseTier2Cache := false
	canStoreTier2Cache := false
	canUseCommandHistory := false
	canStoreCommandHistory := false
	if needTier2 && validSHAs && verifyDir == in.Dir && currentHead == in.HeadSHA && !usedWorkdirGatesYAML {
		if !worktreeCleanChecked {
			worktreeClean = r.checkCleanWorktree(ctx, c, in.Dir).Status == prgates.StatusPassed
			worktreeCleanChecked = true
		}
		if worktreeClean {
			canUseCommandHistory = true
			canStoreCommandHistory = true
			if c.prGateCache != nil {
				if in.Staging {
					canUseTier2Cache = true
				} else {
					canStoreTier2Cache = true
				}
			}
		}
	}
	// Say up front why staging can't reuse the self-check, before slow gates
	// start, so the push card never shows an unexplained full re-run.
	if in.Staging && needTier2 && haveSelfCheck {
		dirtyAtStaging := worktreeCleanChecked && !worktreeClean
		if reason := stagingReuseMissReason(selfCheck, in.HeadSHA, canUseTier2Cache, dirtyAtStaging); reason != "" {
			reportMu.Lock()
			report.ReuseMissReason = reason
			reportMu.Unlock()
			emit("running")
		}
	}
	var (
		pendingMu       sync.Mutex
		pendingCache    []cachedTier2Entry
		pendingCmdCache []struct {
			key   string
			entry cachedPRGateCmd
		}
	)
	wsKey := wsID(c.run)
	histCache := r.prGateHistoryCache()

	// Memoize `git diff --name-only prevSHA headSHA` across parallel commands
	// checking cross-commit cache eligibility during remediation turns.
	var (
		commitDiffMu   sync.Mutex
		commitDiffMemo = map[string]struct {
			paths []string
			ok    bool
		}{}
	)
	diffBetweenCommits := func(prevSHA, headSHA string) ([]string, bool) {
		key := prevSHA + ".." + headSHA
		commitDiffMu.Lock()
		if cached, ok := commitDiffMemo[key]; ok {
			commitDiffMu.Unlock()
			return cached.paths, cached.ok
		}
		commitDiffMu.Unlock()

		out, _, code, err := r.gitCmd(inRepository(ctx, in.Dir), c.run.ID.String(), nil, 256<<10, "diff", "--name-only", prevSHA, headSHA)
		ok := err == nil && code == 0
		var paths []string
		if ok {
			paths = splitNonEmptyLines(out)
		}
		commitDiffMu.Lock()
		commitDiffMemo[key] = struct {
			paths []string
			ok    bool
		}{paths: paths, ok: ok}
		commitDiffMu.Unlock()
		return paths, ok
	}

	// Lazily resolve the CodeGraph index at most once per gate execution so both
	// affected-test discovery (VESPER_AFFECTED_TEST_FILES) and no_unwired_exports
	// share the exact same commit-cached symbol graph.
	var (
		cgOnce sync.Once
		cgIdx  *codegraph.Index
		cgErr  error
	)
	getCodeGraph := func() (*codegraph.Index, error) {
		cgOnce.Do(func() {
			cgIdx, _, cgErr = r.resolveCodeGraphIndex(ctx, wsKey, verifyDir, nil)
		})
		return cgIdx, cgErr
	}
	var (
		affectedOnce  sync.Once
		affectedTests []string
	)
	getAffectedTests := func() []string {
		affectedOnce.Do(func() {
			if len(changedPaths) == 0 {
				return
			}
			idx, err := getCodeGraph()
			if err != nil || idx == nil {
				return
			}
			affectedTests = idx.BlastRadius(codegraph.BlastRadiusRequest{
				ChangedFiles: changedPaths,
				MaxDepth:     3,
			}).AffectedTests
		})
		return affectedTests
	}

	// Coordinate per-lane ordering between build and tests so distinct stacks
	// (e.g. Linux Go tests vs macOS Swift build/tests vs iOS build) overlap
	// while commands sharing a lane (such as swift build -> swift test on
	// macos/.build) never collide on build locks.
	buildLaneSignals := map[string]*laneSignal{}
	if in.Policy.Build {
		for _, cmd := range prgates.MatchChangedCommands(resolved.Config.Commands.Build, changedPaths) {
			lane := prgates.EffectiveLane(cmd)
			if buildLaneSignals[lane] == nil {
				buildLaneSignals[lane] = newLaneSignal()
			}
		}
	}
	closeBuildLane := func(lane string) {
		if sig := buildLaneSignals[lane]; sig != nil {
			sig.close()
		}
	}
	closeAllBuildLanes := func() {
		for _, sig := range buildLaneSignals {
			sig.close()
		}
	}
	waitForBuildLane := func(waitCtx context.Context, lane string) error {
		sig := buildLaneSignals[lane]
		if sig == nil {
			return nil
		}
		select {
		case <-sig.ch:
			return nil
		case <-waitCtx.Done():
			return waitCtx.Err()
		}
	}

	// Tier 2 command-based gates (executed in credential-free workspace!).
	runCmdGate := func(enabled bool, id, name string, cmds []prgates.CommandSpec, waitLane func(context.Context, string) error, doneLane func(string)) {
		if !enabled {
			return
		}
		src := resolved.CategorySrc[id]
		matched := prgates.MatchChangedCommands(cmds, changedPaths)
		cmdLabel := ""
		if len(matched) == 1 {
			cmdLabel = matched[0].Run
		} else if len(matched) > 1 {
			cmdLabel = fmt.Sprintf("%d commands (%s, …)", len(matched), matched[0].Name)
		}
		runCheck(id, name, 2, "verification", src, cmdLabel, func() prgates.GateResult {
			if len(cmds) == 0 {
				return prgates.GateResult{
					Status:  prgates.StatusSkipped,
					Summary: "No " + id + " command configured or inferred for this repo",
					Source:  prgates.SourceNone,
				}
			}
			if len(matched) == 0 {
				return prgates.GateResult{
					Status:  prgates.StatusSkipped,
					Summary: "No changed files matched when_changed filters",
					Source:  src,
				}
			}
			if in.Draft && in.Policy.IsDraftExempt() && id == prgates.GateTests {
				return prgates.GateResult{
					Status:  prgates.StatusSkipped,
					Summary: "Draft PR exempt from full test run",
					Source:  src,
				}
			}
			cacheKey := prGateTier2CommandKey(in.Dir, in.BaseSHA, in.HeadSHA, id, src, matched, changedPaths)
			if canUseTier2Cache {
				if cached, ok := c.prGateCache.get(cacheKey); ok {
					return reusedTier2Result(cached)
				}
			}
			var affected []string
			if id == prgates.GateTests {
				affected = getAffectedTests()
			}
			lookupCmd := func(cmd prgates.CommandSpec) (prgates.SubcommandResult, string, bool, bool) {
				if !canUseCommandHistory {
					return prgates.SubcommandResult{}, "", false, false
				}
				ck := prGateSingleCommandKey(wsKey, in.Dir, in.BaseSHA, id, src, cmd)
				entry, ok := histCache.get(ck)
				if !ok {
					return prgates.SubcommandResult{}, "", false, false
				}
				curMatched := filterPathsForGlobs(cmd.WhenChanged, changedPaths)
				var curAffected []string
				if id == prgates.GateTests {
					curAffected = filterPathsForGlobs(cmd.WhenChanged, affected)
				}
				if !slices.Equal(entry.matchedPaths, curMatched) || !slices.Equal(entry.affectedPaths, curAffected) {
					return prgates.SubcommandResult{}, "", false, false
				}
				if entry.headSHA == in.HeadSHA {
					fromRun := entry.fromRunTool && in.Staging
					if fromRun {
						return entry.sub, "reused from run_pr_gates", true, true
					}
					return entry.sub, "reused", false, true
				}
				// Cross-commit reuse is only sound when when_changed explicitly
				// bounds the command's dependency surface and nothing matching
				// those globs changed between the passing commit and HEAD.
				if len(cmd.WhenChanged) == 0 {
					return prgates.SubcommandResult{}, "", false, false
				}
				between, diffOK := diffBetweenCommits(entry.headSHA, in.HeadSHA)
				if !diffOK {
					return prgates.SubcommandResult{}, "", false, false
				}
				for _, p := range between {
					if prgates.MatchAnyGlob(cmd.WhenChanged, p) {
						return prgates.SubcommandResult{}, "", false, false
					}
				}
				return entry.sub, "reused from " + shortGateSHA(entry.headSHA), false, true
			}
			recordCmdPass := func(cmd prgates.CommandSpec, sub prgates.SubcommandResult) {
				if !canStoreCommandHistory {
					return
				}
				ck := prGateSingleCommandKey(wsKey, in.Dir, in.BaseSHA, id, src, cmd)
				if ck == "" {
					return
				}
				var curAffected []string
				if id == prgates.GateTests {
					curAffected = filterPathsForGlobs(cmd.WhenChanged, affected)
				}
				entry := cachedPRGateCmd{
					headSHA:       in.HeadSHA,
					baseSHA:       in.BaseSHA,
					dir:           filepath.ToSlash(filepath.Clean(in.Dir)),
					gateID:        id,
					source:        src,
					cmd:           cmd,
					matchedPaths:  filterPathsForGlobs(cmd.WhenChanged, changedPaths),
					affectedPaths: curAffected,
					sub:           sub,
					fromRunTool:   !in.Staging,
				}
				pendingMu.Lock()
				pendingCmdCache = append(pendingCmdCache, struct {
					key   string
					entry cachedPRGateCmd
				}{key: ck, entry: entry})
				pendingMu.Unlock()
			}
			res := r.runGateCommands(ctx, c, verifyDir, matched, changedPaths, affected, in.BaseSHA, in.HeadSHA, src, lookupCmd, recordCmdPass, waitLane, doneLane, func(update prgates.GateResult, forceStaging bool) {
				update.ID = id
				update.Name = name
				update.Tier = 2
				update.Category = "verification"
				update.Blocking = true
				if update.Source == "" {
					update.Source = src
				}
				if update.Command == "" {
					update.Command = cmdLabel
				}
				emitProgress(update, forceStaging)
			})
			if canStoreTier2Cache && res.Status == prgates.StatusPassed && cacheKey != "" {
				pendingMu.Lock()
				pendingCache = append(pendingCache, cachedTier2Entry{key: cacheKey, res: res})
				pendingMu.Unlock()
			}
			return res
		})
	}

	// Run independent Tier 2 verification gates concurrently: build, lint, tests
	// (waiting per-lane for build), and codegraph unwired exports. Codegen sync
	// runs afterwards on its own because generators can mutate files in place.
	var tier2WG sync.WaitGroup
	if in.Policy.Build {
		tier2WG.Add(1)
		go func() {
			defer tier2WG.Done()
			defer closeAllBuildLanes()
			runCmdGate(true, prgates.GateBuild, "Build / typecheck passes", resolved.Config.Commands.Build, nil, closeBuildLane)
		}()
	}
	if in.Policy.Lint {
		tier2WG.Add(1)
		go func() {
			defer tier2WG.Done()
			runCmdGate(true, prgates.GateLint, "Lint & format clean", resolved.Config.Commands.Lint, nil, nil)
		}()
	}
	if in.Policy.Tests {
		tier2WG.Add(1)
		go func() {
			defer tier2WG.Done()
			runCmdGate(true, prgates.GateTests, "Tests pass", resolved.Config.Commands.Tests, waitForBuildLane, nil)
		}()
	}
	if in.Policy.NoUnwiredExports {
		tier2WG.Add(1)
		go func() {
			defer tier2WG.Done()
			runCheck(prgates.GateNoUnwiredExports, "No dead / unwired exports", 2, "verification", "codegraph", "", func() prgates.GateResult {
				cacheKey := prGateTier2UnwiredKey(in.Dir, in.BaseSHA, in.HeadSHA, resolved.Config.TestGlobs, resolved.Config.IgnoreGlobs, changedPaths)
				if canUseTier2Cache {
					if cached, ok := c.prGateCache.get(cacheKey); ok {
						return reusedTier2Result(cached)
					}
				}
				idx, err := getCodeGraph()
				if err != nil {
					return prgates.GateResult{
						Status:  prgates.StatusSkipped,
						Summary: "Could not build code-graph index: " + err.Error(),
					}
				}
				res := prgates.CheckUnwiredExports(idx, resolved.Config, in.Files)
				if canStoreTier2Cache && res.Status == prgates.StatusPassed && cacheKey != "" {
					pendingMu.Lock()
					pendingCache = append(pendingCache, cachedTier2Entry{key: cacheKey, res: res})
					pendingMu.Unlock()
				}
				return res
			})
		}()
	}
	tier2WG.Wait()

	runCmdGate(in.Policy.CodegenSync, prgates.GateCodegenSync, "Codegen & lockfiles in sync", resolved.Config.Commands.Codegen, nil, nil)

	// Confirm HEAD did not move and the worktree stayed clean while Tier 2 ran
	// before exposing results to end-of-turn staging and future turns.
	movedDuringRun := false
	if (canStoreTier2Cache && len(pendingCache) > 0) || (canStoreCommandHistory && len(pendingCmdCache) > 0) {
		postHead := r.gitLine(inRepository(ctx, in.Dir), c.run.ID.String(), "rev-parse", "--verify", "-q", "HEAD")
		if postHead == in.HeadSHA && r.checkCleanWorktree(ctx, c, in.Dir).Status == prgates.StatusPassed {
			if canStoreTier2Cache {
				for _, entry := range pendingCache {
					c.prGateCache.put(entry.key, entry.res)
				}
			}
			if canStoreCommandHistory {
				for _, item := range pendingCmdCache {
					histCache.put(item.key, item.entry)
				}
			}
		} else {
			movedDuringRun = true
		}
	}

	if in.Staging && haveSelfCheck && report.ReuseMissReason == "" {
		reportMu.Lock()
		report.ReuseMissReason = unexplainedTier2Rerun(report, selfCheck.summary)
		reportMu.Unlock()
	}

	if in.Staging {
		if c.remediationAttempt > 0 {
			report.RemediationAttempt = c.remediationAttempt
		}
		if in.Policy.AutoRemediates() {
			report.MaxRemediationAttempts = in.Policy.EffectiveMaxRemediationAttempts()
		}
	}
	report.Recount(true)
	if !in.Staging && c.prGateCache != nil {
		c.prGateCache.putSelfCheck(in.Branch, selfCheckRecord{
			summary: prgates.SummarizeSelfCheck(report),
			unreusable: selfCheckUnreusableReason(needTier2, canStoreTier2Cache, usedWorkdirGatesYAML,
				worktreeCleanChecked && !worktreeClean, movedDuringRun),
		})
	}
	emit("finished")
	return report
}

// selfCheckUnreusableReason says why a run_pr_gates pass left nothing for
// staging to reuse, or "" when its passing Tier 2 results were cached.
func selfCheckUnreusableReason(needTier2, cached, workdirGatesYAML, dirty, moved bool) string {
	switch {
	case !needTier2:
		return ""
	case workdirGatesYAML:
		return "run_pr_gates used an uncommitted .vesper/gates.yaml"
	case dirty:
		return "worktree had uncommitted changes during run_pr_gates"
	case moved:
		return "HEAD or the worktree changed while run_pr_gates was running"
	case !cached:
		return "run_pr_gates didn't verify the checked-out commit"
	}
	return ""
}

// stagingReuseMissReason explains why staging can't reuse a same-turn
// self-check's slow gates, or returns "" when it can or there's nothing to
// reuse.
func stagingReuseMissReason(rec selfCheckRecord, headSHA string, canUseCache, dirtyAtStaging bool) string {
	if !rec.summary.PassedTier2() {
		return ""
	}
	switch {
	case rec.summary.HeadSHA != headSHA:
		return fmt.Sprintf("HEAD moved %s → %s after run_pr_gates", shortGateSHA(rec.summary.HeadSHA), shortGateSHA(headSHA))
	case rec.unreusable != "":
		return rec.unreusable
	case dirtyAtStaging:
		return "worktree had uncommitted changes at staging"
	case !canUseCache:
		return "staging verified a separate checkout of this commit"
	}
	return ""
}

// unexplainedTier2Rerun catches a slow gate that passed in the self-check but
// ran again at staging for a reason the up-front checks didn't foresee.
func unexplainedTier2Rerun(report prgates.Report, self prgates.SelfCheck) string {
	for _, ch := range report.Checks {
		if ch.Tier != 2 || ch.Reused || (ch.Status != prgates.StatusPassed && ch.Status != prgates.StatusFailed) {
			continue
		}
		if g, ok := self.Gate(ch.ID); ok && g.Status == prgates.StatusPassed {
			return "gate commands or changed files differ from run_pr_gates"
		}
	}
	return ""
}

func (r *Runner) preparePRGateWorktree(ctx context.Context, runID uuid.UUID, repoDir, commitSHA string) (string, func(), error) {
	wtRel := path.Join(".vesper-run/pr-gate-worktrees", uuid.NewString()[:8])
	qRepo := shellQuote(repoDir)
	qWtRel := shellQuote(wtRel)
	qSHA := shellQuote(commitSHA)

	addScript := "set -eu\n" +
		`root="$(pwd)"` + "\n" +
		`wt="$root/"` + qWtRel + "\n" +
		`mkdir -p "$(dirname "$wt")"` + "\n"
	if repoDir != "" && repoDir != "." {
		addScript += "cd " + qRepo + "\n"
	}
	addScript += "git worktree prune >/dev/null 2>&1 || true\n" +
		`git worktree add --detach -q "$wt" ` + qSHA + "\n"

	if out, err := r.runScript(ctx, runID, "vesper-pr-gate-wt-add", addScript, nil); err != nil {
		return "", nil, fmt.Errorf("create detached worktree: %s", lastLine(out, err))
	}

	cleanup := func() {
		cctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 30*time.Second)
		defer cancel()
		rmScript := `root="$(pwd)"` + "\n" +
			`wt="$root/"` + qWtRel + "\n"
		if repoDir != "" && repoDir != "." {
			rmScript += "(cd " + qRepo + ` && git worktree remove --force "$wt" >/dev/null 2>&1 || true)` + "\n"
		} else {
			rmScript += `git worktree remove --force "$wt" >/dev/null 2>&1 || true` + "\n"
		}
		rmScript += `rm -rf "$wt"` + "\n"
		if repoDir != "" && repoDir != "." {
			rmScript += "(cd " + qRepo + " && git worktree prune >/dev/null 2>&1 || true)\n"
		} else {
			rmScript += "git worktree prune >/dev/null 2>&1 || true\n"
		}
		if _, err := r.runScript(cctx, runID, "vesper-pr-gate-wt-rm", rmScript, nil); err != nil {
			r.Log.Debug("cleanup pr gate worktree", "dir", wtRel, "err", err)
		}
	}
	return wtRel, cleanup, nil
}

func (r *Runner) checkCleanWorktree(ctx context.Context, c runCtx, dir string) prgates.GateResult {
	out, _, code, err := r.gitCmd(inRepository(ctx, dir), c.run.ID.String(), nil, 64<<10, "status", "--porcelain", "-uall")
	if err != nil || code != 0 {
		return prgates.GateResult{
			Status:  prgates.StatusSkipped,
			Summary: "Could not inspect git working tree status",
		}
	}
	var dirty []string
	for _, raw := range strings.Split(strings.TrimRight(string(out), "\n"), "\n") {
		if len(raw) < 4 {
			continue
		}
		p := strings.TrimSpace(raw[3:])
		p = strings.Trim(p, `"`)
		if p == "" || strings.HasPrefix(p, ".vesper-run/") || p == ".vesper-run" || strings.HasPrefix(p, ".lazyagents/") || p == ".lazyagents" {
			continue
		}
		dirty = append(dirty, strings.TrimSpace(raw[:2])+" "+p)
	}
	if len(dirty) > 0 {
		shown := dirty
		if len(shown) > 12 {
			shown = append(shown[:12], fmt.Sprintf("... and %d more", len(dirty)-12))
		}
		return prgates.GateResult{
			Status:  prgates.StatusFailed,
			Summary: fmt.Sprintf("%d uncommitted or untracked file(s) left in checkout", len(dirty)),
			Detail:  strings.Join(shown, "\n"),
		}
	}
	return prgates.GateResult{
		Status:  prgates.StatusPassed,
		Summary: "Working tree clean (no uncommitted edits or stray files)",
	}
}

func (r *Runner) runGateCommands(
	ctx context.Context,
	c runCtx,
	checkoutDir string,
	cmds []prgates.CommandSpec,
	changedPaths []string,
	affectedTestFiles []string,
	baseSHA, headSHA, source string,
	lookupCmd func(cmd prgates.CommandSpec) (sub prgates.SubcommandResult, reuseNote string, fromRunTool bool, ok bool),
	recordCmdPass func(cmd prgates.CommandSpec, sub prgates.SubcommandResult),
	waitLane func(ctx context.Context, lane string) error,
	doneLane func(lane string),
	onProgress func(update prgates.GateResult, forceStaging bool),
) prgates.GateResult {
	// Credential-free environment: include the turn's test-service endpoints
	// (e.g. TEST_DATABASE_URL, DOCKER_HOST) and Docker networks so database
	// tests inside PR gates run the same way they do during the turn and in CI.
	env := map[string]string{}
	serviceEnv, networks := c.turnEnv.serviceEnv(ctx)
	maps.Copy(env, serviceEnv)
	env["VESPER_RUN_ID"] = c.run.ID.String()
	env["VESPER_CHANGED_FILES"] = strings.Join(changedPaths, "\n")
	if len(affectedTestFiles) > 0 {
		env["VESPER_AFFECTED_TEST_FILES"] = strings.Join(affectedTestFiles, "\n")
	}
	env["VESPER_BASE_SHA"] = baseSHA
	env["VESPER_HEAD_SHA"] = headSHA

	gateStart := time.Now().UTC()
	subcmds := make([]prgates.SubcommandResult, len(cmds))
	reusedNotes := make([]string, len(cmds))
	reusedCount := 0
	allFromRunTool := true

	var laneOrder []string
	laneIndices := map[string][]int{}
	for i, cmd := range cmds {
		subcmds[i] = prgates.SubcommandResult{
			Name:    cmd.Name,
			Command: cmd.Run,
			Status:  prgates.StatusPending,
		}
		if lookupCmd != nil {
			if cachedSub, note, fromRun, ok := lookupCmd(cmd); ok {
				cachedSub.Name = cmd.Name
				cachedSub.Command = cmd.Run
				cachedSub.Status = prgates.StatusPassed
				cachedSub.ActiveDetail = ""
				subcmds[i] = cachedSub
				reusedNotes[i] = note
				reusedCount++
				if !fromRun {
					allFromRunTool = false
				}
				continue
			}
		}
		lane := prgates.EffectiveLane(cmd)
		if _, exists := laneIndices[lane]; !exists {
			laneOrder = append(laneOrder, lane)
		}
		laneIndices[lane] = append(laneIndices[lane], i)
	}

	if reusedCount == len(cmds) {
		if doneLane != nil {
			for _, cmd := range cmds {
				doneLane(prgates.EffectiveLane(cmd))
			}
		}
		names := make([]string, len(cmds))
		for i, cmd := range cmds {
			names[i] = cmd.Name
		}
		tag := "(reused — unchanged inputs)"
		if allFromRunTool {
			tag = "(reused from run_pr_gates)"
		}
		return prgates.GateResult{
			Status:       prgates.StatusPassed,
			Summary:      fmt.Sprintf("%d/%d passed (%s) %s", len(cmds), len(cmds), strings.Join(names, ", "), tag),
			Source:       source,
			StartedAt:    &gateStart,
			LastOutputAt: &gateStart,
			Subcommands:  subcmds,
			Reused:       true,
		}
	}

	// Signal any lanes whose commands were all satisfied from cache right away.
	if doneLane != nil {
		for _, cmd := range cmds {
			lane := prgates.EffectiveLane(cmd)
			if len(laneIndices[lane]) == 0 {
				doneLane(lane)
			}
		}
	}

	gateCtx, cancelGate := context.WithCancel(ctx)
	defer cancelGate()

	var (
		subMu     sync.Mutex
		lastOut   = gateStart
		firstFail *prgates.GateResult
	)

	runOne := func(i int) bool {
		cmd := cmds[i]
		timeout := time.Duration(cmd.TimeoutSeconds) * time.Second
		if timeout <= 0 {
			timeout = time.Duration(prgates.DefaultCommandTimeoutS) * time.Second
		}
		workDir := checkoutDir
		if cmd.Dir != "" {
			if workDir == "" || workDir == "." {
				workDir = cmd.Dir
			} else {
				workDir = path.Join(filepath.ToSlash(workDir), cmd.Dir)
			}
		}
		script := "set -eu\n"
		if workDir != "" && workDir != "." {
			script += "cd " + shellQuote(workDir) + "\n"
		}
		script += cmd.Run + "\n"

		cmdStart := time.Now().UTC()
		subMu.Lock()
		subcmds[i].Status = prgates.StatusRunning
		subMu.Unlock()
		tracker := newLiveCommandTracker(env)

		pushLive := func(forceStaging bool) {
			if onProgress == nil {
				return
			}
			snap := tracker.Snapshot(prGateLiveTailMaxLines)
			subMu.Lock()
			subcmds[i].DurationMs = max(0, time.Since(cmdStart).Milliseconds())
			subcmds[i].ProgressLabel = snap.ProgressLabel
			subcmds[i].ProgressDone = snap.ProgressDone
			subcmds[i].ProgressTotal = snap.ProgressTotal
			subcmds[i].ActiveDetail = snap.ActiveDetail
			if snap.LastOutputAt.After(lastOut) {
				lastOut = snap.LastOutputAt
			}
			subsCopy := append([]prgates.SubcommandResult(nil), subcmds...)
			lastAt := lastOut
			subMu.Unlock()
			onProgress(prgates.GateResult{
				Status:         prgates.StatusRunning,
				Command:        cmd.Run,
				Source:         source,
				DurationMs:     max(0, time.Since(gateStart).Milliseconds()),
				StartedAt:      &gateStart,
				LastOutputAt:   &lastAt,
				ProgressLabel:  snap.ProgressLabel,
				ProgressDone:   snap.ProgressDone,
				ProgressTotal:  snap.ProgressTotal,
				ActiveDetail:   snap.ActiveDetail,
				TailLines:      snap.TailLines,
				TailTotalLines: snap.TailTotalLines,
				Subcommands:    subsCopy,
			}, forceStaging)
		}

		pushLive(true)

		stopTicker := make(chan struct{})
		tickerDone := make(chan struct{})
		go func() {
			defer close(tickerDone)
			tk := time.NewTicker(prGateLiveProgressInterval)
			defer tk.Stop()
			for {
				select {
				case <-stopTicker:
					return
				case <-gateCtx.Done():
					return
				case <-tk.C:
					if tracker.ConsumeDirty() {
						pushLive(false)
					}
				}
			}
		}()

		out, err := r.runGateScriptStreaming(gateCtx, c.run.ID, "vesper-pr-gate", script, env, networks, timeout, tracker.ObserveLine)
		close(stopTicker)
		<-tickerDone

		finalSnap := tracker.Snapshot(0)
		subMu.Lock()
		if finalSnap.LastOutputAt.After(lastOut) {
			lastOut = finalSnap.LastOutputAt
		}
		subcmds[i].DurationMs = max(0, time.Since(cmdStart).Milliseconds())
		subcmds[i].ProgressLabel = finalSnap.ProgressLabel
		subcmds[i].ProgressDone = finalSnap.ProgressDone
		subcmds[i].ProgressTotal = finalSnap.ProgressTotal
		subcmds[i].ActiveDetail = ""

		if err != nil {
			if firstFail != nil && gateCtx.Err() != nil && ctx.Err() == nil {
				// Cancelled because a sibling lane failed first.
				subcmds[i].Status = prgates.StatusSkipped
				subMu.Unlock()
				return false
			}
			subcmds[i].Status = prgates.StatusFailed
			detail := prgates.ClipTail(out, prGateOutputTailSize)
			if detail == "" {
				detail = err.Error()
			}
			if firstFail == nil {
				failAt := lastOut
				firstFail = &prgates.GateResult{
					Status:       prgates.StatusFailed,
					Summary:      fmt.Sprintf("%s failed (%s)", cmd.Name, lastLine(out, err)),
					Detail:       detail,
					Command:      cmd.Run,
					Source:       source,
					StartedAt:    &gateStart,
					LastOutputAt: &failAt,
				}
			}
			subMu.Unlock()
			cancelGate()
			return false
		}
		subcmds[i].Status = prgates.StatusPassed
		passedSub := subcmds[i]
		subsCopy := append([]prgates.SubcommandResult(nil), subcmds...)
		lastAt := lastOut
		subMu.Unlock()

		if recordCmdPass != nil {
			recordCmdPass(cmd, passedSub)
		}
		if len(cmds) > 1 && onProgress != nil {
			onProgress(prgates.GateResult{
				Status:       prgates.StatusRunning,
				Command:      cmd.Run,
				Source:       source,
				DurationMs:   max(0, time.Since(gateStart).Milliseconds()),
				StartedAt:    &gateStart,
				LastOutputAt: &lastAt,
				Subcommands:  subsCopy,
			}, true)
		}
		return true
	}

	runLane := func(lane string, idxs []int) {
		if doneLane != nil {
			defer doneLane(lane)
		}
		if waitLane != nil {
			if err := waitLane(gateCtx, lane); err != nil {
				return
			}
		}
		for _, idx := range idxs {
			if gateCtx.Err() != nil {
				return
			}
			if !runOne(idx) {
				return
			}
		}
	}

	if len(laneOrder) == 1 {
		lane := laneOrder[0]
		runLane(lane, laneIndices[lane])
	} else {
		var wg sync.WaitGroup
		for _, lane := range laneOrder {
			lane := lane
			idxs := laneIndices[lane]
			wg.Add(1)
			go func() {
				defer wg.Done()
				runLane(lane, idxs)
			}()
		}
		wg.Wait()
	}

	if firstFail != nil {
		firstFail.Subcommands = subcmds
		firstFail.LastOutputAt = &lastOut
		return *firstFail
	}

	passedNames := make([]string, 0, len(cmds))
	for i, cmd := range cmds {
		if note := reusedNotes[i]; note != "" {
			passedNames = append(passedNames, cmd.Name+" ["+note+"]")
		} else {
			passedNames = append(passedNames, cmd.Name)
		}
	}
	return prgates.GateResult{
		Status:       prgates.StatusPassed,
		Summary:      fmt.Sprintf("%d/%d passed (%s)", len(passedNames), len(cmds), strings.Join(passedNames, ", ")),
		Source:       source,
		StartedAt:    &gateStart,
		LastOutputAt: &lastOut,
		Subcommands:  subcmds,
	}
}

func codeChangesToDiffFiles(changes []CodeChange) []prgates.DiffFile {
	out := make([]prgates.DiffFile, 0, len(changes))
	for _, ch := range changes {
		patch := ""
		if ch.Patch != nil {
			patch = *ch.Patch
		}
		out = append(out, prgates.DiffFile{
			Path:      ch.Path,
			Status:    ch.Status,
			Additions: ch.Additions,
			Deletions: ch.Deletions,
			Patch:     patch,
		})
	}
	return out
}

func (r *Runner) runGateScript(ctx context.Context, runID uuid.UUID, name, script string, env map[string]string, networks []string, timeout time.Duration) (string, error) {
	return r.runGateScriptStreaming(ctx, runID, name, script, env, networks, timeout, nil)
}

func (r *Runner) runGateScriptStreaming(ctx context.Context, runID uuid.UUID, name, script string, env map[string]string, networks []string, timeout time.Duration, onLine func(string)) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	if err := r.Backend.EnsureWorkspace(ctx, runID.String()); err != nil {
		return "", err
	}
	runEnv := make(map[string]string, len(env)+1)
	maps.Copy(runEnv, env)
	if runEnv["VESPER_RUN_ID"] == "" && runID != uuid.Nil {
		runEnv["VESPER_RUN_ID"] = runID.String()
	}
	proc, err := r.Backend.Start(ctx, runID.String(), ExecSpec{
		Name:     name + "-" + uuid.NewString()[:8],
		Argv:     []string{"sh", "-c", script},
		Env:      runEnv,
		Networks: networks,
	})
	if err != nil {
		return "", err
	}
	output, code, err := captureProcessStreaming(ctx, proc, onLine)
	output = redact(output, runEnv)
	if err != nil {
		return output, err
	}
	if errors.Is(ctx.Err(), context.DeadlineExceeded) {
		return output, fmt.Errorf("timed out after %s", timeout)
	}
	if code != 0 {
		return output, fmt.Errorf("exit %d", code)
	}
	return output, nil
}

// scanRepoGateFilesInWorkdir reads manifest/CI/gates.yaml files from the
// checkout directory in a single credential-free script call.
func (r *Runner) scanRepoGateFilesInWorkdir(ctx context.Context, runID uuid.UUID, dir string) map[string][]byte {
	return r.scanSpecificFilesInWorkdir(ctx, runID, dir, prgates.CandidateGlobs)
}

func (r *Runner) scanSpecificFilesInWorkdir(ctx context.Context, runID uuid.UUID, dir string, globs []string) map[string][]byte {
	globsJSON, _ := json.Marshal(globs)
	py := fmt.Sprintf(`import glob, json
files, total = {}, 0
for pattern in %s:
    for p in sorted(glob.glob(pattern)):
        if p in files or len(files) >= %d:
            continue
        try:
            b = open(p, 'rb').read(%d)
        except OSError:
            continue
        if len(b) > %d or total + len(b) > %d:
            continue
        files[p] = b.decode('utf-8', 'replace')
        total += len(b)
print(json.dumps(files, separators=(',', ':')), flush=True)
`, string(globsJSON), prGateMaxScanFiles, prGateMaxFileBytes+1, prGateMaxFileBytes, prGateMaxTotalBytes)

	script := ""
	if dir != "" && dir != "." {
		script += "cd " + shellQuote(dir) + "\n"
	}
	script += "python3 -c " + shellQuote(py) + "\n"
	out, err := r.runScript(ctx, runID, "vesper-pr-gate-scan", script, nil)
	if err != nil {
		return nil
	}
	lines := strings.Split(strings.TrimSpace(out), "\n")
	if len(lines) == 0 {
		return nil
	}
	var raw map[string]string
	if err := json.Unmarshal([]byte(lines[len(lines)-1]), &raw); err != nil {
		return nil
	}
	res := make(map[string][]byte, len(raw))
	for k, v := range raw {
		res[k] = []byte(v)
	}
	return res
}

// scanRepoGateFilesAtCommit reads manifest and CI files matching CandidateGlobs
// directly from baseSHA (never trusting untrusted PR head files during staging).
func (r *Runner) scanRepoGateFilesAtCommit(
	ctx context.Context,
	readBase func(ctx context.Context, relPath string) ([]byte, bool),
	listBasePaths func(ctx context.Context) []string,
) map[string][]byte {
	if readBase == nil {
		return nil
	}
	var candidates []string
	if listBasePaths != nil {
		for _, p := range listBasePaths(ctx) {
			norm := strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(p)), "./")
			if norm == "" || !prgates.MatchAnyGlob(prgates.CandidateGlobs, norm) {
				continue
			}
			candidates = append(candidates, norm)
			if len(candidates) >= prGateMaxScanFiles {
				break
			}
		}
	}
	if len(candidates) == 0 {
		candidates = []string{
			".vesper/gates.yaml", ".vesper/gates.yml",
			"go.mod", "package.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb",
			"Package.swift", "Cargo.toml", "pyproject.toml", "pytest.ini", "Makefile",
		}
	}
	out := map[string][]byte{}
	total := 0
	for _, p := range candidates {
		if _, exists := out[p]; exists {
			continue
		}
		if b, ok := readBase(ctx, p); ok && len(b) <= prGateMaxFileBytes && total+len(b) <= prGateMaxTotalBytes {
			out[p] = b
			total += len(b)
		}
	}
	return out
}

func splitNonEmptyLines(raw []byte) []string {
	var out []string
	for _, line := range strings.Split(string(raw), "\n") {
		if s := strings.TrimSpace(line); s != "" {
			out = append(out, s)
		}
	}
	return out
}

func prGateEventPayload(report prgates.Report, phase string, includeTail bool) map[string]any {
	checks := make([]map[string]any, 0, len(report.Checks))
	for _, ch := range report.Checks {
		item := map[string]any{
			"id":       ch.ID,
			"name":     ch.Name,
			"tier":     ch.Tier,
			"category": ch.Category,
			"status":   ch.Status,
			"blocking": ch.Blocking,
		}
		if ch.Summary != "" {
			item["summary"] = ch.Summary
		}
		if ch.Detail != "" {
			item["detail"] = prgates.ClipTail(ch.Detail, 1200)
		}
		if ch.Command != "" {
			item["command"] = ch.Command
		}
		if ch.Source != "" {
			item["source"] = ch.Source
		}
		if ch.DurationMs > 0 {
			item["duration_ms"] = ch.DurationMs
		}
		if ch.StartedAt != nil {
			item["started_at"] = ch.StartedAt.UTC().Format(time.RFC3339Nano)
		}
		if ch.LastOutputAt != nil {
			item["last_output_at"] = ch.LastOutputAt.UTC().Format(time.RFC3339Nano)
		}
		if ch.ProgressLabel != "" {
			item["progress_label"] = ch.ProgressLabel
		}
		if ch.ProgressDone > 0 {
			item["progress_done"] = ch.ProgressDone
		}
		if ch.ProgressTotal > 0 {
			item["progress_total"] = ch.ProgressTotal
		}
		if ch.ActiveDetail != "" {
			item["active_detail"] = ch.ActiveDetail
		}
		if includeTail && len(ch.TailLines) > 0 {
			item["tail_lines"] = ch.TailLines
		}
		if includeTail && ch.TailTotalLines > 0 {
			item["tail_total_lines"] = ch.TailTotalLines
		}
		if ch.Reused {
			item["reused"] = true
		}
		if len(ch.Subcommands) > 0 {
			subs := make([]map[string]any, 0, len(ch.Subcommands))
			for _, sc := range ch.Subcommands {
				sm := map[string]any{
					"name":   sc.Name,
					"status": sc.Status,
				}
				if sc.Command != "" {
					sm["command"] = sc.Command
				}
				if sc.DurationMs > 0 {
					sm["duration_ms"] = sc.DurationMs
				}
				if sc.ProgressLabel != "" {
					sm["progress_label"] = sc.ProgressLabel
				}
				if sc.ProgressDone > 0 {
					sm["progress_done"] = sc.ProgressDone
				}
				if sc.ProgressTotal > 0 {
					sm["progress_total"] = sc.ProgressTotal
				}
				if sc.ActiveDetail != "" {
					sm["active_detail"] = sc.ActiveDetail
				}
				subs = append(subs, sm)
			}
			item["subcommands"] = subs
		}
		checks = append(checks, item)
	}
	payload := map[string]any{
		"state":           "pr_gates",
		"phase":           phase,
		"status":          report.Status,
		"preset":          report.Preset,
		"persona_name":    report.PersonaName,
		"repository":      report.Repository,
		"branch":          report.Branch,
		"config_source":   report.ConfigSource,
		"config_modified": report.ConfigModified,
		"duration_ms":     report.DurationMs,
		"passed_count":    report.PassedCount,
		"failed_count":    report.FailedCount,
		"skipped_count":   report.SkippedCount,
		"running_count":   report.RunningCount,
		"total_count":     report.TotalCount,
		"checks":          checks,
	}
	if report.HeadSHA != "" {
		payload["head_sha"] = report.HeadSHA
	}
	if report.DraftPRURL != "" {
		payload["draft_pr_url"] = report.DraftPRURL
	}
	if report.DraftPRNumber > 0 {
		payload["draft_pr_number"] = report.DraftPRNumber
	}
	if report.RemediationAttempt > 0 {
		payload["remediation_attempt"] = report.RemediationAttempt
	}
	if report.MaxRemediationAttempts > 0 {
		payload["max_remediation_attempts"] = report.MaxRemediationAttempts
	}
	return payload
}

// backupDraftPRBeforeTier2 pushes committed branch objects to GitHub via the
// token-isolated bundle path and opens (or fast-forwards) a draft PR before
// slow Tier 2 checks run. Best-effort: failures are logged and never abort gates.
func (r *Runner) backupDraftPRBeforeTier2(ctx context.Context, c runCtx, in prGateExecInput, report *prgates.Report, emit func(phase string)) {
	httpsURL, ok := pushreq.HTTPSURL(in.RepoURL)
	if !ok {
		return
	}
	owner, name, ok := pushreq.ParseRepo(in.RepoURL)
	if !ok {
		return
	}
	token := in.GitToken
	if token == "" {
		var err error
		token, err = r.gitToken(ctx, c)
		if err != nil || token == "" {
			return
		}
	}
	gh := &pushreq.GitHub{BaseURL: r.Cfg.GitHubAPIURL, Token: token}
	baseBranch := strings.TrimSpace(in.BaseBranch)
	tempRef := ""
	if !in.Staging {
		var err error
		baseBranch, tempRef, err = r.pushBranchObjectsForDraftBackup(ctx, c, in.Dir, in.Branch, httpsURL, token)
		if tempRef != "" {
			defer func() {
				_ = gh.DeleteRef(context.WithoutCancel(ctx), owner, name, tempRef)
			}()
		}
		if err != nil {
			r.Log.Warn("draft backup bundle push failed", "branch", in.Branch, "err", err)
			return
		}
		if baseBranch == "" {
			if existing, perr := gh.OpenPullRequest(ctx, owner, name, in.Branch); perr == nil && existing != nil && existing.Base.Ref != "" {
				baseBranch = existing.Base.Ref
			} else if sym := r.gitLine(inRepository(ctx, in.Dir), c.run.ID.String(), "symbolic-ref", "-q", "refs/remotes/origin/HEAD"); sym != "" {
				baseBranch = strings.TrimPrefix(sym, "refs/remotes/origin/")
			}
		}
	}
	if baseBranch == "" || baseBranch == in.Branch {
		return
	}
	res, err := pushreq.EnsureDraftPR(ctx, gh, in.RepoURL, in.Branch, baseBranch, in.HeadSHA, in.Title, in.Body)
	if err != nil {
		r.Log.Warn("draft backup PR before gates failed", "branch", in.Branch, "err", err)
		return
	}
	if res.PRURL == "" {
		return
	}
	report.DraftPRURL = res.PRURL
	report.DraftPRNumber = res.PRNumber
	if in.PushRequestID != nil && r.Pool != nil {
		n := int32(res.PRNumber)
		prState := res.PRState
		if err := r.q().SetPushRequestDraftPR(ctx, store.SetPushRequestDraftPRParams{
			ID:       *in.PushRequestID,
			PrUrl:    &res.PRURL,
			PrNumber: &n,
			PrState:  &prState,
		}); err != nil {
			r.Log.Warn("record draft backup PR on push request", "id", *in.PushRequestID, "err", err)
		}
	}
	if in.ChatID != uuid.Nil && r.Pool != nil {
		if err := r.q().AddChatWorkBranch(ctx, store.AddChatWorkBranchParams{
			ChatID:  in.ChatID,
			RepoUrl: in.RepoURL,
			Branch:  in.Branch,
		}); err != nil {
			r.Log.Warn("record work branch on draft backup", "chat", in.ChatID, "branch", in.Branch, "err", err)
		}
	}
	emit("draft_backed_up")
}

// pushBranchObjectsForDraftBackup transfers new commits on branch to a temporary
// staging ref on GitHub using the same two-step token-isolated bundle path as
// push staging, returning the remote's default branch name and temporary ref.
func (r *Runner) pushBranchObjectsForDraftBackup(ctx context.Context, c runCtx, dir, branch, httpsURL, token string) (baseBranch, tempRef string, err error) {
	id := "draft-" + uuid.NewString()
	guestBundle := bundlePath(id)
	tempBare := stageDir(id)
	staging := pushreq.StagingPrefix + id
	defer func() {
		_, _ = r.runScript(context.WithoutCancel(ctx), c.run.ID, "vesper-draft-cleanup", "rm -rf "+shellQuote(tempBare)+" "+shellQuote(guestBundle), nil)
	}()

	out, err := r.runScript(ctx, c.run.ID, "vesper-draft-bundle", BundleScript(dir, "refs/heads/"+branch, guestBundle), nil)
	if err != nil {
		return "", "", fmt.Errorf("bundle %s: %s", branch, lastLine(out, err))
	}
	if !strings.Contains(out, bundleMarker) {
		// Commit objects are already on GitHub; caller will resolve baseBranch and ensure the draft PR.
		return "", "", nil
	}

	if r.usesHostGitAuth() {
		hostTmp, err := os.MkdirTemp("", "vesper-draft-*")
		if err != nil {
			return "", "", err
		}
		defer os.RemoveAll(hostTmp)
		hostBundle := filepath.Join(hostTmp, "draft.bundle")
		if err := copyGuestFileToHost(ctx, r.Backend, c.run.ID.String(), guestBundle, hostBundle, maxHostBundleBytes); err != nil {
			return "", "", fmt.Errorf("read draft bundle: %w", err)
		}
		hostBare := filepath.Join(hostTmp, "draft.git")
		out, err = r.runHostPushBundle(ctx, hostBundle, hostBare, httpsURL, staging, token, true)
		if err != nil {
			return "", "", fmt.Errorf("push draft bundle: %s", PushErrorDetail(out, err))
		}
		if strings.Contains(out, workflowsMarker) {
			return "", staging, errDraftWorkflows
		}
		return markerValue(out, stagedMarker), staging, nil
	}

	out, err = r.runScript(ctx, c.run.ID, "vesper-draft-push", PushBundleScript(guestBundle, tempBare, httpsURL, staging, true, r.isolatesGit()), map[string]string{"GH_TOKEN": token})
	redactedOut := redact(out, map[string]string{"GH_TOKEN": token})
	if err != nil {
		return "", "", fmt.Errorf("push draft bundle: %s", PushErrorDetail(redactedOut, err))
	}
	if strings.Contains(out, workflowsMarker) {
		return "", staging, errDraftWorkflows
	}
	return markerValue(out, stagedMarker), staging, nil
}

// errDraftWorkflows stops a draft backup whose commits change
// .github/workflows/: its branch would run them before the person approves.
var errDraftWorkflows = errors.New("changes .github/workflows/, so it waits for approval instead of a draft backup")

// pushRequestSkipReason returns the person's request to skip the gates
// recorded on a push request's gate report, or "" when they weren't skipped.
func pushRequestSkipReason(raw []byte) string {
	if len(raw) == 0 || string(raw) == "null" {
		return ""
	}
	var rep prgates.Report
	if err := json.Unmarshal(raw, &rep); err != nil || !rep.GatesSkipped {
		return ""
	}
	if reason := prgates.ClipSkipReason(rep.SkipReason); reason != "" {
		return reason
	}
	return "The person asked to skip the PR quality gates."
}

func gateReportBlocksAutoShip(raw []byte) bool {
	if len(raw) == 0 || string(raw) == "null" {
		return false
	}
	var rep prgates.Report
	if err := json.Unmarshal(raw, &rep); err != nil {
		return false
	}
	// Skipped gates never auto-ship: the person approves the push on the card.
	// Neither do workflow changes, which run on GitHub once the branch exists.
	if rep.ConfigModified || rep.GatesSkipped || rep.WorkflowsModified {
		return true
	}
	return rep.Status == prgates.StatusFailed && rep.BlockAutoPush
}

// consecutivePRGateRemediations counts how many consecutive pr_gate_remediation
// turns end at seq (0 for a human-triggered turn, 1 for the first automatic
// remediation turn, etc.).
func consecutivePRGateRemediations(ctx context.Context, q *store.Queries, runID uuid.UUID, seq int32) (int, error) {
	triggers, err := q.RecentRunTurnTriggers(ctx, store.RecentRunTurnTriggersParams{
		RunID: runID,
		Seq:   seq,
	})
	if err != nil {
		return 0, err
	}
	n := 0
	for _, tr := range triggers {
		if tr != runs.TriggerPRGateRemediation {
			break
		}
		n++
	}
	return n, nil
}

// planPRGateRemediation decides whether any staged pending push request from
// this turn should trigger an automatic bounded pr_gate_remediation follow-up
// turn, respecting persona settings, tamper protection, and coordinator token
// budget caps.
func planPRGateRemediation(
	ctx context.Context,
	q *store.Queries,
	chat store.ChatSession,
	run store.Run,
	turn store.RunTurn,
	stagedPushes []store.PushRequest,
) (prompt string, nextAttempt int, maxAttempts int, ok bool, err error) {
	if len(stagedPushes) == 0 {
		return "", 0, 0, false, nil
	}
	if chat.ParentCoordinatorChatID != nil && chat.TokenBudgetCap != nil {
		totalTokens, terr := q.ChatTotalTokens(ctx, chat.ID)
		if terr != nil {
			return "", 0, 0, false, terr
		}
		if totalTokens >= *chat.TokenBudgetCap {
			return "", 0, 0, false, nil
		}
	}
	usedAttempts, err := consecutivePRGateRemediations(ctx, q, run.ID, turn.Seq)
	if err != nil {
		return "", 0, 0, false, err
	}
	nextAttempt = usedAttempts + 1
	fallbackPersona := chatSpeaker(chat)
	personaCache := map[uuid.UUID]prgates.Policy{}
	var targets []prgates.RemediationTarget
	for _, pr := range stagedPushes {
		if pr.State != "pending" || len(pr.GateReport) == 0 {
			continue
		}
		var rep prgates.Report
		if json.Unmarshal(pr.GateReport, &rep) != nil || !prgates.CanAutoRemediate(rep) {
			continue
		}
		pid := pr.PersonaID
		if pid == nil {
			pid = fallbackPersona
		}
		if pid == nil {
			continue
		}
		pol, cached := personaCache[*pid]
		if !cached {
			persona, perr := q.GetPersona(ctx, store.GetPersonaParams{
				ID:          *pid,
				WorkspaceID: chat.WorkspaceID,
				UserID:      chat.CreatedBy,
			})
			if perr != nil {
				continue
			}
			pol = prgates.ParsePolicy(persona.PrGates)
			personaCache[*pid] = pol
		}
		if !pol.AnyEnabled() || !pol.AutoRemediates() {
			continue
		}
		capAttempts := pol.EffectiveMaxRemediationAttempts()
		if nextAttempt > capAttempts {
			continue
		}
		if maxAttempts == 0 || capAttempts < maxAttempts {
			maxAttempts = capAttempts
		}
		targets = append(targets, prgates.RemediationTarget{
			Repository: pr.RepoUrl,
			Branch:     pr.Branch,
			Title:      pr.Title,
			Draft:      pr.Draft,
			Report:     rep,
		})
	}
	if len(targets) == 0 {
		return "", 0, 0, false, nil
	}
	prompt, err = prgates.FormatRemediationPrompt(targets, nextAttempt, maxAttempts, true)
	if err != nil {
		return "", 0, 0, false, nil
	}
	return prompt, nextAttempt, maxAttempts, true, nil
}
