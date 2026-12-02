#!/bin/bash
# Check that a fresh `copse new` workspace is a normal, working git worktree:
# index matches the files and HEAD, everyday git commands work, edits don't
# leak into the template, and `copse rm` cleans up.
#
# Usage: scripts/validate-workspace.sh <repo>   (a repo already set up with `copse init`)
# COPSE=path/to/copse overrides the binary (default: `copse` on PATH).
# Creates and removes a workspace named `copse-validate`.
set -uo pipefail
COPSE="${COPSE:-copse}"
REPO="$(cd "${1:?usage: validate-workspace.sh <repo>}" && pwd)"
NAME=copse-validate
cd "$REPO"

FAIL=0
ok() { echo "✓ $*"; }
bad() { echo "✗ $*"; FAIL=1; }
check() { local name="$1"; shift; if out=$("$@" 2>&1); then ok "$name"; else bad "$name: $out"; fi; }

# Commits need an identity; don't touch the user's config.
git config user.email >/dev/null || export GIT_AUTHOR_NAME=copse GIT_AUTHOR_EMAIL=copse@localhost \
  GIT_COMMITTER_NAME=copse GIT_COMMITTER_EMAIL=copse@localhost

"$COPSE" rm "$NAME" --force --delete-branch >/dev/null 2>&1
git branch -D "$NAME-2" -q 2>/dev/null
"$COPSE" new "$NAME" >/dev/null 2>&1 || { echo "✗ copse new failed"; exit 1; }
W="$(git worktree list --porcelain | sed -n "s|^worktree \(.*/$NAME\)$|\1|p")"
[ -d "$W" ] || { echo "✗ can't find workspace $NAME in git worktree list"; exit 1; }
T="$(dirname "$W")/.template"
g() { git -C "$W" "$@"; }

# Index and files
check "branch is $NAME"                test "$(g branch --show-current)" = "$NAME"
check "status clean"                   test -z "$(g status --porcelain)"
check "index matches HEAD tree"        test "$(g write-tree)" = "$(g rev-parse 'HEAD^{tree}')"
check "diff-index clean"               g diff-index --quiet HEAD --
check "files match index (rehash all)" sh -c "git -C '$W' update-index -q --really-refresh && git -C '$W' diff --quiet"
check "no relaxed stat config"         sh -c "! git -C '$W' config --get core.checkStat && ! git -C '$W' config --get core.trustctime"
if [ "$(uname)" = Linux ]; then
  # copse writes each new file's inode into the copied index (index.rs).
  check "index inodes match files"     sh -c "git -C '$W' ls-files --debug | awk '/^[^ ]/{p=\$0} /ino:/{print \$4\"\t\"p}' | head -200 | while IFS=\$(printf '\t') read -r ino f; do test -L \"$W/\$f\" && continue; test \"\$(stat -c %i \"$W/\$f\")\" = \"\$ino\" || { echo \"\$f: index \$ino, file \$(stat -c %i \"$W/\$f\")\"; exit 1; }; done"
fi
check "executable bits match index"    sh -c "git -C '$W' ls-files -s | awk '\$1==\"100755\"{sub(/^[^\t]*\t/,\"\");print}' | while IFS= read -r f; do test -x \"$W/\$f\" || { echo \"\$f\"; exit 1; }; done"

# A normal worktree of the repo
check "listed in git worktree list"    sh -c "git -C '$REPO' worktree list | grep -qF '$W'"
check "branch visible from main"       git -C "$REPO" rev-parse --verify -q "refs/heads/$NAME"
check "log works"                      g log --oneline -1
check "fsck (connectivity)"            g fsck --connectivity-only --no-dangling

# Edit, stage, commit
f="$(g ls-files -s | awk '$1=="100644"{sub(/^[^\t]*\t/,"");print;exit}')"
echo "copse-validate-edit" >> "$W/$f"
check "edit shows as modified"         sh -c "git -C '$W' status --porcelain -- '$f' | grep -q '^ M'"
check "diff shows the edit"            sh -c "git -C '$W' diff -- '$f' | grep -q copse-validate-edit"
check "add + commit"                   sh -c "git -C '$W' add -- '$f' && git -C '$W' commit -qm 'copse validate'"
check "commit visible from main"       test "$(git -C "$REPO" rev-parse "$NAME")" = "$(g rev-parse HEAD)"
check "status clean after commit"      test -z "$(g status --porcelain)"
check "untracked file shows"           sh -c "touch '$W/copse-validate-new' && git -C '$W' status --porcelain | grep -q '^?? copse-validate-new'"
rm -f "$W/copse-validate-new"

# Copy-on-write: the template must not see workspace edits
check "template unchanged by edit"     sh -c "! grep -q copse-validate-edit '$T/$f'"
check "template status clean"          test -z "$(git -C "$T" status --porcelain)"

# Branch switching and reset
check "switch to new branch and back"  sh -c "git -C '$W' switch -qc '$NAME-2' && git -C '$W' switch -q '$NAME'"
check "reset --hard to HEAD~1"         sh -c "git -C '$W' reset -q --hard HEAD~1 && test -z \"\$(git -C '$W' status --porcelain)\""

# Removal
check "copse rm"                       "$COPSE" rm "$NAME" --force --delete-branch
git branch -D "$NAME-2" -q 2>/dev/null
check "gone from git worktree list"    sh -c "! git -C '$REPO' worktree list | grep -qF '$W'"

echo
if [ "$FAIL" = 0 ]; then echo "All checks passed."; else echo "Some checks failed."; exit 1; fi
