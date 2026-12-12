#!/usr/bin/env bash
set -euo pipefail

fail() { echo "[release] $*" >&2; exit 1; }
[[ $# -ge 2 && $# -le 3 ]] || fail 'usage: bash scripts/publish-release.sh <tag> <previous-tag> [preview|create|edit]'
tag=$1
previous=$2
mode=${3:-preview}
repo=park285/hololive-bot
semver='(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'
[[ "$tag" =~ ^[rv]${semver}$ && "$previous" =~ ^[rv]${semver}$ ]] || fail "안정 SemVer tag가 아닙니다: $tag $previous"
[[ "$tag" == r* || "${3:-preview}" != create ]] || fail "새 Release는 r 접두사 tag로만 만듭니다: $tag"
[[ "$tag" != "$previous" ]] || fail '비교 기준과 대상 tag가 같습니다'
case "$mode" in preview|create|edit) ;; *) fail "알 수 없는 mode: $mode" ;; esac
for command in gh jq; do command -v "$command" >/dev/null || fail "$command 필요"; done
umask 077
evidence=$(mktemp -d "${TMPDIR:-/tmp}/hololive-release.XXXXXXXX")
echo "[release] 기록: $evidence" >&2
gh api "repos/$repo/git/ref/tags/$tag" > "$evidence/tag.json"
gh api "repos/$repo/git/ref/tags/$previous" > "$evidence/previous-tag.json"
gh api --paginate --slurp "repos/$repo/releases?per_page=100" > "$evidence/releases.json"
jq --arg tag "$tag" '[.[][] | select(.tag_name == $tag)] | if length > 1 then error("duplicate release") else .[0] end' \
  "$evidence/releases.json" > "$evidence/before.json"
exists=$(jq '. != null' "$evidence/before.json")
[[ "$mode" != create || "$exists" == false ]] || fail '이미 존재하는 Release입니다; edit을 사용하십시오'
[[ "$mode" != edit || "$exists" == true ]] || fail '수정 대상 Release가 없습니다'
expected=$(jq -r --arg tag "$tag" --slurpfile before "$evidence/before.json" '
  [.[][] | select(.draft == false and .tag_name != $tag)
    | select(($before[0].published_at == null) or (.published_at < $before[0].published_at))]
  | sort_by(.published_at) | last | .tag_name // empty' "$evidence/releases.json")
[[ -z "$expected" || "$previous" == "$expected" ]] || fail "직전 게시 릴리즈는 $expected 입니다"
gh api "repos/$repo/compare/$previous...$tag" > "$evidence/compare.json"
if ! jq -e '.status == "ahead"' "$evidence/compare.json" >/dev/null; then
  equivalent=$(jq -er '
    select(.status == "diverged" and .ahead_by > 1 and .behind_by > 0
        and .ahead_by == .total_commits and .total_commits == (.commits | length))
    | select(all(.commits[]; (.sha | test("^[0-9a-f]{40}$")) and (.commit.tree.sha | test("^[0-9a-f]{40}$"))))
    | .base_commit.commit.tree.sha as $tree
    | select($tree | test("^[0-9a-f]{40}$"))
    | [.commits[] | select(.commit.tree.sha == $tree) | .sha]
    | select(length == 1) | .[0] | select(test("^[0-9a-f]{40}$"))
  ' "$evidence/compare.json") || fail '직전 릴리즈와 트리가 같은 병합 커밋을 한 개로 확정하지 못했습니다'
  gh api "repos/$repo/compare/$equivalent...$tag" > "$evidence/integrated.json"
  jq -e --arg commit "$equivalent" --slurpfile original "$evidence/compare.json" '
    .status == "ahead" and .ahead_by > 0 and .behind_by == 0
      and .base_commit.sha == $commit and .merge_base_commit.sha == $commit
      and .base_commit.commit.tree.sha == $original[0].base_commit.commit.tree.sha
      and .commits[-1].sha == $original[0].commits[-1].sha
  ' "$evidence/integrated.json" >/dev/null || fail '동일 트리 병합 커밋과 대상 태그의 계보가 일치하지 않습니다'
  echo "[release] 직전 릴리즈와 동일한 트리의 선행 커밋 확인: $equivalent" >&2
fi
gh api "repos/$repo/releases/generate-notes" -f tag_name="$tag" -f previous_tag_name="$previous" > "$evidence/generated.json"
jq -e '.body | type == "string" and length > 0' "$evidence/generated.json" >/dev/null || fail '자동 생성 본문이 비어 있습니다'
jq -j '.body' "$evidence/generated.json" > "$evidence/notes.md"
echo "[release] $repo: $previous -> $tag ($mode)" >&2
cat "$evidence/notes.md"
printf '\n'
[[ "$mode" != preview ]] || exit 0
if [[ "$mode" == create ]]; then
  [[ $(jq -r '.object.type' "$evidence/tag.json") == tag ]] || fail '신규 게시에는 annotated tag가 필요합니다'
  gh release create "$tag" --repo "$repo" --verify-tag --title "$tag" --notes-file "$evidence/notes.md"
else
  id=$(jq -r '.id' "$evidence/before.json")
  jq --arg name "$tag" '{name: $name, body: .body}' "$evidence/generated.json" > "$evidence/edit.json"
  gh api --method PATCH "repos/$repo/releases/$id" --input "$evidence/edit.json" > "$evidence/result.json"
fi
gh api "repos/$repo/releases/tags/$tag" > "$evidence/after.json"
jq -e --arg tag "$tag" --slurpfile generated "$evidence/generated.json" \
  '.name == $tag and .tag_name == $tag and .body == $generated[0].body' "$evidence/after.json" >/dev/null \
  || fail '게시 후 본문 확인 실패; 자동 재시도하지 말고 원격 상태를 확인하십시오'
if [[ "$mode" == edit ]]; then
  jq -e --slurpfile before "$evidence/before.json" '
    def retained: {id, tag_name, target_commitish, draft, prerelease, published_at, assets: [.assets[] | {id, name, digest}]};
    retained == ($before[0] | retained)' "$evidence/after.json" >/dev/null \
    || fail '게시 후 보존 속성 불일치; 원격 상태를 확인하십시오'
fi
echo "[release] 게시 결과 확인 완료: https://github.com/$repo/releases/tag/$tag"
