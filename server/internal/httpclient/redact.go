package httpclient

import (
	"net/url"
	"regexp"
	"strings"
)

// RedactedValue replaces plaintext credentials in agent-facing HTTP Client responses.
const RedactedValue = "[redacted]"

var pureVarPlaceholder = regexp.MustCompile(`^\{\{\s*[a-zA-Z0-9_.:-]+\s*\}\}$`)

func redactSecretValue(raw string) string {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" || pureVarPlaceholder.MatchString(trimmed) {
		return raw
	}
	return RedactedValue
}

func isSensitiveHeader(key string) bool {
	lk := strings.ReplaceAll(strings.ToLower(strings.TrimSpace(key)), "_", "-")
	if lk == "" {
		return false
	}
	switch lk {
	case "authorization", "proxy-authorization", "cookie", "set-cookie",
		"x-api-key", "api-key", "x-auth-token", "x-access-token", "x-csrf-token", "x-xsrf-token":
		return true
	}
	for _, kw := range []string{"secret", "token", "password", "passwd", "apikey", "api-key", "auth", "credential", "private-key", "access-key", "cookie"} {
		if strings.Contains(lk, kw) {
			return true
		}
	}
	return false
}

func isSensitiveName(key string) bool {
	lk := strings.ReplaceAll(strings.ToLower(strings.TrimSpace(key)), "-", "_")
	if lk == "" {
		return false
	}
	if lk == "key" || lk == "pwd" || lk == "pass" {
		return true
	}
	for _, kw := range []string{
		"secret", "token", "password", "passwd", "apikey", "api_key",
		"auth", "credential", "private_key", "access_key", "client_key",
		"signing_key", "encryption_key", "master_key", "bearer", "cookie", "jwt",
		"session_id", "session_key", "session_secret", "session_token",
	} {
		if strings.Contains(lk, kw) {
			return true
		}
	}
	return false
}

// RedactAuth returns a copy of a with plaintext credential fields masked.
// Pure {{variable}} template placeholders are preserved so agents can see
// which variable is referenced without learning raw secret values.
func RedactAuth(a AuthConfig) AuthConfig {
	a.Token = redactSecretValue(a.Token)
	a.Password = redactSecretValue(a.Password)
	a.APIKeyValue = redactSecretValue(a.APIKeyValue)
	if a.OAuth2 != nil {
		cp := *a.OAuth2
		cp.ClientSecret = redactSecretValue(cp.ClientSecret)
		a.OAuth2 = &cp
	}
	return a
}

// RedactHeaders returns a copy of in with sensitive header values masked.
func RedactHeaders(in []KeyValue) []KeyValue {
	if in == nil {
		return nil
	}
	out := make([]KeyValue, len(in))
	for i, kv := range in {
		if isSensitiveHeader(kv.Key) {
			kv.Value = redactSecretValue(kv.Value)
		}
		out[i] = kv
	}
	return out
}

// RedactParams returns a copy of in with sensitive query param values masked.
func RedactParams(in []KeyValue) []KeyValue {
	if in == nil {
		return nil
	}
	out := make([]KeyValue, len(in))
	for i, kv := range in {
		if isSensitiveName(kv.Key) {
			kv.Value = redactSecretValue(kv.Value)
		}
		out[i] = kv
	}
	return out
}

// RedactEnvVars returns a copy of in with secret-backed and sensitive variable values masked.
func RedactEnvVars(in []EnvVar) []EnvVar {
	if in == nil {
		return nil
	}
	out := make([]EnvVar, len(in))
	for i, v := range in {
		if v.SecretHandle != "" {
			if strings.TrimSpace(v.Value) != "" {
				v.Value = RedactedValue
			}
		} else if isSensitiveName(v.Key) {
			v.Value = redactSecretValue(v.Value)
		}
		out[i] = v
	}
	return out
}

// RedactURL masks embedded userinfo passwords and sensitive query parameters in a URL.
func RedactURL(raw string) string {
	u, err := url.Parse(raw)
	if err != nil {
		return raw
	}
	changed := false
	if u.User != nil {
		if _, hasPass := u.User.Password(); hasPass {
			u.User = url.UserPassword(u.User.Username(), RedactedValue)
			changed = true
		}
	}
	if u.RawQuery != "" {
		q := u.Query()
		for k, vals := range q {
			if !isSensitiveName(k) {
				continue
			}
			for i, v := range vals {
				redacted := redactSecretValue(v)
				if redacted != v {
					vals[i] = redacted
					changed = true
				}
			}
			q[k] = vals
		}
		if changed {
			u.RawQuery = q.Encode()
		}
	}
	if !changed {
		return raw
	}
	return u.String()
}

// RedactWorkspace returns a copy of w safe to return to an agent.
func RedactWorkspace(w Workspace) Workspace {
	w.DefaultAuth = RedactAuth(w.DefaultAuth)
	w.DefaultHeaders = RedactHeaders(w.DefaultHeaders)
	w.DefaultVars = RedactEnvVars(w.DefaultVars)
	return w
}

// RedactEnvironment returns a copy of e safe to return to an agent.
func RedactEnvironment(e Environment) Environment {
	e.Variables = RedactEnvVars(e.Variables)
	return e
}

// RedactFolder returns a copy of f safe to return to an agent.
func RedactFolder(f Folder) Folder {
	f.DefaultAuth = RedactAuth(f.DefaultAuth)
	f.DefaultHeaders = RedactHeaders(f.DefaultHeaders)
	return f
}

// RedactRequest returns a copy of r safe to return to an agent.
func RedactRequest(r Request) Request {
	r.URL = RedactURL(r.URL)
	r.Params = RedactParams(r.Params)
	r.Headers = RedactHeaders(r.Headers)
	r.Auth = RedactAuth(r.Auth)
	return r
}

// RedactWorkspaceBundle returns a copy of b with all plaintext credentials redacted.
func RedactWorkspaceBundle(b WorkspaceBundle) WorkspaceBundle {
	b.Workspace = RedactWorkspace(b.Workspace)
	if b.Environments != nil {
		envs := make([]Environment, len(b.Environments))
		for i, e := range b.Environments {
			envs[i] = RedactEnvironment(e)
		}
		b.Environments = envs
	}
	if b.Folders != nil {
		folders := make([]Folder, len(b.Folders))
		for i, f := range b.Folders {
			folders[i] = RedactFolder(f)
		}
		b.Folders = folders
	}
	if b.Requests != nil {
		reqs := make([]Request, len(b.Requests))
		for i, r := range b.Requests {
			reqs[i] = RedactRequest(r)
		}
		b.Requests = reqs
	}
	return b
}
