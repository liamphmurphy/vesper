// Package localmodel implements an OpenAI-compatible client, streaming
// tool-calling agent loop, provider management, and local-only privacy lock
// enforcement for local/offline LLM runtimes (Ollama, MLX, llama.cpp, LM
// Studio, OpenAI-compatible LAN servers, and Apple FoundationModels bridges).
package localmodel

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"sort"
	"strings"
	"time"
)

const (
	defaultMaxIterations    = 12
	defaultHTTPTimeout      = 5 * time.Minute
	discoverHTTPTimeout     = 15 * time.Second
	AppleFoundationTokenEnv = "VESPER_APPLE_FOUNDATION_TOKEN"
)

// DiscoveredModel describes a model advertised by a local provider.
type DiscoveredModel struct {
	ID            string `json:"id"`
	OwnedBy       string `json:"owned_by,omitempty"`
	ContextWindow int    `json:"context_window,omitempty"`
}

// ChatMessage is an OpenAI-compatible chat message.
type ChatMessage struct {
	Role       string     `json:"role"`
	Content    string     `json:"content,omitempty"`
	Name       string     `json:"name,omitempty"`
	ToolCallID string     `json:"tool_call_id,omitempty"`
	ToolCalls  []ToolCall `json:"tool_calls,omitempty"`
}

// ToolDefinition is an OpenAI-compatible function tool specification.
type ToolDefinition struct {
	Type     string             `json:"type"`
	Function ToolFunctionSchema `json:"function"`
}

// ToolFunctionSchema describes a callable function tool.
type ToolFunctionSchema struct {
	Name        string          `json:"name"`
	Description string          `json:"description,omitempty"`
	Parameters  json.RawMessage `json:"parameters,omitempty"`
}

// ToolCall is a model-requested tool invocation.
type ToolCall struct {
	ID       string           `json:"id"`
	Type     string           `json:"type"`
	Function ToolCallFunction `json:"function"`
}

// ToolCallFunction carries the tool name and JSON arguments string.
type ToolCallFunction struct {
	Name      string `json:"name"`
	Arguments string `json:"arguments"`
}

// TokenUsage tracks prompt and completion token counts.
type TokenUsage struct {
	PromptTokens     int64 `json:"prompt_tokens"`
	CompletionTokens int64 `json:"completion_tokens"`
	TotalTokens      int64 `json:"total_tokens,omitempty"`
}

// ChatCompletionRequest configures a single streaming chat completion request.
type ChatCompletionRequest struct {
	BaseURL     string
	APIKey      string
	Model       string
	Messages    []ChatMessage
	Tools       []ToolDefinition
	Temperature *float64
	MaxTokens   int
}

// StreamDelta is emitted incrementally during ChatCompletionStream.
type StreamDelta struct {
	Content      string
	ToolCall     *ToolCall
	FinishReason string
	Usage        *TokenUsage
}

// ChatCompletionResult is the accumulated result of one streaming completion.
type ChatCompletionResult struct {
	Content      string
	ToolCalls    []ToolCall
	FinishReason string
	Usage        TokenUsage
}

// ToolExecutor runs a single tool call and returns its string output.
type ToolExecutor func(ctx context.Context, name, argsJSON string) (string, error)

// StreamEvent is a structured event emitted by RunAgentLoop (and serialized as
// JSON lines by the local-harness CLI for harness.LocalHarness).
type StreamEvent struct {
	Type       string      `json:"type"` // text_delta | tool_call | tool_result | usage | done | error
	Text       string      `json:"text,omitempty"`
	ToolCallID string      `json:"tool_call_id,omitempty"`
	ToolName   string      `json:"tool_name,omitempty"`
	ToolArgs   string      `json:"tool_args,omitempty"`
	ToolOutput string      `json:"tool_output,omitempty"`
	IsError    bool        `json:"is_error,omitempty"`
	Usage      *TokenUsage `json:"usage,omitempty"`
	Iteration  int         `json:"iteration,omitempty"`
	Error      string      `json:"error,omitempty"`
	SessionID  string      `json:"session_id,omitempty"`
	Model      string      `json:"model,omitempty"`
}

// AgentLoopRequest configures RunAgentLoop.
type AgentLoopRequest struct {
	BaseURL       string
	APIKey        string
	Model         string
	SystemPrompt  string
	UserPrompt    string
	History       []ChatMessage
	Tools         []ToolDefinition
	ToolExecutor  ToolExecutor
	MaxIterations int
	Temperature   *float64
	MaxTokens     int
	OnEvent       func(StreamEvent)
}

// AgentLoopResult summarizes the completed agent loop.
type AgentLoopResult struct {
	Final                string
	Messages             []ChatMessage
	Usage                TokenUsage
	Iterations           int
	MaxIterationsReached bool
}

// Client talks to local and LAN OpenAI-compatible / Ollama model endpoints.
type Client struct {
	HTTPClient *http.Client
}

// NewClient returns a Client using hc (or a default http.Client when nil).
func NewClient(hc *http.Client) *Client {
	return &Client{HTTPClient: hc}
}

func (c *Client) httpClient() *http.Client {
	if c != nil && c.HTTPClient != nil {
		return c.HTTPClient
	}
	return &http.Client{Timeout: defaultHTTPTimeout}
}

var (
	tailscaleCGNAT = netip.MustParsePrefix("100.64.0.0/10")
	ipv4LinkLocal  = netip.MustParsePrefix("169.254.0.0/16")
	ipv6LinkLocal  = netip.MustParsePrefix("fe80::/10")
	ipv6ULA        = netip.MustParsePrefix("fc00::/7")
	rfc1918A       = netip.MustParsePrefix("10.0.0.0/8")
	rfc1918B       = netip.MustParsePrefix("172.16.0.0/12")
	rfc1918C       = netip.MustParsePrefix("192.168.0.0/16")
)

// ValidateLocalBaseURL permits loopback (127.0.0.1, localhost, ::1,
// host.docker.internal), private RFC1918 / Tailscale (100.64.0.0/10) LAN
// addresses, or HTTPS endpoints, and rejects link-local metadata addresses,
// file:// URLs, and unencrypted public HTTP endpoints.
func ValidateLocalBaseURL(raw string) error {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return errors.New("localmodel: base_url is required")
	}
	u, err := url.Parse(raw)
	if err != nil {
		return fmt.Errorf("localmodel: invalid base_url: %w", err)
	}
	scheme := strings.ToLower(u.Scheme)
	if scheme != "http" && scheme != "https" {
		return fmt.Errorf("localmodel: unsupported URL scheme %q (must be http or https)", u.Scheme)
	}
	host := strings.ToLower(strings.TrimSpace(u.Hostname()))
	if host == "" {
		return errors.New("localmodel: base_url must include a host")
	}
	// Reject well-known cloud metadata hostnames regardless of scheme.
	if host == "metadata.google.internal" || host == "metadata" || strings.HasSuffix(host, ".metadata.google.internal") {
		return fmt.Errorf("localmodel: metadata host %q is not allowed", host)
	}

	if addr, err := netip.ParseAddr(host); err == nil {
		addr = addr.Unmap()
		if addr.IsUnspecified() || addr.IsMulticast() || addr.IsLinkLocalUnicast() || addr.IsLinkLocalMulticast() || ipv4LinkLocal.Contains(addr) || ipv6LinkLocal.Contains(addr) {
			return fmt.Errorf("localmodel: address %q is not allowed", host)
		}
		if scheme == "https" {
			return nil
		}
		if addr.IsLoopback() || rfc1918A.Contains(addr) || rfc1918B.Contains(addr) || rfc1918C.Contains(addr) || tailscaleCGNAT.Contains(addr) || ipv6ULA.Contains(addr) {
			return nil
		}
		return fmt.Errorf("localmodel: plain http is only allowed for loopback, RFC1918, or Tailscale addresses (got %q)", host)
	}

	if scheme == "https" {
		return nil
	}
	// Plain HTTP hostnames: allow loopback / Docker host / mDNS .local / Tailscale MagicDNS .ts.net.
	if host == "localhost" || strings.HasSuffix(host, ".localhost") || host == "host.docker.internal" || strings.HasSuffix(host, ".local") || strings.HasSuffix(host, ".ts.net") {
		return nil
	}
	return fmt.Errorf("localmodel: plain http host %q must be localhost, host.docker.internal, a private/Tailscale IP, or use https", host)
}

// IsLoopbackURL reports whether raw is an HTTP(S) URL targeting a strict
// loopback host (127.0.0.0/8, ::1, or exact "localhost").
func IsLoopbackURL(raw string) bool {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil {
		return false
	}
	scheme := strings.ToLower(u.Scheme)
	if scheme != "http" && scheme != "https" {
		return false
	}
	host := strings.ToLower(strings.TrimSpace(u.Hostname()))
	if host == "" {
		return false
	}
	if host == "localhost" {
		return true
	}
	if addr, err := netip.ParseAddr(host); err == nil {
		return addr.Unmap().IsLoopback()
	}
	return false
}

// EffectiveAPIKey returns the bearer token to attach to requests for a provider.
// If an explicit apiKey is stored on the provider, it is returned as-is.
// Otherwise, for KindAppleFoundation providers targeting a loopback URL, it
// returns the per-launch VESPER_APPLE_FOUNDATION_TOKEN from the environment.
// It NEVER returns VESPER_APPLE_FOUNDATION_TOKEN for non-apple_foundation
// providers or non-loopback hosts.
func EffectiveAPIKey(kind, baseURL, configuredAPIKey string) string {
	if configuredAPIKey != "" {
		return configuredAPIKey
	}
	if strings.TrimSpace(kind) != KindAppleFoundation {
		return ""
	}
	if !IsLoopbackURL(baseURL) {
		return ""
	}
	return strings.TrimSpace(os.Getenv(AppleFoundationTokenEnv))
}

// normalizeEndpoints returns the OpenAI /v1 base and the root URL (for Ollama /api/tags).
func normalizeEndpoints(baseURL string) (v1Base, rootBase string) {
	trimmed := strings.TrimRight(strings.TrimSpace(baseURL), "/")
	if strings.HasSuffix(strings.ToLower(trimmed), "/v1") {
		return trimmed, strings.TrimRight(trimmed[:len(trimmed)-3], "/")
	}
	return trimmed + "/v1", trimmed
}

// DiscoverModels queries /v1/models and falls back to Ollama's /api/tags.
func DiscoverModels(ctx context.Context, baseURL, apiKey string) ([]DiscoveredModel, error) {
	return NewClient(nil).DiscoverModels(ctx, baseURL, apiKey)
}

// DiscoverModels queries /v1/models and falls back to Ollama's /api/tags.
func (c *Client) DiscoverModels(ctx context.Context, baseURL, apiKey string) ([]DiscoveredModel, error) {
	if err := ValidateLocalBaseURL(baseURL); err != nil {
		return nil, err
	}
	if _, hasDeadline := ctx.Deadline(); !hasDeadline {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, discoverHTTPTimeout)
		defer cancel()
	}

	v1Base, rootBase := normalizeEndpoints(baseURL)

	models, err := c.fetchOpenAIModels(ctx, v1Base+"/models", apiKey)
	if err == nil && len(models) > 0 {
		return dedupeAndSortModels(models), nil
	}
	firstErr := err

	ollamaModels, ollamaErr := c.fetchOllamaTags(ctx, rootBase+"/api/tags", apiKey)
	if ollamaErr == nil && len(ollamaModels) > 0 {
		return dedupeAndSortModels(ollamaModels), nil
	}

	if firstErr == nil {
		// /v1/models returned 200 with an empty list.
		return []DiscoveredModel{}, nil
	}
	return nil, firstErr
}

func (c *Client) fetchOpenAIModels(ctx context.Context, endpoint, apiKey string) ([]DiscoveredModel, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "application/json")
	if apiKey != "" {
		req.Header.Set("Authorization", "Bearer "+apiKey)
	}
	resp, err := c.httpClient().Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if err != nil {
		return nil, err
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("localmodel: GET %s returned %d: %s", endpoint, resp.StatusCode, strings.TrimSpace(string(body)))
	}

	var parsed struct {
		Data []struct {
			ID               string `json:"id"`
			OwnedBy          string `json:"owned_by"`
			ContextWindow    int    `json:"context_window"`
			ContextLength    int    `json:"context_length"`
			MaxContextLength int    `json:"max_context_length"`
			MaxModelLen      int    `json:"max_model_len"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &parsed); err != nil {
		return nil, fmt.Errorf("localmodel: decode %s: %w", endpoint, err)
	}
	out := make([]DiscoveredModel, 0, len(parsed.Data))
	for _, m := range parsed.Data {
		id := strings.TrimSpace(m.ID)
		if id == "" {
			continue
		}
		cw := m.ContextWindow
		if cw == 0 {
			cw = m.ContextLength
		}
		if cw == 0 {
			cw = m.MaxContextLength
		}
		if cw == 0 {
			cw = m.MaxModelLen
		}
		out = append(out, DiscoveredModel{
			ID:            id,
			OwnedBy:       strings.TrimSpace(m.OwnedBy),
			ContextWindow: cw,
		})
	}
	return out, nil
}

func (c *Client) fetchOllamaTags(ctx context.Context, endpoint, apiKey string) ([]DiscoveredModel, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "application/json")
	if apiKey != "" {
		req.Header.Set("Authorization", "Bearer "+apiKey)
	}
	resp, err := c.httpClient().Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if err != nil {
		return nil, err
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("localmodel: GET %s returned %d: %s", endpoint, resp.StatusCode, strings.TrimSpace(string(body)))
	}

	var parsed struct {
		Models []struct {
			Name    string `json:"name"`
			Model   string `json:"model"`
			Details struct {
				Family string `json:"family"`
			} `json:"details"`
		} `json:"models"`
	}
	if err := json.Unmarshal(body, &parsed); err != nil {
		return nil, fmt.Errorf("localmodel: decode %s: %w", endpoint, err)
	}
	out := make([]DiscoveredModel, 0, len(parsed.Models))
	for _, m := range parsed.Models {
		id := strings.TrimSpace(m.Name)
		if id == "" {
			id = strings.TrimSpace(m.Model)
		}
		if id == "" {
			continue
		}
		ownedBy := "ollama"
		if m.Details.Family != "" {
			ownedBy = m.Details.Family
		}
		out = append(out, DiscoveredModel{
			ID:      id,
			OwnedBy: ownedBy,
		})
	}
	return out, nil
}

func dedupeAndSortModels(in []DiscoveredModel) []DiscoveredModel {
	seen := make(map[string]DiscoveredModel, len(in))
	for _, m := range in {
		if existing, ok := seen[m.ID]; !ok {
			seen[m.ID] = m
		} else {
			if existing.OwnedBy == "" {
				existing.OwnedBy = m.OwnedBy
			}
			if existing.ContextWindow == 0 {
				existing.ContextWindow = m.ContextWindow
			}
			seen[m.ID] = existing
		}
	}
	out := make([]DiscoveredModel, 0, len(seen))
	for _, m := range seen {
		out = append(out, m)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	return out
}

// ChatCompletionStream streams a chat completion from an OpenAI-compatible
// endpoint using the default HTTP client.
func ChatCompletionStream(ctx context.Context, req ChatCompletionRequest, onDelta func(StreamDelta)) (ChatCompletionResult, error) {
	return NewClient(nil).ChatCompletionStream(ctx, req, onDelta)
}

// ChatCompletionStream sends a streaming POST /v1/chat/completions request and
// parses OpenAI SSE chunks (delta.content, delta.tool_calls, and usage).
func (c *Client) ChatCompletionStream(ctx context.Context, req ChatCompletionRequest, onDelta func(StreamDelta)) (ChatCompletionResult, error) {
	if err := ValidateLocalBaseURL(req.BaseURL); err != nil {
		return ChatCompletionResult{}, err
	}
	if strings.TrimSpace(req.Model) == "" {
		return ChatCompletionResult{}, errors.New("localmodel: model is required")
	}

	v1Base, _ := normalizeEndpoints(req.BaseURL)
	endpoint := v1Base + "/chat/completions"

	payload := map[string]any{
		"model":          req.Model,
		"messages":       req.Messages,
		"stream":         true,
		"stream_options": map[string]any{"include_usage": true},
	}
	if len(req.Tools) > 0 {
		payload["tools"] = req.Tools
	}
	if req.Temperature != nil {
		payload["temperature"] = *req.Temperature
	}
	if req.MaxTokens > 0 {
		payload["max_tokens"] = req.MaxTokens
	}

	rawBody, err := json.Marshal(payload)
	if err != nil {
		return ChatCompletionResult{}, err
	}

	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(rawBody))
	if err != nil {
		return ChatCompletionResult{}, err
	}
	httpReq.Header.Set("Content-Type", "application/json")
	httpReq.Header.Set("Accept", "text/event-stream, application/json")
	if req.APIKey != "" {
		httpReq.Header.Set("Authorization", "Bearer "+req.APIKey)
	}

	resp, err := c.httpClient().Do(httpReq)
	if err != nil {
		return ChatCompletionResult{}, err
	}
	defer resp.Body.Close()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		errBody, _ := io.ReadAll(io.LimitReader(resp.Body, 64<<10))
		return ChatCompletionResult{}, fmt.Errorf("localmodel: POST %s returned %d: %s", endpoint, resp.StatusCode, strings.TrimSpace(string(errBody)))
	}

	// Some local bridges ignore stream=true and return a single JSON response.
	ct := strings.ToLower(resp.Header.Get("Content-Type"))
	if strings.Contains(ct, "application/json") && !strings.Contains(ct, "text/event-stream") {
		return parseNonStreamingCompletion(resp.Body, onDelta)
	}

	return parseSSECompletion(ctx, resp.Body, onDelta)
}

type sseChunk struct {
	Choices []struct {
		Index        int     `json:"index"`
		FinishReason *string `json:"finish_reason"`
		Delta        struct {
			Role      string `json:"role"`
			Content   string `json:"content"`
			ToolCalls []struct {
				Index    int    `json:"index"`
				ID       string `json:"id"`
				Type     string `json:"type"`
				Function struct {
					Name      string `json:"name"`
					Arguments string `json:"arguments"`
				} `json:"function"`
			} `json:"tool_calls"`
		} `json:"delta"`
	} `json:"choices"`
	Usage *TokenUsage `json:"usage"`
}

func parseNonStreamingCompletion(r io.Reader, onDelta func(StreamDelta)) (ChatCompletionResult, error) {
	body, err := io.ReadAll(io.LimitReader(r, 16<<20))
	if err != nil {
		return ChatCompletionResult{}, err
	}
	var resp struct {
		Choices []struct {
			FinishReason string      `json:"finish_reason"`
			Message      ChatMessage `json:"message"`
		} `json:"choices"`
		Usage *TokenUsage `json:"usage"`
	}
	if err := json.Unmarshal(body, &resp); err != nil {
		return ChatCompletionResult{}, fmt.Errorf("localmodel: decode completion JSON: %w", err)
	}
	var out ChatCompletionResult
	if len(resp.Choices) > 0 {
		out.Content = resp.Choices[0].Message.Content
		out.ToolCalls = resp.Choices[0].Message.ToolCalls
		out.FinishReason = resp.Choices[0].FinishReason
	}
	if resp.Usage != nil {
		out.Usage = *resp.Usage
	}
	if onDelta != nil {
		if out.Content != "" {
			onDelta(StreamDelta{Content: out.Content})
		}
		if resp.Usage != nil {
			u := *resp.Usage
			onDelta(StreamDelta{Usage: &u})
		}
	}
	return out, nil
}

func parseSSECompletion(ctx context.Context, r io.Reader, onDelta func(StreamDelta)) (ChatCompletionResult, error) {
	reader := bufio.NewReaderSize(r, 64<<10)
	var (
		contentBuf strings.Builder
		toolByIdx  = map[int]*ToolCall{}
		toolOrder  []int
		res        ChatCompletionResult
	)

	for {
		if err := ctx.Err(); err != nil {
			return ChatCompletionResult{}, err
		}
		line, err := reader.ReadString('\n')
		if len(line) > 0 {
			trimmed := strings.TrimSpace(line)
			if strings.HasPrefix(trimmed, "data:") {
				data := strings.TrimSpace(strings.TrimPrefix(trimmed, "data:"))
				if data == "[DONE]" {
					break
				}
				if data != "" {
					var chunk sseChunk
					if uerr := json.Unmarshal([]byte(data), &chunk); uerr == nil {
						if chunk.Usage != nil {
							res.Usage = *chunk.Usage
							if onDelta != nil {
								u := *chunk.Usage
								onDelta(StreamDelta{Usage: &u})
							}
						}
						for _, ch := range chunk.Choices {
							if ch.Delta.Content != "" {
								contentBuf.WriteString(ch.Delta.Content)
								if onDelta != nil {
									onDelta(StreamDelta{Content: ch.Delta.Content})
								}
							}
							for _, tc := range ch.Delta.ToolCalls {
								acc, ok := toolByIdx[tc.Index]
								if !ok {
									acc = &ToolCall{Type: "function"}
									toolByIdx[tc.Index] = acc
									toolOrder = append(toolOrder, tc.Index)
								}
								if tc.ID != "" {
									acc.ID = tc.ID
								}
								if tc.Type != "" {
									acc.Type = tc.Type
								}
								if tc.Function.Name != "" {
									acc.Function.Name += tc.Function.Name
								}
								if tc.Function.Arguments != "" {
									acc.Function.Arguments += tc.Function.Arguments
								}
							}
							if ch.FinishReason != nil && *ch.FinishReason != "" {
								res.FinishReason = *ch.FinishReason
								if onDelta != nil {
									onDelta(StreamDelta{FinishReason: res.FinishReason})
								}
							}
						}
					}
				}
			}
		}
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			if ctx.Err() != nil {
				return ChatCompletionResult{}, ctx.Err()
			}
			return ChatCompletionResult{}, err
		}
	}

	sort.Ints(toolOrder)
	res.Content = contentBuf.String()
	for i, idx := range toolOrder {
		tc := *toolByIdx[idx]
		if tc.ID == "" {
			tc.ID = fmt.Sprintf("call_%d", i+1)
		}
		if tc.Type == "" {
			tc.Type = "function"
		}
		res.ToolCalls = append(res.ToolCalls, tc)
	}
	return res, nil
}

// RunAgentLoop executes a multi-turn OpenAI tool-calling loop using the default client.
func RunAgentLoop(ctx context.Context, req AgentLoopRequest) (AgentLoopResult, error) {
	return NewClient(nil).RunAgentLoop(ctx, req)
}

// RunAgentLoop runs a streaming chat completion loop with tool calling,
// emitting structured StreamEvent callbacks and honoring context cancellation.
func (c *Client) RunAgentLoop(ctx context.Context, req AgentLoopRequest) (AgentLoopResult, error) {
	if err := ValidateLocalBaseURL(req.BaseURL); err != nil {
		return AgentLoopResult{}, err
	}
	if strings.TrimSpace(req.Model) == "" {
		return AgentLoopResult{}, errors.New("localmodel: model is required")
	}

	maxIter := req.MaxIterations
	if maxIter <= 0 {
		maxIter = defaultMaxIterations
	}

	emit := func(ev StreamEvent) {
		if req.OnEvent != nil {
			req.OnEvent(ev)
		}
	}

	messages := make([]ChatMessage, 0, len(req.History)+2)
	if strings.TrimSpace(req.SystemPrompt) != "" {
		messages = append(messages, ChatMessage{Role: "system", Content: req.SystemPrompt})
	}
	messages = append(messages, req.History...)
	if strings.TrimSpace(req.UserPrompt) != "" {
		messages = append(messages, ChatMessage{Role: "user", Content: req.UserPrompt})
	}

	var totalUsage TokenUsage
	var lastContent string

	for iter := 1; iter <= maxIter; iter++ {
		if err := ctx.Err(); err != nil {
			return AgentLoopResult{Final: lastContent, Messages: messages, Usage: totalUsage, Iterations: iter - 1}, err
		}

		compRes, err := c.ChatCompletionStream(ctx, ChatCompletionRequest{
			BaseURL:     req.BaseURL,
			APIKey:      req.APIKey,
			Model:       req.Model,
			Messages:    messages,
			Tools:       req.Tools,
			Temperature: req.Temperature,
			MaxTokens:   req.MaxTokens,
		}, func(d StreamDelta) {
			if d.Content != "" {
				emit(StreamEvent{
					Type:      "text_delta",
					Text:      d.Content,
					Iteration: iter,
					Model:     req.Model,
				})
			}
		})
		if err != nil {
			emit(StreamEvent{
				Type:      "error",
				Error:     err.Error(),
				IsError:   true,
				Iteration: iter,
				Model:     req.Model,
			})
			return AgentLoopResult{Final: lastContent, Messages: messages, Usage: totalUsage, Iterations: iter}, err
		}

		totalUsage.PromptTokens += compRes.Usage.PromptTokens
		totalUsage.CompletionTokens += compRes.Usage.CompletionTokens
		totalUsage.TotalTokens = totalUsage.PromptTokens + totalUsage.CompletionTokens
		if compRes.Usage.PromptTokens > 0 || compRes.Usage.CompletionTokens > 0 {
			u := compRes.Usage
			emit(StreamEvent{
				Type:      "usage",
				Usage:     &u,
				Iteration: iter,
				Model:     req.Model,
			})
		}

		if compRes.Content != "" {
			lastContent = compRes.Content
		}

		messages = append(messages, ChatMessage{
			Role:      "assistant",
			Content:   compRes.Content,
			ToolCalls: compRes.ToolCalls,
		})

		if len(compRes.ToolCalls) == 0 {
			u := totalUsage
			emit(StreamEvent{
				Type:      "done",
				Text:      lastContent,
				Usage:     &u,
				Iteration: iter,
				Model:     req.Model,
			})
			return AgentLoopResult{
				Final:      lastContent,
				Messages:   messages,
				Usage:      totalUsage,
				Iterations: iter,
			}, nil
		}

		for _, tc := range compRes.ToolCalls {
			if err := ctx.Err(); err != nil {
				return AgentLoopResult{Final: lastContent, Messages: messages, Usage: totalUsage, Iterations: iter}, err
			}
			emit(StreamEvent{
				Type:       "tool_call",
				ToolCallID: tc.ID,
				ToolName:   tc.Function.Name,
				ToolArgs:   tc.Function.Arguments,
				Iteration:  iter,
				Model:      req.Model,
			})

			var (
				toolOut string
				isErr   bool
			)
			if req.ToolExecutor == nil {
				toolOut = "tool execution is not configured"
				isErr = true
			} else {
				out, execErr := req.ToolExecutor(ctx, tc.Function.Name, tc.Function.Arguments)
				if execErr != nil {
					if ctx.Err() != nil {
						return AgentLoopResult{Final: lastContent, Messages: messages, Usage: totalUsage, Iterations: iter}, ctx.Err()
					}
					toolOut = execErr.Error()
					isErr = true
				} else {
					toolOut = out
				}
			}

			emit(StreamEvent{
				Type:       "tool_result",
				ToolCallID: tc.ID,
				ToolName:   tc.Function.Name,
				ToolOutput: toolOut,
				IsError:    isErr,
				Iteration:  iter,
				Model:      req.Model,
			})

			messages = append(messages, ChatMessage{
				Role:       "tool",
				ToolCallID: tc.ID,
				Name:       tc.Function.Name,
				Content:    toolOut,
			})
		}
	}

	u := totalUsage
	emit(StreamEvent{
		Type:      "done",
		Text:      lastContent,
		Usage:     &u,
		Iteration: maxIter,
		Model:     req.Model,
	})
	return AgentLoopResult{
		Final:                lastContent,
		Messages:             messages,
		Usage:                totalUsage,
		Iterations:           maxIter,
		MaxIterationsReached: true,
	}, nil
}
