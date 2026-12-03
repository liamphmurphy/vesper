package integration

import (
	"os"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/teststack"
)

func TestMain(m *testing.M) {
	code := m.Run()
	teststack.CleanupBinaries()
	os.Exit(code)
}
