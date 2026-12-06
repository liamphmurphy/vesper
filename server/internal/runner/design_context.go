package runner

import (
	"context"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/designs"
)

// DesignRenderer draws and inspects design frames (designs.Service).
type DesignRenderer interface {
	Render(ctx context.Context, canvasID uuid.UUID, body, node, page string, scale float64) (designs.Rendered, error)
	Inspect(ctx context.Context, body, node, target string) (map[string]any, error)
}
