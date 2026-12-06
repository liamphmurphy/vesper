#!/usr/bin/env bash
# Moves the vesper-checkpoint/* branches Vesper pushed before it used hidden
# refs to the matching refs/vesper/checkpoints/* ref, so they leave GitHub's
# branch list without losing any work.
#
# Vesper still finds a moved checkpoint: recovery and cleanup look for a name
# saved as vesper-checkpoint/X at refs/vesper/checkpoints/X too
# (pushreq.CheckpointRefs). Each branch is deleted only after its hidden ref
# is confirmed on the remote, and only if it still points where it did.
#
# Run it once per repository, from anywhere, with your own git credentials:
#
#   scripts/move-legacy-checkpoints.sh git@github.com:owner/repo.git          # dry run
#   scripts/move-legacy-checkpoints.sh git@github.com:owner/repo.git --apply  # move them
set -euo pipefail

usage() {
  echo "usage: $0 <remote-url> [--apply]" >&2
  exit 2
}
[[ $# -ge 1 && $# -le 2 ]] || usage
url=$1
apply=false
if [[ $# -eq 2 ]]; then
  [[ $2 == --apply ]] || usage
  apply=true
fi

legacy=refs/heads/vesper-checkpoint/
hidden=refs/vesper/checkpoints/

branches=$(git ls-remote "$url" "${legacy}*")
if [[ -z $branches ]]; then
  echo "No vesper-checkpoint/* branches on $url."
  exit 0
fi
count=$(printf '%s\n' "$branches" | wc -l | tr -d ' ')
printf '%s\n' "$branches" | while read -r sha ref; do
  echo "$ref -> ${hidden}${ref#"$legacy"} ($sha)"
done
if ! $apply; then
  echo "Dry run: would move $count branch(es). Re-run with --apply to move them."
  exit 0
fi

# A scratch bare repository keeps the fetched objects out of any clone of yours.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git init -q --bare "$work/repo.git"
cd "$work/repo.git"

git fetch -q --no-tags "$url" "+${legacy}*:${hidden}*"
# Never forced: a hidden ref already there at another commit stays, and its
# branch is skipped below.
git push -q "$url" "${hidden}*:${hidden}*" || echo "some hidden refs were not pushed; their branches stay" >&2

remote_hidden=$(git ls-remote "$url" "${hidden}*")
moved=0
skipped=0
while read -r sha ref; do
  target=${hidden}${ref#"$legacy"}
  if ! printf '%s\n' "$remote_hidden" | grep -q "^${sha}[[:space:]]${target}\$"; then
    echo "skip $ref: $target isn't on the remote at $sha" >&2
    skipped=$((skipped + 1))
    continue
  fi
  # The lease refuses the delete if the branch moved since it was listed.
  if git push -q "$url" --force-with-lease="${ref}:${sha}" ":${ref}"; then
    moved=$((moved + 1))
  else
    echo "skip $ref: it changed on the remote, so it was left in place" >&2
    skipped=$((skipped + 1))
  fi
done <<<"$branches"

echo "Moved $moved branch(es) to ${hidden}*; skipped $skipped."
[[ $skipped -eq 0 ]]
