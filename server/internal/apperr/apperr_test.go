package apperr

import (
	"errors"
	"fmt"
	"testing"
)

func TestValidationError(t *testing.T) {
	t.Parallel()

	err := Invalid("title", "must be at most %d characters", 200)
	if got, want := err.Error(), "title: must be at most 200 characters"; got != want {
		t.Fatalf("Error() = %q, want %q", got, want)
	}

	wrapped := fmt.Errorf("create deck: %w", err)
	var ve *ValidationError
	if !errors.As(wrapped, &ve) {
		t.Fatalf("errors.As failed for wrapped %T", wrapped)
	}
	if ve.Field != "title" || ve.Msg != "must be at most 200 characters" {
		t.Fatalf("ValidationError = %+v", ve)
	}
}

func TestConflictError(t *testing.T) {
	t.Parallel()

	err := Conflict("run %s is not active", "r_123")
	if got, want := err.Error(), "run r_123 is not active"; got != want {
		t.Fatalf("Error() = %q, want %q", got, want)
	}
	var ce *ConflictError
	if !errors.As(err, &ce) {
		t.Fatalf("errors.As failed for %T", err)
	}
	if ce.Field != "" || ce.Msg != "run r_123 is not active" {
		t.Fatalf("ConflictError = %+v", ce)
	}

	fieldErr := ConflictField("base_version", "page changed from %d to %d", 1, 2)
	if got, want := fieldErr.Error(), "page changed from 1 to 2"; got != want {
		t.Fatalf("ConflictField Error() = %q, want %q", got, want)
	}
	var fce *ConflictError
	if !errors.As(fieldErr, &fce) {
		t.Fatalf("errors.As failed for %T", fieldErr)
	}
	if fce.Field != "base_version" || fce.Msg != "page changed from 1 to 2" {
		t.Fatalf("ConflictField = %+v", fce)
	}
}

func TestErrNotFound(t *testing.T) {
	t.Parallel()

	wrapped := fmt.Errorf("lookup: %w", ErrNotFound)
	if !errors.Is(wrapped, ErrNotFound) {
		t.Fatal("wrapped ErrNotFound did not match errors.Is")
	}
	if ErrNotFound.Error() != "not found" {
		t.Fatalf("ErrNotFound.Error() = %q, want %q", ErrNotFound.Error(), "not found")
	}
}
