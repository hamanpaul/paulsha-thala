#!/usr/bin/env bash
# R21: create a never-merge rehearsal commit without changing any worktree.
set -euo pipefail
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"
base="${1:-HEAD}"
branch=wt/m5-core/m5-t0-rehearsal-base
base="$(git rev-parse "$base^{commit}")"
mkdir -p target/m5-t0-04
scratch="$(mktemp -d "$repo_root/target/m5-t0-04/rehearsal-index.XXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
export GIT_INDEX_FILE="$scratch/index"
git read-tree "$base"
for name in unit.json integration.json; do
  blob="$(git hash-object -w "docker/tests/fixtures/m5-t0/gates/$name")"
  git update-index --add --cacheinfo "100644,$blob,.thala/gates/$name"
done
for name in gate.py m5_t0_candidate.py; do
  blob="$(git hash-object -w "docker/tests/fixtures/m5-t0/$name")"
  git update-index --add --cacheinfo "100644,$blob,$name"
done
tree="$(git write-tree)"
# Fixed identity and parent-derived timestamp make the same input reproducible.
stamp="$(( $(git show -s --format=%ct "$base") + 1 )) +0000"
commit="$(GIT_AUTHOR_DATE="$stamp" GIT_COMMITTER_DATE="$stamp" \
  git -c user.name='Claude Opus 5.5' -c user.email='noreply@anthropic.com' commit-tree "$tree" -p "$base" <<'MESSAGE'
test: 建立永不合入的 T0 rehearsal gate base

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MESSAGE
)"
unset GIT_INDEX_FILE
if git show-ref --verify --quiet "refs/heads/$branch"; then
  [[ "$(git rev-parse "$branch")" == "$commit" ]] || {
    echo 'rehearsal branch already exists with different inputs; refusing to replace it' >&2
    exit 3
  }
else
  git branch "$branch" "$commit"
fi
printf 'commit=%s\nsource_tree=%s\nbranch=%s\n' "$commit" "$tree" "$branch"
# Clone inside this worktree; do not check out or modify a sibling worktree.
build_dir="$repo_root/target/m5-t0-04/rehearsal-build"
if [[ ! -e "$build_dir" ]]; then
  git clone --no-hardlinks --single-branch --branch "$branch" "$repo_root" "$build_dir"
fi
[[ "$(git -C "$build_dir" rev-parse HEAD)" == "$commit" ]]
[[ -z "$(git -C "$build_dir" status --porcelain)" ]]
if [[ "${THALA_T0_BUILD_IMAGE:-0}" == 1 ]]; then
  build_home="$repo_root/target/m5-t0-04/build-home"
  mkdir -p "$build_home/docker-config"
  (cd "$build_dir"; HOME="$build_home" DOCKER_CONFIG="$build_home/docker-config" bash docker/build.sh --target ci-test --tag thala-ci-test:t0-rehearsal)
fi
