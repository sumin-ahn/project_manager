#!/usr/bin/env bash
# 올라오기 검증(N4): 1.x 홈을 1.11.0 을 거쳐 이 checkout 의 pm(후보를 빌드한 실제 pm)으로 올린다. 1.x 갱신기가 후보 상류의 멈춤 줄에서
# 멈추고, 그 글의 두 명령(1.11.0 받기, 1.11 로 갱신)을 그대로 실행하면 1.11 이 가짜 릴리즈에서 pm 을 받아 `pm --home <홈> update` 를
# 부르고, pm 이 PC 설치 뒤 다리를 건너는지 본다. 1.11 사본의 받는 곳과 후보 상류의 저장소 주소는 작업 폴더 안 file 주소로 바꾼다.
#
# 쓰는 법: bash tools/bridge/uplift-check.sh [--v111 <rev>] [--work <없는 폴더>] [--python <명령>]
#   --v111    1.11 트리로 쓸 이 저장소의 rev(기본 v1.11.0, 태그 전에는 task/v1.11.0).
#   --work    작업 폴더(만들고 남긴다). 없으면 mktemp -d 를 쓰고 모두 통과할 때만 지운다.
#   --python  1.x 홈을 만드는 해석기(기본 python3, Windows 는 `py -3.12`). 1.x 진입 스크립트는 자기 해석기를 찾는다.
# 필요한 것: bash, git, curl, sha256sum, tar, cargo(오프라인 빌드, 부른 쪽 cargo 설정), python, 이 저장소의 v1.8.0·v1.8.4·v1.9.0·
#   v1.10.0 태그와 --v111 rev. 네트워크, 실제 하네스, 사용자 설정, 실제 PM 홈은 쓰지 않는다(사용자 홈·자료 폴더·PATH 를 작업 폴더 안으로
#   격리한다. PATH 는 격리 설치 폴더, 한도 조회에 답하는 가짜 하네스, 부른 쪽 PATH 차례라 Windows 에서 사용자 PATH 를 쓰지 않는다).
# 사례:
#   S1~S4 v1.8.0·v1.8.4·v1.9.0·v1.10.0 홈: 진입 스크립트가 멈춤 글로 멈추고(홈 그대로), 그 글의 두 명령으로 다리 끝까지 간다
#   H1    1.11 사본으로 만든 홈: 진입 스크립트 한 번으로 다리 끝까지 간다
#   D     v1.10.0 홈의 커밋 안 된 CLAUDE.md: 같은 실행 넘어가기의 다리가 그 파일 하나로 거절하고, 커밋 뒤 설치본 pm update 로 마친다
#   V     설치본 pm update 를 v1.10.0 홈에 바로 쓰면 멈춤 줄과 같은 두 명령 안내로 거절한다(홈 그대로)
#   O     다리 전에 복사한 다른 PC: pull 뒤 설치본 없는 사용자가 받은 자산으로 update --finish 를 한 번 돌리면 옛 꼴이 없다
#   P     멈춘 다리(훅 폴더 쓰기 막힘)를 설치본 pm update 로 잇는다(Windows 는 건너뜀)
#   W     Windows 의 cmd 진입 스크립트 둘이 채움 본문이 되고 다음 pm 명령이 지운다(Windows 만)
# 종료 코드: 모두 통과면 0, 실패가 있거나 돈 사례가 없으면 1, 인자 오류 2. 끝 줄 `올라오기 검증 끝: N 통과, N 실패, N 건너뜀`.
set -euo pipefail

SELF_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
SRC=$(cd "$SELF_DIR/../.." && pwd -P)
WORK=""
V111_REV="v1.11.0"
PYTHON_COMMAND="python3"
KEEP_WORK=0
PASSED=0
FAILED=0
SKIPPED=0
V1_TAGS=(v1.8.0 v1.8.4 v1.9.0 v1.10.0)
V111_TAG="v1.11.0"
DEFAULT_REPOSITORY="https://github.com/sumin-ahn/project_manager.git"
STUB_BLANK_LINES=2048
IS_WINDOWS=0
EXE=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) IS_WINDOWS=1; EXE=".exe" ;; esac

die() { echo "[중단] $*" >&2; exit 1; }

usage() {
  echo "쓰는 법: bash tools/bridge/uplift-check.sh [--v111 <rev>] [--work <없는 폴더>] [--python <명령>]" >&2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --v111) [ $# -ge 2 ] || { usage; exit 2; }; V111_REV=$2; shift 2 ;;
    --work) [ $# -ge 2 ] || { usage; exit 2; }; WORK=$2; shift 2 ;;
    --python) [ $# -ge 2 ] || { usage; exit 2; }; PYTHON_COMMAND=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 2 ;;
  esac
done
# shellcheck disable=SC2206
PY=($PYTHON_COMMAND)

native() { if [ "$IS_WINDOWS" = 1 ]; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
file_url() { if [ "$IS_WINDOWS" = 1 ]; then printf 'file:///%s' "$(cygpath -m "$1")"; else printf 'file://%s' "$1"; fi; }

# --- 준비 ---------------------------------------------------------------------------------------------------------

check_requirements() {
  local tool rev
  for tool in git curl sha256sum tar cargo "${PY[0]}"; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool 을 찾지 못했다 — 올라오기 검증에 필요하다"
  done
  for rev in "${V1_TAGS[@]}" "$V111_REV"; do
    git -C "$SRC" rev-parse -q --verify "$rev^{commit}" >/dev/null || die "이 저장소에 $rev 가 없다: $SRC"
  done
}

prepare_work_dir() {
  if [ -z "$WORK" ]; then
    WORK=$(mktemp -d) || die "임시 작업 폴더를 만들지 못했다"
  else
    [ ! -e "$WORK" ] || die "작업 폴더가 이미 있다: $WORK"
    mkdir -p "$WORK" || die "작업 폴더를 만들지 못했다: $WORK"
    KEEP_WORK=1
  fi
  WORK=$(cd "$WORK" && pwd -P)
  mkdir -p "$WORK/logs"
}

commit_all() { git -C "$1" add -A && git -C "$1" -c user.name=uplift -c user.email=uplift@example.invalid commit -q -m "$2"; }

# 이 checkout 의 추적 파일과 추적 안 된 새 파일(무시 파일 빼고)을 커밋한 후보 사본. 빌드 정체의 커밋은 이 사본의 HEAD 다.
make_candidate() {
  mkdir -p "$WORK/cand"
  git -C "$SRC" ls-files -z --cached --others --exclude-standard | tar -C "$SRC" --null -T - -cf - 2>/dev/null | tar -x -C "$WORK/cand"
  git -C "$WORK/cand" init -q
  commit_all "$WORK/cand" cand
}

# 후보를 빌드한다(cargo 는 부른 쪽 설정으로 돈다).
build_real_pm() {
  CARGO_TARGET_DIR="$WORK/realtarget" cargo build --release --locked --offline -p pm-cli --manifest-path "$(native "$WORK/cand/Cargo.toml")" \
    >"$WORK/logs/real_build.txt" 2>&1 || die "후보를 빌드하지 못했다: $WORK/logs/real_build.txt"
  REAL_PM="$WORK/realtarget/release/pm$EXE"
}

isolate_environment() {
  local name
  for name in $(compgen -e); do
    case "$name" in CLAUDE_*|CODEX_*|OPENCODE_*|PM_*|GIT_*|PYTHON*) unset "$name" ;; esac
  done
  unset CLAUDECODE AI_AGENT
  mkdir -p "$WORK/userhome"
  printf '[user]\n\tname = uplift\n\temail = uplift@example.invalid\n[init]\n\tdefaultBranch = main\n[core]\n\tautocrlf = false\n' > "$WORK/userhome/.gitconfig"
  set_user_home "$WORK/userhome"
  export GIT_CONFIG_NOSYSTEM=1 GIT_CEILING_DIRECTORIES="$WORK" PYTHONDONTWRITEBYTECODE=1
  CALLER_PATH=$PATH
}

# 사용자 홈과 그 아래 자료 폴더·설치 폴더를 `$1` 로 둔다(PATH 첫 폴더가 그 설치 폴더다).
set_user_home() {
  export HOME="$1" XDG_CONFIG_HOME="$1/.config" XDG_DATA_HOME="$1/.local/share"
  if [ "$IS_WINDOWS" = 1 ]; then
    export USERPROFILE LOCALAPPDATA APPDATA
    USERPROFILE=$(native "$1"); LOCALAPPDATA=$(native "$1/AppData/Local"); APPDATA=$(native "$1/AppData/Roaming")
    INSTALL_DIR="$1/AppData/Local/project_manager/bin"
  else
    INSTALL_DIR="$1/.local/bin"
  fi
  INSTALLED="$INSTALL_DIR/pm$EXE"
}

user_path() { printf '%s:%s:%s' "$INSTALL_DIR" "$WORK/fakeh" "$CALLER_PATH"; }

read_identity() {
  local identity
  identity=$("$REAL_PM" --version | tr -d '\r')
  REAL_VERSION=$(printf '%s' "$identity" | sed -n 's/^pm \(v[0-9.]*\) (\([0-9a-f]\{40\}\))$/\1/p')
  REAL_COMMIT=$(printf '%s' "$identity" | sed -n 's/^pm \(v[0-9.]*\) (\([0-9a-f]\{40\}\))$/\2/p')
  [ -n "$REAL_VERSION" ] && [ -n "$REAL_COMMIT" ] || die "실제 pm 정체 줄 꼴이 아니다: $identity"
  DEFAULT_RELEASE=$(sed -n 's/^pub const DEFAULT_RELEASE_BASE: &str = "\(.*\)";$/\1/p' "$SRC/crates/pm-core/src/release_rules.rs")
  [ -n "$DEFAULT_RELEASE" ] || die "받는 곳 기본값을 읽지 못했다"
}

# 가짜 릴리즈: 실제 pm 을 이 OS 의 자산 이름으로, SHA256SUMS 한 줄.
make_real_release() {
  if [ "$IS_WINDOWS" = 1 ]; then ASSET="pm-x86_64-pc-windows-msvc.exe"; else ASSET="pm-x86_64-unknown-linux-musl"; fi
  REL_DIR="$WORK/realrel/download/$REAL_VERSION"
  mkdir -p "$REL_DIR"
  cp "$REAL_PM" "$REL_DIR/$ASSET"
  (cd "$REL_DIR" && sha256sum "$ASSET" > SHA256SUMS)
}

V111_ENGINE_COPIES=(.project_manager/tools/pm_engine/infra/engine_transfer.py templates/claude_code/.project_manager/tools/pm_engine/infra/engine_transfer.py
  templates/codex/.project_manager/tools/pm_engine/infra/engine_transfer.py templates/opencode/.project_manager/tools/pm_engine/infra/engine_transfer.py)

# 1.11 사본: 네 엔진 사본의 받는 곳을 가짜 릴리즈 file 주소로 바꾸고 태그 v1.11.0 을 단 bare 저장소(멈춤 줄의 받기 명령이 받는다).
make_v111_tree() {
  local copy release
  release=$(file_url "$WORK/realrel")
  mkdir -p "$WORK/v111"
  git -C "$SRC" archive "$V111_REV" | tar -x -C "$WORK/v111"
  for copy in "${V111_ENGINE_COPIES[@]}"; do
    [ "$(grep -c '^V2_RELEASE_BASE = "' "$WORK/v111/$copy")" = 1 ] || die "1.11 사본에 받는 곳 줄이 하나가 아니다: $copy"
    sed "s#^V2_RELEASE_BASE = .*#V2_RELEASE_BASE = \"$release\"#" "$WORK/v111/$copy" > "$WORK/v111/$copy.new"
    mv "$WORK/v111/$copy.new" "$WORK/v111/$copy"
  done
  git -C "$WORK/v111" init -q
  commit_all "$WORK/v111" v1.11.0
  git -C "$WORK/v111" tag "$V111_TAG"
  git clone -q --bare "$WORK/v111" "$WORK/v111.git"
}

STOP_MANIFESTS=(.project_manager/engine.manifest templates/claude_code/.project_manager/engine.manifest
  templates/codex/.project_manager/engine.manifest templates/opencode/.project_manager/engine.manifest)

# 후보 상류(빌드 없음): manifest 넷 첫 줄(멈춤 줄)의 저장소 주소를 1.11 사본 bare 저장소의 file 주소로, 판을 실제 pm 의 판으로.
make_candidate_upstream() {
  local manifest repository
  repository=$(file_url "$WORK/v111.git")
  mkdir -p "$WORK/candr"
  (cd "$WORK/cand" && tar --exclude=./.git -cf - .) | tar -x -C "$WORK/candr"
  for manifest in "${STOP_MANIFESTS[@]}"; do
    DEFAULT="$DEFAULT_REPOSITORY" REPOSITORY="$repository" VERSION="$REAL_VERSION" awk 'NR == 1 {
        i = index($0, ENVIRON["DEFAULT"]); if (i == 0) exit 3
        $0 = substr($0, 1, i - 1) ENVIRON["REPOSITORY"] substr($0, i + length(ENVIRON["DEFAULT"]))
        sub(/이 상류는 pm v[0-9.]+ 이다/, "이 상류는 pm " ENVIRON["VERSION"] " 이다") }
      { print }' "$WORK/candr/$manifest" > "$WORK/candr/$manifest.new" \
      || die "후보 상류의 멈춤 줄을 바꾸지 못했다: $manifest"
    mv "$WORK/candr/$manifest.new" "$WORK/candr/$manifest"
  done
  [ ! -e "$WORK/candr/target" ] || die "후보 상류에 빌드 폴더가 있다"
  git -C "$WORK/candr" init -q
  commit_all "$WORK/candr" candr
  # 1.x 홈에 직접 준 설치본의 R1 글(V)은 받는 곳 기본값의 저장소를 담는다: 이 checkout 의 뿌리 멈춤 줄 명령 부분.
  STOP_TAIL=$(head -n 1 "$SRC/.project_manager/engine.manifest" | sed -n 's/^.* 이다\. \(1\.x 홈은 .*\) -> \.$/\1/p')
  [ -n "$STOP_TAIL" ] || die "뿌리 멈춤 줄의 명령 부분을 읽지 못했다"
}

write_answering_harnesses() {  # 모델 한도 조회에 답하는 가짜 셋(pm-cli 시험 import_support 와 같은 답). 1.8 홈의 1.11 갱신이 부른다.
  local dir="$WORK/fakeh"
  mkdir -p "$dir" "$WORK/userhome/.codex"
  printf '%s' '{"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000, "effective_context_window_percent": 95}]}' \
    > "$WORK/userhome/.codex/models_cache.json"
  printf '%s' '{"data":[{"providerID":"ollama","id":"glm-5.3:cloud","variants":[],"limit":{"context":200000,"output":32768}}]}' > "$dir/opencode.listing"
  local init='{"type":"control_response","response":{"subtype":"success","request_id":"ctx-init","response":{"account":{"apiProvider":"firstParty"}}}}'
  local codex1='{"id":1,"result":{"userAgent":"fake"}}' codex2='{"id":2,"result":{"config":{"model":"gpt-fixture"}}}' codex3='{"id":3,"result":{"data":[]}}'
  if [ "$IS_WINDOWS" = 1 ]; then
    printf '@echo off\r\nset "auto="\r\n:args\r\nif "%%~1%%~2"=="" goto done\r\nif "%%~1"=="--autocompact" set "auto=%%~2"\r\nshift\r\ngoto args\r\n:done\r\nif "%%auto%%"=="" exit /b 97\r\nif "%%auto%%"=="auto" (set raw=1000000& set thr=967000) else (set /a raw=%%auto%% >nul & set /a thr=%%auto%%-33000 >nul)\r\necho %s\r\necho {"type":"control_response","response":{"subtype":"success","request_id":"ctx-context","response":{"model":"claude-fixture","rawMaxTokens":%%raw%%,"autoCompactThreshold":%%thr%%}}}\r\nfindstr "^" > nul\r\n' "$init" > "$dir/claude.cmd"
    printf '@echo off\r\nif not "%%1 %%2"=="app-server --stdio" exit /b 97\r\necho %s\r\necho %s\r\necho %s\r\nfindstr "^" > nul\r\n' "$codex1" "$codex2" "$codex3" > "$dir/codex.cmd"
    printf '@echo off\r\nif not "%%OPENCODE_DISABLE_PROJECT_CONFIG%%"=="1" exit /b 97\r\nif not "%%*"=="api GET /api/model --standalone" exit /b 97\r\ntype "%s"\r\n' "$(native "$dir/opencode.listing")" > "$dir/opencode.cmd"
  else
    printf '#!/bin/sh\nauto=""; prev=""\nfor a in "$@"; do [ "$prev" = "--autocompact" ] && auto="$a"; prev="$a"; done\n[ -n "$auto" ] || exit 97\nif [ "$auto" = auto ]; then raw=1000000; thr=967000; else raw=$auto; thr=$((auto - 33000)); fi\nprintf '"'"'%%s\\n'"'"' '"'"'%s'"'"'\nprintf '"'"'{"type":"control_response","response":{"subtype":"success","request_id":"ctx-context","response":{"model":"claude-fixture","rawMaxTokens":%%s,"autoCompactThreshold":%%s}}}\\n'"'"' "$raw" "$thr"\ncat > /dev/null\n' "$init" > "$dir/claude"
    printf '#!/bin/sh\n[ "$1 $2" = "app-server --stdio" ] || exit 97\nprintf '"'"'%%s\\n'"'"' '"'"'%s'"'"' '"'"'%s'"'"' '"'"'%s'"'"'\ncat > /dev/null\n' "$codex1" "$codex2" "$codex3" > "$dir/codex"
    printf '#!/bin/sh\n[ "$OPENCODE_DISABLE_PROJECT_CONFIG" = 1 ] && [ "$*" = "api GET /api/model --standalone" ] || exit 97\ncat '"'"'%s'"'"'\n' "$dir/opencode.listing" > "$dir/opencode"
    chmod +x "$dir/claude" "$dir/codex" "$dir/opencode"
  fi
}

# 1.x 홈 하나: 그 판 트리의 pm_import.py --new(한도 조회에 답하는 가짜 하네스가 PATH 에 있다), 커밋, 상류는 후보 상류(빌드 없음).
import_home() {  # <판 트리 이름> <홈 이름> <하네스>
  local tree="$WORK/trees/$1" home="$WORK/homes/$2"
  env PATH="$(user_path)" "${PY[@]}" -B "$(native "$tree/.project_manager/tools/pm_import.py")" --new "$(native "$home")" --harness "$3" --upstream "$(native "$tree")" \
    >"$WORK/logs/import_$2.txt" 2>&1 || die "1.x 홈($2)을 만들지 못했다: $WORK/logs/import_$2.txt"
  commit_all "$home" scaffold
  set_upstream "$home" "$(native "$WORK/candr")"
}

set_upstream() {  # <홈> <값>: 값은 환경 변수로 넘겨 awk 가 그대로 쓴다(역슬래시가 든 Windows 경로가 변하지 않는다).
  local conf="$1/.project_manager/local.conf"
  NEW_UPSTREAM="$2" awk '/^upstream\.path=/ { print "upstream.path=" ENVIRON["NEW_UPSTREAM"]; next } { print }' "$conf" > "$conf.new" \
    && mv "$conf.new" "$conf" || die "local.conf 를 바꾸지 못했다: $conf"
  [ "$(grep -c '^upstream\.path=' "$conf")" = 1 ] && grep -q -x -F -- "upstream.path=$2" "$conf" \
    || die "local.conf 의 upstream.path 줄이 하나가 아니거나 값이 다르다: $conf"
}

make_homes() {
  local tag
  mkdir -p "$WORK/trees" "$WORK/homes"
  for tag in "${V1_TAGS[@]}"; do
    mkdir -p "$WORK/trees/$tag"
    git -C "$SRC" archive "$tag" | tar -x -C "$WORK/trees/$tag"
    git -C "$WORK/trees/$tag" init -q
    commit_all "$WORK/trees/$tag" "$tag"
  done
  ln -s "$WORK/v111" "$WORK/trees/v1.11.0" 2>/dev/null || cp -a "$WORK/v111" "$WORK/trees/v1.11.0"
  import_home v1.8.0 v1.8.0 claude
  import_home v1.8.4 v1.8.4 claude
  import_home v1.9.0 v1.9.0 claude
  import_home v1.10.0 v1.10.0 all
  import_home v1.11.0 v1.11.0 claude
}

# --- 사례 도우미 --------------------------------------------------------------------------------------------------

CASE_ID=""
CASE_PROBLEMS=()
RC=0
OUT="" ERR=""

begin_case() {  # <번호>
  CASE_ID=$1
  CASE_PROBLEMS=()
  STEP=0
}

new_home() {  # <종류> <사례 이름> → HOME_DIR
  HOME_DIR="$WORK/cases/$2"
  mkdir -p "$WORK/cases"
  cp -a "$WORK/homes/$1" "$HOME_DIR"
}

run_in() {  # <폴더> <명령...>: 출력은 실행마다 번호를 붙인 $OUT·$ERR(작업 폴더 logs 에 남는다), 종료 코드는 RC.
  local dir=$1
  shift
  STEP=$((STEP + 1))
  OUT="$WORK/logs/$CASE_ID.$STEP.out"
  ERR="$WORK/logs/$CASE_ID.$STEP.err"
  RC=0
  (cd "$dir" && env PATH="$(user_path)" "$@") >"$OUT" 2>"$ERR" || RC=$?
}

git_state() { git -C "$1" status --porcelain; }
pin_value() { sed -n "s/^$2=//p" "$1/.project_manager/engine.pin" 2>/dev/null | tr -d '\r'; }
problem() { CASE_PROBLEMS+=("$*"); }
expect_equal() { [ "$2" = "$3" ] || problem "$1: 기대 [$3] 실제 [$2]"; }
expect_text() { grep -q -F -- "$3" "$2" || problem "$1: '$3' 가 $2 에 없다"; }
expect_no_text() { ! grep -q -F -- "$3" "$2" || problem "$1: '$3' 가 $2 에 있다"; }
expect_absent() { [ ! -e "$2" ] || problem "$1: 있다($2)"; }
expect_present() { [ -e "$2" ] || problem "$1: 없다($2)"; }
expect_same_bytes() { cmp -s "$2" "$3" || problem "$1: 바이트가 다르다($2, $3)"; }

stub_text() {  # 채움 본문의 줄 끝 뺀 내용.
  printf '@echo off\n'
  printf '\n%.0s' $(seq "$STUB_BLANK_LINES")
  printf 'exit /b %%ERRORLEVEL%%\n'
}

# 진입 스크립트 — Unix 는 넷 모두 없음, Windows 는 `.sh` 없음과 채움 본문 `.cmd` 둘(줄 끝 뺀 내용).
expect_entry_scripts_settled() {  # <홈>
  local name
  for name in pm-config.sh pm-update.sh; do expect_absent "진입 스크립트 $name" "$1/$name"; done
  for name in pm-config.cmd pm-update.cmd; do
    if [ "$IS_WINDOWS" = 1 ]; then
      [ "$(tr -d '\r' < "$1/$name" 2>/dev/null)" = "$(stub_text)" ] || problem "진입 스크립트 $name: 채움 본문이 아니다"
    else
      expect_absent "진입 스크립트 $name" "$1/$name"
    fi
  done
}

expect_no_handover_leftovers() {  # <홈>
  local left
  left=$(cd "$1/.project_manager/.local" 2>/dev/null && ls -d pm-v1.11.0 pm-v2-* v1-dirty.json 2>/dev/null || true)
  expect_equal "1.11 넘어가기가 남긴 것" "$left" ""
}

# 다리 끝 점검: 홈 파일, 판 고정 줄 셋, 설치 기록, local.conf, 진입 스크립트, `.local`, 다리 출력, 설치본 바이트와 board list.
check_bridged() {  # <홈> <다리를 돈 실행의 표준 출력>
  local home=$1 bridged_out=$2 lines
  expect_absent "엔진 사본" "$home/.project_manager/tools"
  expect_equal "판 고정 version" "$(pin_value "$home" version)" "$REAL_VERSION"
  expect_equal "판 고정 commit" "$(pin_value "$home" commit)" "$REAL_COMMIT"
  expect_equal "판 고정 release" "$(pin_value "$home" release)" "$DEFAULT_RELEASE"
  lines=$( (wc -l < "$home/.project_manager/engine.pin") 2>/dev/null | tr -d ' ' || true)
  expect_equal "판 고정 줄 수" "$lines" 3
  expect_text "설치 기록 schema" "$home/.project_manager/install.json" '"schema": 3'
  expect_no_text "설치 기록 옛 칸" "$home/.project_manager/install.json" "instance_owned_templates"
  expect_absent "adapter_baseline" "$home/.project_manager/adapter_baseline.json"
  expect_no_text "local.conf runtime.py" "$home/.project_manager/local.conf" "runtime.py"
  expect_no_text "local.conf upstream" "$home/.project_manager/local.conf" "upstream."
  expect_entry_scripts_settled "$home"
  expect_no_handover_leftovers "$home"
  expect_absent "홈 bin" "$home/.project_manager/bin"
  expect_no_text "다리 출력" "$bridged_out" "사용자가 고친 엔진 소유 파일"
  expect_text "다리 끝 줄" "$bridged_out" "✓ 다리 끝"
  expect_no_text "진입 문서의 1.x 절" "$home/CLAUDE.md" "## 프로젝트 한 줄"
  expect_equal "다리 뒤 git 상태" "$(git_state "$home")" ""
  expect_equal "남은 스킬" "$(ls "$home/.claude/skills" | tr '\n' ' ')" "pm pm-qa "
  expect_same_bytes "설치본" "$INSTALLED" "$REL_DIR/$ASSET"
  run_in "$home" "$INSTALLED" --home "$(native "$home")" board list
  expect_equal "설치본 board list 종료 코드" "$RC" 0
}

end_case() {  # <설명>
  if [ ${#CASE_PROBLEMS[@]} -eq 0 ]; then
    echo "[통과] $CASE_ID $1"
    PASSED=$((PASSED + 1))
  else
    echo "[실패] $CASE_ID $1: $(IFS='; '; echo "${CASE_PROBLEMS[*]}")"
    FAILED=$((FAILED + 1))
  fi
}

skip_case() { echo "[건너뜀] $1 $2: $3"; SKIPPED=$((SKIPPED + 1)); }

# 1.x 진입 스크립트(Windows Git Bash 도 같은 꼴).
UPDATE=(./pm-update.sh)

# 1.x 진입 스크립트가 멈춤 글로 멈추고 홈이 그대로인지 본 뒤 그 글의 두 명령을 떼어 둔다(CLONE_COMMAND, UPDATE_COMMAND).
stop_and_read_commands() {  # <홈> <기대 git 상태>
  run_in "$1" "${UPDATE[@]}"
  expect_equal "멈춤 종료 코드" "$RC" 1
  expect_text "멈춤 글" "$ERR" "이 상류는 pm $REAL_VERSION 이다. 1.x 홈은 pm 1.11.0 을 거쳐 넘어간다."
  expect_equal "멈춤 뒤 git 상태" "$(git_state "$1")" "$2"
  expect_absent "멈춤 뒤 판 고정" "$1/.project_manager/engine.pin"
  CLONE_COMMAND=$(sed -n 's/^.*1) \(git clone .*\) 2) .*$/\1/p' "$ERR" | head -n 1)
  UPDATE_COMMAND=$(sed -n 's/^.* 2) \(\.\/pm-update\.sh --from [^ ]*\) .*$/\1/p' "$ERR" | head -n 1)
  [ -n "$CLONE_COMMAND" ] && [ -n "$UPDATE_COMMAND" ] || problem "멈춤 글에서 두 명령을 떼지 못했다"
}

run_two_commands() {  # <홈>: 멈춤 글의 두 명령을 그대로 실행한다. 둘째의 출력이 $OUT·$ERR 에 남는다.
  run_in "$1" bash -c "$CLONE_COMMAND"
  expect_equal "받기 명령 종료 코드" "$RC" 0
  run_in "$1" bash -c "$UPDATE_COMMAND"
}

# --- 사례 ---------------------------------------------------------------------------------------------------------

case_s() {  # <번호> <판>
  begin_case "$1"; new_home "$2" "$1"
  [ "$1" = S4 ] && cp -a "$HOME_DIR" "$WORK/cases/O-pc2"
  stop_and_read_commands "$HOME_DIR" ""
  run_two_commands "$HOME_DIR"
  expect_equal "같은 실행 넘어가기 종료 코드" "$RC" 0
  check_bridged "$HOME_DIR" "$OUT"
  end_case "$2 홈: 멈춤 글로 멈추고 그 글의 두 명령으로 다리 끝까지 간다"
}

case_h1() {
  begin_case H1; new_home v1.11.0 h1
  run_in "$HOME_DIR" "${UPDATE[@]}"
  expect_equal "종료 코드" "$RC" 0
  check_bridged "$HOME_DIR" "$OUT"
  end_case "1.11 홈: 진입 스크립트 한 번으로 다리 끝까지 간다"
}

case_d() {
  begin_case D; new_home v1.10.0 d
  printf '\n사용자 줄\n' >> "$HOME_DIR/CLAUDE.md"
  stop_and_read_commands "$HOME_DIR" " M CLAUDE.md"
  run_two_commands "$HOME_DIR"
  expect_equal "거절 종료 코드" "$RC" 1
  expect_equal "거절 목록" "$(grep '^  - ' "$ERR" || true)" "  - CLAUDE.md"
  expect_text "다시 돌리기" "$ERR" "  다시 돌리기: pm update"
  expect_absent "거절 뒤 판 고정" "$HOME_DIR/.project_manager/engine.pin"
  expect_present "거절 뒤 설치본" "$INSTALLED"
  git -C "$HOME_DIR" add CLAUDE.md
  git -C "$HOME_DIR" -c user.name=uplift -c user.email=uplift@example.invalid commit -q -m user
  run_in "$HOME_DIR" "$INSTALLED" --home "$(native "$HOME_DIR")" update
  expect_equal "커밋 뒤 종료 코드" "$RC" 0
  check_bridged "$HOME_DIR" "$OUT"
  end_case "커밋 안 된 CLAUDE.md 는 넘긴 목록으로 거절하고, 커밋 뒤 설치본 pm update 로 마친다"
}

case_v() {
  begin_case V; new_home v1.10.0 v
  run_in "$HOME_DIR" "$INSTALLED" --home "$(native "$HOME_DIR")" update
  expect_equal "종료 코드" "$RC" 1
  expect_equal "표준 오류" "$(tr -d '\r' < "$ERR")" "[중단] 이 홈의 v1 엔진은 v1.10.0 이다(다리는 v1.11.x 만 받는다). $STOP_TAIL"
  expect_equal "git 상태" "$(git_state "$HOME_DIR")" ""
  expect_absent "판 고정" "$HOME_DIR/.project_manager/engine.pin"
  end_case "1.11 을 거치지 않은 v1.10.0 홈에 바로 쓴 설치본 pm update 는 멈춤 줄과 같은 안내로 거절한다"
}

case_o() {
  begin_case O
  local pc1="$WORK/cases/S4" pc2="$WORK/cases/O-pc2" saved_home=$HOME
  mkdir -p "$pc2/.project_manager/tools/pm_engine/__pycache__" "$pc2/.project_manager/.local/repo-hooks/common" \
    "$pc2/.project_manager/.local/pm-v1.11.0" "$pc2/.project_manager/.local/pm-v2-old"
  printf 'pyc' > "$pc2/.project_manager/tools/pm_engine/__pycache__/x.pyc"
  printf 'main\n' > "$pc2/.project_manager/.local/repo-hooks/common/protected"
  printf 'x' > "$pc2/.project_manager/.local/pm-v1.11.0/x"
  printf 'x' > "$pc2/.project_manager/.local/pm-v2-old/pm"
  expect_text "PC2 v1 local.conf" "$pc2/.project_manager/local.conf" "upstream."
  git -C "$pc2" pull -q --ff-only "$(native "$pc1")" main >"$WORK/logs/O_pull.txt" 2>&1 || problem "PC2 pull 이 실패했다"
  mkdir -p "$WORK/userhome2"
  cp "$WORK/userhome/.gitconfig" "$WORK/userhome2/.gitconfig"
  cp -a "$WORK/userhome/.codex" "$WORK/userhome2/.codex"  # 가짜 codex 가 읽는 모델 목록(설치본은 없다)
  set_user_home "$WORK/userhome2"
  run_in "$pc2" "$REL_DIR/$ASSET" --home "$(native "$pc2")" update --finish
  expect_equal "PC2 첫 종료 코드" "$RC" 0
  expect_same_bytes "PC2 설치본" "$INSTALLED" "$REL_DIR/$ASSET"
  expect_no_text "PC2 local.conf runtime.py" "$pc2/.project_manager/local.conf" "runtime.py"
  expect_no_text "PC2 local.conf upstream" "$pc2/.project_manager/local.conf" "upstream."
  expect_absent "PC2 엔진 사본" "$pc2/.project_manager/tools"
  expect_absent "PC2 common" "$pc2/.project_manager/.local/repo-hooks/common"
  expect_no_handover_leftovers "$pc2"
  run_in "$pc2" "$INSTALLED" --home "$(native "$pc2")" update --finish
  expect_equal "PC2 둘째 종료 코드" "$RC" 0
  expect_no_text "PC2 둘째 출력" "$OUT" "[클론]"
  set_user_home "$saved_home"
  end_case "다리 전에 복사한 다른 PC: pull 뒤 받은 자산의 update --finish 한 번으로 옛 꼴이 없다"
}

case_p() {
  if [ "$IS_WINDOWS" = 1 ]; then skip_case P "멈춘 다리 잇기" "Windows 는 폴더 쓰기 권한을 chmod 로 막지 못한다"; return; fi
  begin_case P; new_home v1.11.0 p
  chmod a-w "$HOME_DIR/.project_manager/hooks"
  run_in "$HOME_DIR" "${UPDATE[@]}"
  chmod u+w "$HOME_DIR/.project_manager/hooks"
  expect_equal "멈춘 종료 코드" "$RC" 1
  expect_equal "멈춘 끝 줄" "$(tail -n 1 "$ERR")" "  다시 돌리기: pm update"
  expect_present "멈춘 뒤 판 고정" "$HOME_DIR/.project_manager/engine.pin"
  expect_present "멈춘 뒤 표지 파일" "$HOME_DIR/.project_manager/tools/pm_engine/__init__.py"
  expect_absent "멈춘 뒤 pm-update.sh" "$HOME_DIR/pm-update.sh"
  run_in "$HOME_DIR" "$INSTALLED" --home "$(native "$HOME_DIR")" update
  expect_equal "잇기 종료 코드" "$RC" 0
  check_bridged "$HOME_DIR" "$OUT"
  end_case "끝 단계에서 멈춘 다리를 설치본 pm update 로 잇는다"
}

case_w() {
  if [ "$IS_WINDOWS" = 0 ]; then skip_case W "cmd 진입 스크립트" "Windows 만"; return; fi
  begin_case W
  local home name
  for home in w1 w2; do new_home v1.11.0 "$home"; done
  run_in "$WORK/cases/w1" cmd.exe //c pm-update.cmd
  expect_equal "pm-update.cmd 종료 코드" "$RC" 0
  expect_no_text "pm-update.cmd 출력" "$ERR" "배치 파일을 찾을 수 없습니다"
  expect_no_text "pm-update.cmd 출력" "$OUT" "배치 파일을 찾을 수 없습니다"
  run_in "$WORK/cases/w2" cmd.exe //c "pm-config.cmd update"
  expect_equal "pm-config.cmd update 종료 코드" "$RC" 0
  expect_no_text "pm-config.cmd 출력" "$ERR" "배치 파일을 찾을 수 없습니다"
  expect_no_text "pm-config.cmd 출력" "$OUT" "배치 파일을 찾을 수 없습니다"
  for home in w1 w2; do
    expect_entry_scripts_settled "$WORK/cases/$home"
    run_in "$WORK/cases/$home" "$INSTALLED" --home "$(native "$WORK/cases/$home")" board list
    expect_equal "$home board list 종료 코드" "$RC" 0
    expect_equal "$home 맞춤 줄" "$(tr -d '\r' < "$ERR")" "[맞춤] 다리가 비워 둔 진입 스크립트를 지웠다: pm-config.cmd, pm-update.cmd"
    for name in pm-config.cmd pm-update.cmd; do expect_absent "$home $name" "$WORK/cases/$home/$name"; done
  done
  end_case "Windows 의 cmd 진입 스크립트 둘은 채움 본문이 되고 다음 pm 명령이 지운다"
}

# --- 본문 ---------------------------------------------------------------------------------------------------------

cleanup_on_exit() {
  if [ "$KEEP_WORK" = 0 ] && [ -n "$WORK" ] && [ "$FAILED" = 0 ] && [ "$PASSED" -gt 0 ]; then
    chmod -R u+w "$WORK" 2>/dev/null || true
    rm -rf "$WORK"
  elif [ -n "$WORK" ]; then
    echo "작업 폴더를 남겼다: $WORK" >&2
  fi
}

main() {
  check_requirements
  prepare_work_dir
  trap cleanup_on_exit EXIT
  make_candidate
  build_real_pm
  isolate_environment
  read_identity
  make_real_release
  make_v111_tree
  make_candidate_upstream
  write_answering_harnesses
  make_homes
  case_s S1 v1.8.0; case_s S2 v1.8.4; case_s S3 v1.9.0; case_s S4 v1.10.0
  case_h1; case_d; case_v; case_o; case_p; case_w
  echo "올라오기 검증 끝: $PASSED 통과, $FAILED 실패, $SKIPPED 건너뜀"
  [ "$FAILED" = 0 ] && [ "$PASSED" -gt 0 ]
}

main
