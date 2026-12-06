package vmdeps

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"
)

const (
	// DefaultChannelsBaseURL is NixOS's Hydra-backed channel publication host.
	// GET <base>/<channel>/git-revision redirects to releases.nixos.org and
	// returns the plain 40-character hex commit SHA whose binaries are already
	// built and published on cache.nixos.org.
	DefaultChannelsBaseURL = "https://channels.nixos.org"

	defaultResolveTimeout = 15 * time.Second
	maxGitRevisionBytes   = 128
)

// ChannelResolver resolves a NixOS channel name (such as "nixos-unstable") to
// its latest Hydra-published 40-character nixpkgs git commit SHA.
type ChannelResolver interface {
	ResolveChannel(ctx context.Context, channel string) (string, error)
}

// HydraChannelResolver resolves nixpkgs channel pins from channels.nixos.org.
type HydraChannelResolver struct {
	BaseURL    string
	HTTPClient *http.Client
}

// NewHydraChannelResolver constructs a resolver targeting channels.nixos.org.
func NewHydraChannelResolver() *HydraChannelResolver {
	return &HydraChannelResolver{
		BaseURL:    DefaultChannelsBaseURL,
		HTTPClient: &http.Client{Timeout: defaultResolveTimeout},
	}
}

// ResolveChannel fetches <BaseURL>/<channel>/git-revision, following redirects
// to releases.nixos.org, and validates the returned 40-character hex commit SHA.
func (r *HydraChannelResolver) ResolveChannel(ctx context.Context, channel string) (string, error) {
	ch, err := ValidateNixpkgsChannel(channel)
	if err != nil {
		return "", err
	}
	base := strings.TrimRight(strings.TrimSpace(r.BaseURL), "/")
	if base == "" {
		base = DefaultChannelsBaseURL
	}
	endpoint := base + "/" + url.PathEscape(ch) + "/git-revision"
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint, nil)
	if err != nil {
		return "", fmt.Errorf("build nixpkgs channel request: %w", err)
	}
	req.Header.Set("User-Agent", "vesper-nixpkgs-resolver")

	client := r.HTTPClient
	if client == nil {
		client = &http.Client{Timeout: defaultResolveTimeout}
	}
	res, err := client.Do(req)
	if err != nil {
		return "", fmt.Errorf("resolve nixpkgs channel %q: %w", ch, err)
	}
	defer res.Body.Close()

	if res.StatusCode != http.StatusOK {
		return "", fmt.Errorf("resolve nixpkgs channel %q: upstream returned HTTP %d", ch, res.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(res.Body, maxGitRevisionBytes))
	if err != nil {
		return "", fmt.Errorf("read nixpkgs channel %q revision: %w", ch, err)
	}
	rev, err := ValidateFullNixpkgsRev(string(body))
	if err != nil {
		return "", fmt.Errorf("invalid revision from channel %q: %w", ch, err)
	}
	return rev, nil
}
