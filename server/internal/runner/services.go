package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"sync"
	"sync/atomic"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type serviceNotice struct {
	Kind    string
	Service string
	Detail  string
}

type serviceNoticeHookKey struct{}

func withServiceNoticeHook(ctx context.Context, fn func(serviceNotice)) context.Context {
	if fn == nil {
		return ctx
	}
	return context.WithValue(ctx, serviceNoticeHookKey{}, fn)
}

func notifyServiceNotice(ctx context.Context, notice serviceNotice) {
	if fn, ok := ctx.Value(serviceNoticeHookKey{}).(func(serviceNotice)); ok && fn != nil {
		fn(notice)
	}
}

func (r *Runner) emitLifecycle(ctx context.Context, c runCtx, payload map[string]any) {
	b, _ := json.Marshal(payload)
	r.eventJSON(ctx, c.run.ID, "lifecycle", b)
	r.publishRunEvent(c, "lifecycle", b)
}

// ServiceBackend starts the services a run's spec declares (agentdef.Service)
// next to one turn. The fake backend has no isolation to offer and doesn't
// implement it.
type ServiceBackend interface {
	// StartServices starts services on a new network named for key and waits
	// until each is ready. The turn joins network (ExecSpec.Networks); stop
	// removes the services and the network, and is safe to call once.
	StartServices(ctx context.Context, runID, key string, services []agentdef.Service) (network string, stop func(), err error)
}

// startServices starts the services the run's spec declares for this turn and
// puts what they expose into env. It returns the networks the turn joins and
// a stop to call when the turn ends, or a failure for the run's outcome.
func (r *Runner) startServices(ctx context.Context, c runCtx, turn store.RunTurn, env map[string]string) ([]string, func(), string) {
	services := r.testEnvServices(ctx, c)
	if len(services) == 0 {
		return nil, func() {}, ""
	}
	names := make([]string, len(services))
	for i, s := range services {
		names[i] = s.Name
	}
	sb, ok := r.Backend.(ServiceBackend)
	if !ok {
		// The fake runner shares the host and has no services to start.
		r.emitLifecycle(ctx, c, map[string]any{"state": "services_skipped", "services": names,
			"reason": "the " + r.Backend.Name() + " runner can't start services"})
		return nil, func() {}, ""
	}
	started := time.Now()
	sctx := withServiceNoticeHook(ctx, func(n serviceNotice) {
		if n.Kind == "" {
			return
		}
		payload := map[string]any{"state": n.Kind}
		if n.Service != "" {
			payload["service"] = n.Service
			payload["services"] = []string{n.Service}
		}
		if n.Detail != "" {
			payload["reason"] = n.Detail
		}
		r.emitLifecycle(ctx, c, payload)
	})
	network, stop, err := sb.StartServices(sctx, c.run.ID.String(), fmt.Sprintf("%s-%d", c.run.ID, turn.Seq), services)
	if err != nil {
		return nil, nil, "Couldn't start the run's services: " + err.Error()
	}
	for _, s := range services {
		for k, v := range s.Expose {
			env[k] = v
		}
	}
	r.emitLifecycle(ctx, c, map[string]any{"state": "services_ready", "services": names, "ms": time.Since(started).Milliseconds()})
	return []string{network}, stop, ""
}

// startDockerProxy gives the turn its own sandboxed Docker API (see
// microvm_docker.go) and puts how to reach it into env. A runner without one,
// or one that fails to start, leaves the turn without Docker rather than
// failing it: most turns never need it, and tests that do say so.
func (r *Runner) startDockerProxy(ctx context.Context, c runCtx, turn store.RunTurn, env map[string]string) ([]string, func()) {
	vmCfg := r.resolveChatVMDeps(ctx, c)
	if vmCfg.hasCapability(vmdeps.CapUnfree) {
		env["NIXPKGS_ALLOW_UNFREE"] = "1"
	}
	if !vmCfg.hasCapability(vmdeps.CapMac) {
		env[MacOSEnv] = "0"
	}
	if !vmCfg.hasCapability(vmdeps.CapDocker) {
		return nil, func() {}
	}
	pb, ok := r.Backend.(ProxyBackend)
	if !ok {
		return nil, func() {}
	}
	td, err := pb.StartDockerProxy(ctx, c.run.ID.String(), wsID(c.run), fmt.Sprintf("%s-%d", c.run.ID, turn.Seq))
	if errors.Is(err, errProxyOff) {
		return nil, func() {}
	}
	if err != nil {
		r.Log.Warn("docker proxy", "run", c.run.ID, "err", err)
		r.emitLifecycle(ctx, c, map[string]any{"state": "docker_unavailable", "reason": err.Error()})
		return nil, func() {}
	}
	for k, v := range td.Env {
		env[k] = v
	}
	return []string{td.Network}, td.Stop
}

// turnEnvironment is a turn's services and Docker API, started in the
// background so a coding chat's checkout is prepared meanwhile, and a gated
// chat turn's harness runs meanwhile (gateTurn): on a cold VM each takes
// seconds (dockerd and a database becoming healthy; a clone and package
// installs), and none needs the others to begin.
type turnEnvironment struct {
	cancel    context.CancelFunc
	done      chan struct{}
	exposed   map[string]string // written only before done closes
	networks  []string
	stops     []func()
	failure   string
	stopOnce  sync.Once
	abandoned atomic.Bool // stopped before it was up: its failure is ours, not the turn's
}

func (r *Runner) startTurnEnvironment(ctx context.Context, c runCtx, turn store.RunTurn) *turnEnvironment {
	ctx, cancel := context.WithCancel(ctx)
	te := &turnEnvironment{cancel: cancel, done: make(chan struct{}), exposed: map[string]string{}}
	go func() {
		defer close(te.done)
		networks, stopServices, failure := r.startServices(ctx, c, turn, te.exposed)
		if failure != "" {
			te.failure = failure
			return
		}
		dockerNetworks, stopDocker := r.startDockerProxy(ctx, c, turn, te.exposed)
		// Stopped in reverse: the Docker API before the services.
		te.stops = []func(){stopDocker, stopServices}
		te.networks = append(networks, dockerNetworks...)
	}()
	return te
}

// wait blocks until the environment is up, then adds what it exposes to env
// and returns the networks the turn joins, or a failure for the run.
func (te *turnEnvironment) wait(env map[string]string) ([]string, string) {
	<-te.done
	maps.Copy(env, te.exposed)
	return te.networks, te.failure
}

// serviceEnv waits for the turn's credential-free test services (such as
// TEST_DATABASE_URL and DOCKER_HOST) to finish starting and returns copies of
// their exposed env vars and Docker networks.
func (te *turnEnvironment) serviceEnv(ctx context.Context) (map[string]string, []string) {
	if te == nil {
		return nil, nil
	}
	select {
	case <-te.done:
	case <-ctx.Done():
		return nil, nil
	}
	if te.failure != "" {
		return nil, nil
	}
	out := make(map[string]string, len(te.exposed))
	maps.Copy(out, te.exposed)
	return out, append([]string(nil), te.networks...)
}

// stop removes what started, first abandoning a start still in progress
// (when the turn ends before waiting, e.g. its setup failed).
func (te *turnEnvironment) stop() {
	te.stopOnce.Do(func() {
		select {
		case <-te.done:
		default:
			te.abandoned.Store(true)
			te.cancel()
			<-te.done
		}
		for _, stop := range te.stops {
			stop()
		}
		te.cancel()
	})
}

// gateTurn lets a chat turn's harness start before its environment is up,
// when the backend can gate the turn's shell commands instead (see
// TurnGateBackend). It returns the env that installs the gate and a close to
// defer, or gated false when the turn should wait for the environment.
//
// A gated turn whose services fail keeps running: its shell commands say
// why, which beats failing a turn that may never have needed them.
func (r *Runner) gateTurn(ctx context.Context, c runCtx, turn store.RunTurn, environment *turnEnvironment) (env map[string]string, closeGate func(), gated bool) {
	gb, ok := r.Backend.(TurnGateBackend)
	if c.run.Purpose != "chat" || !ok {
		return nil, nil, false
	}
	_, services := r.Backend.(ServiceBackend)
	_, proxy := r.Backend.(ProxyBackend)
	if !services && !proxy {
		return nil, nil, false // the environment is always empty: nothing to wait for
	}
	ws, key := wsID(c.run), fmt.Sprintf("%s-%d", c.run.ID, turn.Seq)
	env, err := gb.OpenTurnGate(ctx, ws, key)
	if err != nil {
		r.Log.Warn("turn gate; waiting for the environment instead", "run", c.run.ID, "err", err)
		return nil, nil, false
	}
	released := make(chan struct{})
	go func() {
		defer close(released)
		exposed := map[string]string{}
		_, failure := environment.wait(exposed)
		if environment.abandoned.Load() {
			return // the turn ended first: nobody is waiting
		}
		if failure != "" {
			r.emitLifecycle(ctx, c, map[string]any{"state": "services_failed", "reason": failure})
		}
		if err := gb.ReleaseTurnGate(ctx, ws, key, exposed, failure); err != nil {
			r.Log.Warn("release turn gate", "run", c.run.ID, "err", err)
		}
	}()
	closeGate = func() {
		// Abandon a start still in progress, so a quick reply doesn't wait
		// for services it never used.
		environment.stop()
		<-released
		cctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
		defer cancel()
		gb.CloseTurnGate(cctx, ws, key)
	}
	return env, closeGate, true
}
