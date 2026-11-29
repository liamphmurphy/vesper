package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type QueryBaseIn struct {
	BaseID string         `json:"base_id,omitempty" jsonschema:"UUID of a saved Knowledge Base from list_bases"`
	Name   string         `json:"name,omitempty" jsonschema:"Name of a saved Knowledge Base (case-insensitive)"`
	Spec   *wiki.BaseSpec `json:"spec,omitempty" jsonschema:"Ad-hoc structured Base spec (folder, tag, audience, filters, sort, columns, group_by, board_columns, view, limit)"`
	Raw    string         `json:"raw,omitempty" jsonschema:"Ad-hoc Base spec as JSON or Obsidian-style YAML"`
}

type CreateBaseIn struct {
	BaseID      string         `json:"base_id,omitempty" jsonschema:"When provided, updates this existing Knowledge Base instead of creating a new one"`
	Name        string         `json:"name" jsonschema:"Short name for the Knowledge Base view, e.g. Novel Chapters or D&D NPCs"`
	Description string         `json:"description,omitempty" jsonschema:"Optional one-line description of what this view tracks"`
	Folder      string         `json:"folder,omitempty" jsonschema:"Optional folder prefix to scope pages to, e.g. Writing/Chapters"`
	ViewType    string         `json:"view_type,omitempty" jsonschema:"Display layout: table (default), board, or gallery"`
	Spec        *wiki.BaseSpec `json:"spec,omitempty" jsonschema:"Structured Base spec (filters, sort, columns, group_by, board_columns, cover_property, limit)"`
	Raw         string         `json:"raw,omitempty" jsonschema:"Optional Base spec as JSON or Obsidian-style YAML (overrides spec if given)"`
}

type BasePropertyPatchIn struct {
	Page  string         `json:"page" jsonschema:"Page to update: UUID, path, title, or [[link]]"`
	Set   map[string]any `json:"set,omitempty" jsonschema:"Frontmatter properties to set or overwrite (null deletes a key)"`
	Unset []string       `json:"unset,omitempty" jsonschema:"Frontmatter property keys to remove"`
	Why   string         `json:"why,omitempty" jsonschema:"Short reason recorded on the page version"`
}

type UpdateBasePropertiesIn struct {
	TicketArg
	Updates []BasePropertyPatchIn `json:"updates" jsonschema:"1 to 50 page property updates to apply"`
}

func listBasesTool(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	bases, err := d.Wiki.ListBases(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	return map[string]any{"bases": bases}, nil
}

func queryBaseTool(ctx context.Context, d Deps, c agents.Caller, in QueryBaseIn) (any, error) {
	ws := c.Agent.WorkspaceID
	var saved *wiki.KnowledgeBase
	var spec wiki.BaseSpec

	switch {
	case strings.TrimSpace(in.BaseID) != "":
		id, err := parseUUID("base_id", in.BaseID)
		if err != nil {
			return nil, err
		}
		b, err := d.Wiki.GetBase(ctx, ws, id)
		if err != nil {
			return nil, err
		}
		saved = &b
		spec = b.Spec
		if spec.Folder == "" && b.Folder != "" {
			spec.Folder = b.Folder
		}
		if spec.View == "" {
			spec.View = b.ViewType
		}
	case strings.TrimSpace(in.Name) != "":
		b, err := d.Wiki.GetBaseByName(ctx, ws, in.Name)
		if err != nil {
			return nil, err
		}
		saved = &b
		spec = b.Spec
		if spec.Folder == "" && b.Folder != "" {
			spec.Folder = b.Folder
		}
		if spec.View == "" {
			spec.View = b.ViewType
		}
	case strings.TrimSpace(in.Raw) != "":
		parsed, err := wiki.ParseBaseSpec(in.Raw)
		if err != nil {
			return nil, err
		}
		spec = parsed
	case in.Spec != nil:
		spec = *in.Spec
	}

	res, err := wiki.EvaluateBase(ctx, d.Wiki.Pool, d.Q, ws, spec)
	if err != nil {
		return nil, err
	}
	if saved != nil {
		res.BaseID = &saved.ID
		res.Name = saved.Name
		res.ViewType = saved.ViewType
	}
	return res, nil
}

func createBaseTool(ctx context.Context, d Deps, c agents.Caller, in CreateBaseIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "create_base")
	if err != nil {
		return nil, err
	}
	var spec wiki.BaseSpec
	if strings.TrimSpace(in.Raw) != "" {
		parsed, err := wiki.ParseBaseSpec(in.Raw)
		if err != nil {
			return nil, err
		}
		spec = parsed
	} else if in.Spec != nil {
		spec = *in.Spec
	}
	baseIn := wiki.BaseInput{
		Name:        in.Name,
		Description: in.Description,
		Folder:      in.Folder,
		ViewType:    in.ViewType,
		Spec:        spec,
	}
	if strings.TrimSpace(in.BaseID) != "" {
		id, err := parseUUID("base_id", in.BaseID)
		if err != nil {
			return nil, err
		}
		updated, err := d.Wiki.UpdateBase(ctx, c.Agent.WorkspaceID, id, baseIn)
		if err != nil {
			return nil, err
		}
		return map[string]any{"base": updated, "updated": true}, nil
	}
	created, err := d.Wiki.CreateBase(ctx, c.Agent.WorkspaceID, &scope.UserID, baseIn)
	if err != nil {
		return nil, err
	}
	return map[string]any{"base": created, "updated": false}, nil
}

func updateBasePropertiesTool(ctx context.Context, d Deps, c agents.Caller, in UpdateBasePropertiesIn) (any, error) {
	if len(in.Updates) == 0 || len(in.Updates) > 50 {
		return nil, apperr.Invalid("updates", "provide 1 to 50 page property updates")
	}
	scopes, _, err := scopesFor(ctx, d, c, in.Ticket)
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	results := make([]map[string]any, 0, len(in.Updates))
	okCount := 0
	failCount := 0

	for _, item := range in.Updates {
		ref := strings.TrimSpace(item.Page)
		if ref == "" {
			if len(in.Updates) == 1 {
				return nil, apperr.Invalid("page", "is required")
			}
			failCount++
			results = append(results, map[string]any{"page": item.Page, "ok": false, "error": "page is required"})
			continue
		}
		a, v, err := wiki.OpenPage(ctx, d.Q, ws, ref)
		if err != nil {
			if len(in.Updates) == 1 {
				return nil, err
			}
			msg, _ := PublicError(err)
			failCount++
			results = append(results, map[string]any{"page": ref, "ok": false, "error": msg})
			continue
		}
		props := artifacts.DecodeProperties(v.Properties)
		for _, k := range item.Unset {
			delete(props, strings.TrimSpace(k))
		}
		for k, val := range item.Set {
			k = strings.TrimSpace(k)
			if k == "" {
				continue
			}
			if val == nil {
				delete(props, k)
			} else {
				props[k] = val
			}
		}
		note := strings.TrimSpace(item.Why)
		if note == "" {
			note = "Updated properties via Base"
		}
		res, err := d.Wiki.AgentWrite(ctx, c.Agent, scopes, wiki.Save{
			Path:            *a.Path,
			Body:            pageBody(v.BodyMd),
			BaseID:          &v.ID,
			Properties:      props,
			ForceSuggestion: reviewOutsidePersonChat(ctx),
			Note:            note,
		})
		if err != nil {
			if len(in.Updates) == 1 {
				return nil, err
			}
			msg, _ := PublicError(err)
			failCount++
			results = append(results, map[string]any{"page": ref, "page_id": a.ID, "ok": false, "error": msg})
			continue
		}
		okCount++
		var vid *uuid.UUID
		if res.Version.ID != uuid.Nil {
			id := res.Version.ID
			vid = &id
		}
		results = append(results, map[string]any{
			"page":       ref,
			"page_id":    res.Note.ID,
			"path":       res.Note.Path,
			"version_id": vid,
			"state":      res.State,
			"ok":         true,
		})
	}
	return map[string]any{
		"results": results,
		"updated": okCount,
		"failed":  failCount,
	}, nil
}
