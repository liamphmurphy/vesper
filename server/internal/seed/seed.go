// Package seed creates the first workspace: either the Northwind Labs demo
// (SEED=true) or an empty workspace with one local user. With no login
// (docs/dev/plan.md §5.4), the first user created is who every request acts as:
// Maya Chen in the demo.
package seed

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

type Options struct {
	Demo bool
	// Artifacts creates the demo documents. Without a blob store the design
	// export is skipped; without a service, artifacts are skipped entirely.
	Artifacts *artifacts.Service
	// The local user for a non-demo workspace.
	UserName  string
	UserEmail string
}

// Result says what was created, for the startup log.
type Result struct {
	Created bool
}

// Run seeds only when the database has no workspace yet.
func Run(ctx context.Context, pool *pgxpool.Pool, o Options) (Result, error) {
	n, err := store.New(pool).CountWorkspaces(ctx)
	if err != nil || n > 0 {
		return Result{}, err
	}
	if o.Demo {
		return demo(ctx, pool, o.Artifacts)
	}
	if o.UserName == "" {
		o.UserName = "Local user"
	}
	if o.UserEmail == "" {
		o.UserEmail = "me@localhost"
	}
	return Result{Created: true}, pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		ws, err := q.CreateWorkspace(ctx, store.CreateWorkspaceParams{Name: "My workspace", Slug: "default"})
		if err != nil {
			return err
		}
		_, err = createUser(ctx, q, ws.ID, o.UserName, o.UserEmail, "", nil)
		return err
	})
}

// createUser stores a random, unknown password: nobody signs in while login
// is removed, and a real hash keeps the column honest for when it returns.
func createUser(ctx context.Context, q *store.Queries, ws uuid.UUID, name, email, role string, color *string) (store.User, error) {
	secret := make([]byte, 24)
	if _, err := rand.Read(secret); err != nil {
		return store.User{}, err
	}
	hash, err := auth.HashPassword(hex.EncodeToString(secret))
	if err != nil {
		return store.User{}, err
	}
	initials := ""
	for _, p := range strings.Fields(name) {
		initials += strings.ToUpper(p[:1])
	}
	if len(initials) > 2 {
		initials = initials[:1] + initials[len(initials)-1:]
	}
	u, err := q.CreateUser(ctx, store.CreateUserParams{
		WorkspaceID: ws, Name: name, Email: email, Initials: initials, RoleTitle: role, AvatarColor: color, PasswordHash: hash,
	})
	if err != nil {
		return u, err
	}
	// Every person starts with the built-in "Assistant" as their default persona.
	return u, personas.SeedDefault(ctx, q, ws, u.ID)
}

func ptr[T any](v T) *T { return &v }

func demo(ctx context.Context, pool *pgxpool.Pool, arts *artifacts.Service) (Result, error) {
	res := Result{Created: true}

	var ws uuid.UUID
	users := map[string]store.User{}

	err := pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		w, err := q.CreateWorkspace(ctx, store.CreateWorkspaceParams{Name: "Northwind Labs", Slug: "northwind"})
		if err != nil {
			return err
		}
		ws = w.ID

		for _, u := range []struct {
			key, name, email, role string
			color                  *string
		}{
			{"maya", "Maya Chen", "maya@northwind.dev", "Eng lead", nil},
			{"dev", "Dev Patel", "dev@northwind.dev", "Staff engineer", ptr("#3A2F4A")},
			{"lena", "Lena Sato", "lena@northwind.dev", "Product manager", ptr("#2F3A44")},
		} {
			// Maya is created first, so she's the local user.
			if users[u.key], err = createUser(ctx, q, ws, u.name, u.email, u.role, u.color); err != nil {
				return err
			}
		}
		return nil
	})
	if err != nil {
		return res, err
	}

	if arts != nil {
		if err := seedArtifacts(ctx, arts, ws, users); err != nil {
			return res, err
		}
		if err := seedWiki(ctx, pool, arts, ws, users); err != nil {
			return res, err
		}
	}
	return res, nil
}
