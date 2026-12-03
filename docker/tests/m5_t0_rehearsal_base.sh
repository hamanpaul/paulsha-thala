#!/usr/bin/env bash
# R21: create a never-merge rehearsal commit without changing any worktree.
set -euo pipefail
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"
base="${1:-HEAD}"
# 位置參數優先（T0-11），其次環境變數（整合分支），最後才是共用預設。
branch="${2:-${THALA_T0_REHEARSAL_BRANCH:-wt/m5-core/m5-t0-rehearsal-base}}"
image_tag="${3:-${THALA_T0_IMAGE_TAG:-thala-ci-test:t0-rehearsal}}"
[[ "$branch" =~ ^wt/m5-core/m5-t0-rehearsal-[a-z0-9-]+$ ]] || {
  echo 'rehearsal branch must use the dedicated T0 rehearsal namespace' >&2
  exit 2
}
[[ "$image_tag" =~ ^thala-ci-test:t0-rehearsal(-[a-z0-9-]+)?$ ]] || {
  echo 'rehearsal image tag is invalid' >&2
  exit 2
}
base="$(git rev-parse "$base^{commit}")"
mkdir -p target/m5-t0-04
scratch="$(mktemp -d "$repo_root/target/m5-t0-04/rehearsal-index.XXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
export GIT_INDEX_FILE="$scratch/index"
make_rehearsal_commit() {
local parent="$1" rehearsal_tree stamp
git read-tree "$parent"
# R35: retain the reproducible one-commit overlay, replacing the whole RC gate set.
git rm -q -f --cached --ignore-unmatch -- ':(glob).thala/gates/*.json'
for name in unit.json integration.json; do
  blob="$(git hash-object -w "docker/tests/fixtures/m5-t0/gates/$name")"
  git update-index --add --cacheinfo "100644,$blob,.thala/gates/$name"
done
for name in gate.py m5_t0_candidate.py; do
  blob="$(git hash-object -w "docker/tests/fixtures/m5-t0/$name")"
  git update-index --add --cacheinfo "100644,$blob,$name"
done
rehearsal_tree="$(git write-tree)"
# Fixed identity and parent-derived timestamp make the same input reproducible.
stamp="$(( $(git show -s --format=%ct "$parent") + 1 )) +0000"
GIT_AUTHOR_DATE="$stamp" GIT_COMMITTER_DATE="$stamp" \
  git -c user.name='Claude Opus 5.5' -c user.email='noreply@anthropic.com' commit-tree "$rehearsal_tree" -p "$parent" <<'MESSAGE'
test: 建立永不合入的 T0 rehearsal gate base

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MESSAGE
}
commit="$(make_rehearsal_commit "$base")"
tree="$(git rev-parse "$commit^{tree}")"
if git show-ref --verify --quiet "refs/heads/$branch"; then
  previous="$(git rev-parse "$branch")"
  if [[ "$previous" != "$commit" ]]; then
    # R22: advance only this script's generated one-commit overlay, never a
    # checked-out branch or unrelated edits. The previous commit remains in
    # its per-commit build clone; update-ref also guards concurrent changes.
    if git worktree list --porcelain | rg -F -x "branch refs/heads/$branch" >/dev/null; then
      echo 'rehearsal branch is checked out; refusing to change another worktree' >&2
      exit 3
    fi
    [[ "$(git rev-list --parents -n 1 "$previous" | wc -w)" -eq 2 ]] &&
      git merge-base --is-ancestor "$previous^" "$base" &&
      [[ "$(make_rehearsal_commit "$previous^")" == "$previous" ]] || {
        echo 'existing rehearsal branch is not the reproducible predecessor; refusing to replace it' >&2
        exit 3
      }
    git update-ref "refs/heads/$branch" "$commit" "$previous"
  fi
else
  unset GIT_INDEX_FILE
  git branch "$branch" "$commit"
fi
unset GIT_INDEX_FILE
printf 'commit=%s\nsource_tree=%s\nbranch=%s\nimage_tag=%s\n' "$commit" "$tree" "$branch" "$image_tag"
# Clone inside this worktree; do not check out or modify a sibling worktree.
build_dir="$repo_root/target/m5-t0-04/rehearsal-build-$commit"
if [[ ! -e "$build_dir" ]]; then
  git clone --no-hardlinks --single-branch --branch "$branch" "$repo_root" "$build_dir"
fi
[[ "$(git -C "$build_dir" rev-parse HEAD)" == "$commit" ]]
[[ -z "$(git -C "$build_dir" status --porcelain)" ]]
if [[ "${THALA_T0_BUILD_IMAGE:-0}" == 1 ]]; then
  build_home="$repo_root/target/m5-t0-04/build-home"
  mkdir -p "$build_home/docker-config"
  [[ "$image_tag" =~ ^thala-ci-test:t0-rehearsal(-[a-zA-Z0-9-]+)?$ ]] || {
    echo 'invalid T0 rehearsal image tag' >&2; exit 3;
  }
  (cd "$build_dir"; HOME="$build_home" DOCKER_CONFIG="$build_home/docker-config" bash docker/build.sh --target ci-test --tag "$image_tag-base")
  # R24: JEV searches a fixed system PATH. Only this rehearsal layer adds a
  # link into the private claim volume; the fake executable is staged by cp.
  cat > "$scratch/Dockerfile" <<'DOCKERFILE'
ARG T0_BASE
FROM ${T0_BASE}
RUN ln -s /claim/m5-t0/bin/curl /usr/local/bin/curl
LABEL thala.m5-t0.judgment-transport="claim-cp"
DOCKERFILE
  HOME="$build_home" DOCKER_CONFIG="$build_home/docker-config" docker build \
    --network none --build-arg "T0_BASE=$image_tag-base" \
    --file "$scratch/Dockerfile" --tag "$image_tag" "$scratch"
  printf 'image=%s\n' "$image_tag"
fi
