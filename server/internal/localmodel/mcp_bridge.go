package localmodel

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

type bearerTransport struct {
	base  http.RoundTripper
	token string
}

func (t *bearerTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	clone := req.Clone(req.Context())
	if t.token != "" {
		clone.Header.Set("Authorization", "Bearer "+t.token)
	}
	base := t.base
	if base == nil {
		base = http.DefaultTransport
	}
	return base.RoundTrip(clone)
}

// defaultLocalMCPTimeout matches the CLI harnesses' 40-minute MCP tool timeout
// so long-running approval tools (request_packages, run_subagents, run_pr_gates)
// behave identically on Ollama/MLX local models.
const defaultLocalMCPTimeout = 2400 * time.Second

func localMCPTimeout() time.Duration {
	if raw := strings.TrimSpace(os.Getenv("VESPER_LOCAL_MCP_TIMEOUT_SEC")); raw != "" {
		if sec, err := strconv.Atoi(raw); err == nil && sec > 0 {
			return time.Duration(sec) * time.Second
		}
	}
	return defaultLocalMCPTimeout
}

// RunCLI executes one `vesper local-harness` turn: connects to Vesper's MCP
// server (when VESPER_LOCAL_MCP_URL is configured and tools aren't disabled),
// runs Client.RunAgentLoop against the local OpenAI-compatible provider, and
// emits newline-delimited JSON StreamEvents to stdout.
func RunCLI(ctx context.Context, args []string, stdout io.Writer) error {
	fs := flag.NewFlagSet("local-harness", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	promptFile := fs.String("prompt-file", "", "path to prompt file")
	modelFlag := fs.String("model", "", "model identifier")
	workspaceDir := fs.String("workspace", "", "workspace root directory")
	sessionFlag := fs.String("session", "", "optional session identifier")
	if err := fs.Parse(args); err != nil {
		return err
	}

	baseURL := strings.TrimSpace(os.Getenv("VESPER_LOCAL_BASE_URL"))
	if baseURL == "" {
		baseURL = "http://127.0.0.1:11434/v1"
	}
	model := strings.TrimSpace(*modelFlag)
	if model == "" {
		model = strings.TrimSpace(os.Getenv("VESPER_LOCAL_MODEL"))
	}
	apiKey := strings.TrimSpace(os.Getenv("VESPER_LOCAL_API_KEY"))
	systemPrompt := strings.TrimSpace(os.Getenv("VESPER_LOCAL_SYSTEM_APPEND"))
	noTools := os.Getenv("VESPER_LOCAL_NO_TOOLS") == "1"
	mcpURL := strings.TrimSpace(os.Getenv("VESPER_LOCAL_MCP_URL"))
	mcpToken := strings.TrimSpace(os.Getenv("VESPER_LOCAL_MCP_TOKEN"))
	_ = sessionFlag

	promptPath := strings.TrimSpace(*promptFile)
	if promptPath == "" {
		return fmt.Errorf("local-harness: --prompt-file is required")
	}
	if !filepath.IsAbs(promptPath) && *workspaceDir != "" {
		promptPath = filepath.Join(*workspaceDir, promptPath)
	}
	rawPrompt, err := os.ReadFile(promptPath)
	if err != nil {
		return fmt.Errorf("local-harness: read prompt: %w", err)
	}

	var tools []ToolDefinition
	var execFn ToolExecutor
	if !noTools && mcpURL != "" {
		mcpClient := mcp.NewClient(&mcp.Implementation{Name: "vesper-local-harness", Version: "1"}, nil)
		httpClient := &http.Client{
			Timeout:   localMCPTimeout(),
			Transport: &bearerTransport{token: mcpToken},
		}
		sess, err := mcpClient.Connect(ctx, &mcp.StreamableClientTransport{
			Endpoint:   mcpURL,
			HTTPClient: httpClient,
		}, nil)
		if err == nil {
			defer sess.Close()
			if list, err := sess.ListTools(ctx, &mcp.ListToolsParams{}); err == nil {
				for _, t := range list.Tools {
					var params json.RawMessage
					if b, err := json.Marshal(t.InputSchema); err == nil && len(b) > 0 && string(b) != "null" {
						params = b
					} else {
						params = json.RawMessage(`{"type":"object","properties":{}}`)
					}
					tools = append(tools, ToolDefinition{
						Type: "function",
						Function: ToolFunctionSchema{
							Name:        t.Name,
							Description: t.Description,
							Parameters:  params,
						},
					})
				}
				execFn = func(callCtx context.Context, name string, argsJSON string) (string, error) {
					var rawArgs map[string]any
					if strings.TrimSpace(argsJSON) != "" {
						_ = json.Unmarshal([]byte(argsJSON), &rawArgs)
					}
					res, err := sess.CallTool(callCtx, &mcp.CallToolParams{
						Name:      name,
						Arguments: rawArgs,
					})
					if err != nil {
						return "", err
					}
					var parts []string
					for _, content := range res.Content {
						if tc, ok := content.(*mcp.TextContent); ok {
							parts = append(parts, tc.Text)
						} else if b, err := json.Marshal(content); err == nil {
							parts = append(parts, string(b))
						}
					}
					out := strings.Join(parts, "\n")
					if res.IsError {
						return "", fmt.Errorf("%s", out)
					}
					return out, nil
				}
			}
		}
	}

	enc := json.NewEncoder(stdout)
	client := NewClient(nil)
	_, err = client.RunAgentLoop(ctx, AgentLoopRequest{
		BaseURL:      baseURL,
		APIKey:       apiKey,
		Model:        model,
		SystemPrompt: systemPrompt,
		UserPrompt:   string(rawPrompt),
		Tools:        tools,
		ToolExecutor: execFn,
		OnEvent: func(ev StreamEvent) {
			_ = enc.Encode(ev)
		},
	})
	return err
}
