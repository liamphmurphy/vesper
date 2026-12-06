package pushreq

import "strings"

// CheckpointRefPrefix holds the refs Vesper pushes on its own behalf:
// checkpoints of a run's unsaved work and commits staged for the person's
// approval. They aren't branches, so GitHub's branch list, a default clone and
// `git fetch` never show them, and pushing one runs no workflows. They still
// keep their commits on the remote and can be fetched by name.
const CheckpointRefPrefix = "refs/vesper/checkpoints/"

// LegacyCheckpointPrefix is the branch namespace Vesper pushed these to
// before CheckpointRefPrefix. Rows saved then still hold such names.
const LegacyCheckpointPrefix = "vesper-checkpoint/"

// CheckpointRefs lists where a stored checkpoint or staging name may be on the
// remote, most likely first. A full ref is only itself. A name saved before
// hidden refs is a branch, which scripts/move-legacy-checkpoints.sh may since
// have moved to the matching ref under CheckpointRefPrefix.
func CheckpointRefs(name string) []string {
	if strings.HasPrefix(name, "refs/") {
		return []string{name}
	}
	refs := []string{"refs/heads/" + name}
	if rest, ok := strings.CutPrefix(name, LegacyCheckpointPrefix); ok {
		refs = append(refs, CheckpointRefPrefix+rest)
	}
	return refs
}
