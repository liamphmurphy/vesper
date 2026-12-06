package pageview

import (
	"context"
	"testing"

	"github.com/google/uuid"
)

func TestViewerContextLifecycle(t *testing.T) {
	t.Parallel()

	t.Run("bare context defaults to run viewer with agent pages included", func(t *testing.T) {
		t.Parallel()
		v := From(context.Background())
		if v.UserID != nil {
			t.Fatalf("default UserID = %v, want nil", *v.UserID)
		}
		if !v.IncludeAgent {
			t.Fatal("default IncludeAgent = false, want true")
		}
	})

	t.Run("Person sets UserID and excludes agent pages by default", func(t *testing.T) {
		t.Parallel()
		uid := uuid.New()
		ctx := Person(context.Background(), uid)
		v := From(ctx)
		if v.UserID == nil || *v.UserID != uid {
			t.Fatalf("UserID = %v, want %s", v.UserID, uid)
		}
		if v.IncludeAgent {
			t.Fatal("Person IncludeAgent = true, want false")
		}
	})

	t.Run("IncludeAgents toggles flag without losing UserID", func(t *testing.T) {
		t.Parallel()
		uid := uuid.New()
		ctx := Person(context.Background(), uid)

		withAgents := IncludeAgents(ctx, true)
		v := From(withAgents)
		if v.UserID == nil || *v.UserID != uid || !v.IncludeAgent {
			t.Fatalf("IncludeAgents(true) = %+v", v)
		}

		withoutAgents := IncludeAgents(withAgents, false)
		v2 := From(withoutAgents)
		if v2.UserID == nil || *v2.UserID != uid || v2.IncludeAgent {
			t.Fatalf("IncludeAgents(false) = %+v", v2)
		}
	})

	t.Run("Run strips inherited person identity and restores agent visibility", func(t *testing.T) {
		t.Parallel()
		uid := uuid.New()
		ctx := Run(Person(context.Background(), uid))
		v := From(ctx)
		if v.UserID != nil {
			t.Fatalf("Run did not clear UserID: got %s", *v.UserID)
		}
		if !v.IncludeAgent {
			t.Fatal("Run IncludeAgent = false, want true")
		}
	})

	t.Run("With stores exact Viewer value", func(t *testing.T) {
		t.Parallel()
		uid := uuid.New()
		want := Viewer{UserID: &uid, IncludeAgent: true}
		got := From(With(context.Background(), want))
		if got.UserID == nil || *got.UserID != uid || got.IncludeAgent != want.IncludeAgent {
			t.Fatalf("From(With) = %+v, want %+v", got, want)
		}
	})
}
