// Package secrets stores credentials encrypted at rest (AES-256-GCM, key from
// SECRETS_KEY) and hands them only to the broker and the runner. The API is
// write-only: values never leave the server through it.
package secrets

import (
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"golang.org/x/crypto/ssh"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// ErrNoKey means SECRETS_KEY isn't configured, so secrets can't be stored or read.
var ErrNoKey = errors.New("secrets: SECRETS_KEY is not set")

// Box seals values with one AES-256-GCM key.
type Box struct{ aead cipher.AEAD }

// NewBox parses a base64 32-byte key (openssl rand -base64 32). An empty
// key returns a nil Box: storing secrets is then refused with ErrNoKey.
func NewBox(b64 string) (*Box, error) {
	if strings.TrimSpace(b64) == "" {
		return nil, nil
	}
	key, err := base64.StdEncoding.DecodeString(strings.TrimSpace(b64))
	if err != nil || len(key) != 32 {
		return nil, errors.New("secrets: SECRETS_KEY must be 32 bytes, base64 (openssl rand -base64 32)")
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, err
	}
	aead, err := cipher.NewGCM(block)
	if err != nil {
		return nil, err
	}
	return &Box{aead: aead}, nil
}

// aad binds a ciphertext to the secret's identity, so a value can't be moved
// to another name or workspace by editing rows in the database.
func aad(ws uuid.UUID, name string) []byte {
	return []byte(ws.String() + "|workspace|" + name)
}

func (b *Box) seal(ws uuid.UUID, name string, plaintext []byte) (nonce, ct []byte, err error) {
	nonce = make([]byte, b.aead.NonceSize())
	if _, err := rand.Read(nonce); err != nil {
		return nil, nil, err
	}
	return nonce, b.aead.Seal(nil, nonce, plaintext, aad(ws, name)), nil
}

func (b *Box) open(ws uuid.UUID, name string, nonce, ct []byte) ([]byte, error) {
	pt, err := b.aead.Open(nil, nonce, ct, aad(ws, name))
	if err != nil {
		return nil, fmt.Errorf("secrets: %s can't be decrypted (wrong SECRETS_KEY, or the row was tampered with)", name)
	}
	return pt, nil
}

// Seal encrypts data bound to scope, for tables that hold their own ciphertext.
func (b *Box) Seal(ws uuid.UUID, scope string, plaintext []byte) (nonce, ct []byte, err error) {
	return b.seal(ws, scope, plaintext)
}

// Open decrypts what Seal produced for the same workspace and scope.
func (b *Box) Open(ws uuid.UUID, scope string, nonce, ct []byte) ([]byte, error) {
	return b.open(ws, scope, nonce, ct)
}

var nameRe = regexp.MustCompile(`^[a-z][a-z0-9-]*:[a-z0-9][a-z0-9-]*$`)

// DefaultGrants maps well-known secret names to the scope they back. A
// secret with a grant is injected only when that scope is allowed (§6.3).
var DefaultGrants = map[string]string{
	"git:pat":             "repo:write",
	"git:ssh":             "repo:write",
	"db:staging":          "db:migrate",
	"db:staging-readonly": "db:read-staging",
	"deploy:staging":      "deploy:staging",
}

type Service struct {
	Q   *store.Queries
	Box *Box
}

type SetInput struct {
	Name        string
	Value       string
	GrantsScope string // "" = default for the name, if any
}

// Set creates or replaces a secret's value.
func (s *Service) Set(ctx context.Context, ws uuid.UUID, by uuid.UUID, in SetInput) (store.Secret, error) {
	if s.Box == nil {
		return store.Secret{}, ErrNoKey
	}
	name := strings.ToLower(strings.TrimSpace(in.Name))
	if !nameRe.MatchString(name) {
		return store.Secret{}, apperr.Invalid("name", "must look like kind:name, e.g. git:pat or harness:anthropic")
	}
	if in.Value == "" || len(in.Value) > 16<<10 || !utf8.ValidString(in.Value) {
		return store.Secret{}, apperr.Invalid("value", "must be 1 B–16 KB of text")
	}
	if name == "git:ssh" {
		var err error
		in.Value, err = normalizeSSHKey(in.Value)
		if err != nil {
			return store.Secret{}, err
		}
	}
	grant := strings.TrimSpace(in.GrantsScope)
	if grant == "" {
		grant = DefaultGrants[name]
	}
	var grants *string
	if grant != "" {
		grants = &grant
	}
	nonce, ct, err := s.Box.seal(ws, name, []byte(in.Value))
	if err != nil {
		return store.Secret{}, err
	}
	return s.Q.UpsertSecret(ctx, store.UpsertSecretParams{
		ID: uuid.Must(uuid.NewV7()), WorkspaceID: ws, Name: name, GrantsScope: grants,
		Nonce: nonce, Ciphertext: ct, CreatedByUserID: &by,
	})
}

// normalizeSSHKey preserves the key's lines while accepting clipboard line
// endings. Validate before storage so a bad paste fails here, not during clone.
func normalizeSSHKey(value string) (string, error) {
	value = strings.TrimSpace(strings.ReplaceAll(value, "\r\n", "\n")) + "\n"
	if _, err := ssh.ParseRawPrivateKey([]byte(value)); err != nil {
		var passphrase *ssh.PassphraseMissingError
		if errors.As(err, &passphrase) {
			return "", apperr.Invalid("value", "passphrase-protected SSH keys are not supported by unattended runs; use a key without a passphrase")
		}
		// Parser errors are deliberately not returned: the value is a secret.
		return "", apperr.Invalid("value", "must be a complete SSH private key with its original line breaks, including BEGIN/END lines; public keys are not accepted")
	}
	return value, nil
}

// Replace rewrites the value of the secret Reveal would return, keeping its
// scope. update gets the current value and reports whether to store a new one.
func (s *Service) Replace(ctx context.Context, ws uuid.UUID, name string, update func(current string) (string, bool)) error {
	if s.Box == nil {
		return ErrNoKey
	}
	row, err := s.Q.FindSecret(ctx, store.FindSecretParams{WorkspaceID: ws, Name: name})
	if errors.Is(err, pgx.ErrNoRows) {
		return apperr.ErrNotFound
	} else if err != nil {
		return err
	}
	pt, err := s.Box.open(ws, row.Name, row.Nonce, row.Ciphertext)
	if err != nil {
		return err
	}
	next, ok := update(string(pt))
	if !ok {
		return nil
	}
	nonce, ct, err := s.Box.seal(ws, row.Name, []byte(next))
	if err != nil {
		return err
	}
	_, err = s.Q.UpsertSecret(ctx, store.UpsertSecretParams{
		ID: row.ID, WorkspaceID: ws, Name: row.Name, GrantsScope: row.GrantsScope,
		Nonce: nonce, Ciphertext: ct, CreatedByUserID: row.CreatedByUserID,
	})
	return err
}

// Reveal decrypts a secret for server-side use (broker, runner). Never expose
// the result via the API.
func (s *Service) Reveal(ctx context.Context, ws uuid.UUID, name string) (string, error) {
	if s.Box == nil {
		return "", ErrNoKey
	}
	row, err := s.Q.FindSecret(ctx, store.FindSecretParams{WorkspaceID: ws, Name: name})
	if errors.Is(err, pgx.ErrNoRows) {
		return "", apperr.ErrNotFound
	} else if err != nil {
		return "", err
	}
	pt, err := s.Box.open(ws, row.Name, row.Nonce, row.Ciphertext)
	if err != nil {
		return "", err
	}
	_ = s.Q.TouchSecret(ctx, row.ID)
	return string(pt), nil
}
