#!/usr/bin/env bash
# 올라오기 검증: v1.10.0 홈 여섯 종류를 후보(이 스크립트가 든 checkout)로 올려, 다리 갱신기(tools/bridge/pm_update.py)가
# v1.10.0 의 갱신기 뒤에서 `pm --home <홈> bridge` 를 올바르게 부르는지 가짜 pm 으로 본다. R9-05 가 다리 갱신기를
# `.project_manager/tools/pm_update.py` 로 옮기기 전까지는 후보 사본에서 그 이동을 흉내 낸다(simulate_r9_05).
#
# 쓰는 법: bash tools/bridge/uplift-check.sh [--work <없는 폴더>] [--python <명령>]
#   --work    작업 폴더(만들고 남긴다). 없으면 mktemp -d 를 쓰고 모두 통과할 때만 지운다.
#   --python  v1.10.0 홈을 만들고 관리자 꼴 사례를 돌릴 해석기(기본 python3, Windows VM 은 `py -3.12`).
# 필요한 것: bash, git, curl, sha256sum, tar, rustc, 후보 저장소의 v1.10.0 태그. 네트워크, 실제 하네스, 사용자 설정,
#   실제 PM 홈은 쓰지 않는다(홈 위치와 환경은 작업 폴더 안으로 격리한다).
# 사례(가짜 pm 으로 보는 것):
#   U01 claude 홈, --from 후보          U02 codex 홈, upstream.path=경로   U03 opencode 홈, upstream.path=file:// 주소
#   U04 all 홈, pm 종료 코드 전달과 다시 돌리기          U05 받기 실패 셋(SHA256SUMS 없음, sha256 다름, 판 다름)
#   U06 PM 홈 꼴                        U07 추가 하네스 홈                  U08 관리자 꼴(--into, 다른 현재 폴더)
#   U09 --dry-run 셋                    U10 낡은 빌드                       U11 모르는 인자와 --help
#   U12 bin 이 링크(Windows 는 건너뜀)  U13 다른 홈의 인계 값
# 종료 코드: 모두 통과면 0, 실패가 있거나 돈 사례가 없으면 1, 인자 오류 2.
set -euo pipefail

SELF_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
SRC=$(cd "$SELF_DIR/../.." && pwd -P)
WORK=""
PYTHON_COMMAND="python3"
KEEP_WORK=0
PASSED=0
FAILED=0
SKIPPED=0
UNIT_SEPARATOR=$'\x1f'
START_STATE=$' M .project_manager/tools/pm_update.py\n?? .project_manager/bin/'
FAILED_STATE=' M .project_manager/tools/pm_update.py'
IS_WINDOWS=0
EXE=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) IS_WINDOWS=1; EXE=".exe" ;; esac

die() { echo "[중단] $*" >&2; exit 1; }

usage() { sed -n '2,/^set -euo/{/^set -euo/!p}' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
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
  local tool
  for tool in git curl sha256sum tar rustc "${PY[0]}"; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool 을 찾지 못했다 — 올라오기 검증에 필요하다"
  done
  git -C "$SRC" rev-parse -q --verify refs/tags/v1.10.0 >/dev/null || die "후보 저장소에 v1.10.0 태그가 없다: $SRC"
  [ -f "$SRC/tools/bridge/pm_update.py" ] || die "다리 갱신기가 없다: $SRC/tools/bridge/pm_update.py"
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
}

compile_fake_pm() {  # 부른 쪽 환경 그대로(격리 전). R6-07 시험 도우미와 같은 방법이다.
  mkdir -p "$WORK/fake"
  rustc --edition 2021 --crate-name fake_pm -o "$WORK/fake/fake_pm$EXE" "$SRC/crates/pm-cli/examples/fake_pm.rs" \
    || die "가짜 pm 을 컴파일하지 못했다"
}

isolate_environment() {
  local name
  for name in $(compgen -e); do
    case "$name" in CLAUDE_*|CODEX_*|OPENCODE_*|PM_*|GIT_*|PYTHON*) unset "$name" ;; esac
  done
  unset CLAUDECODE AI_AGENT
  mkdir -p "$WORK/userhome" "$WORK/stub"
  printf '[user]\n\tname = uplift\n\temail = uplift@example.invalid\n[init]\n\tdefaultBranch = main\n' > "$WORK/userhome/.gitconfig"
  local harness
  for harness in claude codex opencode; do
    if [ "$IS_WINDOWS" = 1 ]; then printf '@exit /b 97\r\n' > "$WORK/stub/$harness.cmd"
    else printf '#!/bin/sh\nexit 97\n' > "$WORK/stub/$harness"; chmod +x "$WORK/stub/$harness"; fi
  done
  export HOME="$WORK/userhome" XDG_CONFIG_HOME="$WORK/userhome" GIT_CONFIG_NOSYSTEM=1 GIT_CEILING_DIRECTORIES="$WORK"
  if [ "$IS_WINDOWS" = 1 ]; then export USERPROFILE; USERPROFILE=$(native "$WORK/userhome"); fi
  export PYTHONDONTWRITEBYTECODE=1
  export PYTHONPATH; PYTHONPATH=$(native "$WORK/v110/tests/_known_ctx_site")
  export PATH="$WORK/stub:$PATH"
}

commit_all() { git -C "$1" add -A && git -C "$1" commit -q -m "$2"; }

make_v110_tree() {
  mkdir -p "$WORK/v110"
  git -C "$SRC" archive v1.10.0 | tar -x -C "$WORK/v110"
  git -C "$WORK/v110" init -q
  commit_all "$WORK/v110" v1.10.0
}

import_home() {  # <이름> <하네스>
  "${PY[@]}" -B "$(native "$WORK/v110/.project_manager/tools/pm_import.py")" --new "$(native "$WORK/homes/$1")" \
    --harness "$2" --upstream "$(native "$WORK/v110")" >"$WORK/logs/import_$1.txt" 2>&1 \
    || die "v1.10.0 홈($1)을 만들지 못했다: $WORK/logs/import_$1.txt"
  commit_all "$WORK/homes/$1" scaffold
}

make_homes() {
  mkdir -p "$WORK/homes" "$WORK/logs"
  local harness
  for harness in claude codex opencode all; do import_home "$harness" "$harness"; done
  # PM 홈 꼴: claude 사본에 v1.10 명령 다섯.
  local origin="$WORK/origin_code"
  mkdir -p "$origin"
  git -C "$origin" init -q && echo code > "$origin/README.md" && commit_all "$origin" init
  git clone -q --bare "$origin" "$origin.git"
  cp -a "$WORK/homes/claude" "$WORK/homes/pm"
  local steps=("init" "repo add code --git $(file_url "$origin.git") --protected main" "task new t1" "worktree add code --user-ack code" "alloc code --task t1")
  local step
  for step in "${steps[@]}"; do
    # shellcheck disable=SC2086
    (cd "$WORK/homes/pm" && "${CONFIG[@]}" $step) >>"$WORK/logs/pm_home.txt" 2>&1 || die "PM 홈 꼴 명령이 실패했다: $step ($WORK/logs/pm_home.txt)"
  done
  commit_all "$WORK/homes/pm" pm-home
  # 추가 하네스: claude 사본에 add-harness opencode.
  cp -a "$WORK/homes/claude" "$WORK/homes/added"
  (cd "$WORK/homes/added" && "${CONFIG[@]}" add-harness opencode) >"$WORK/logs/add_harness.txt" 2>&1 || die "add-harness 가 실패했다: $WORK/logs/add_harness.txt"
  commit_all "$WORK/homes/added" add-harness
}

# --- 후보 트리 ----------------------------------------------------------------------------------------------------

BRIDGE_MANIFESTS=(.project_manager/engine.manifest templates/claude_code/.project_manager/engine.manifest
  templates/codex/.project_manager/engine.manifest templates/opencode/.project_manager/engine.manifest)

simulate_r9_05() {  # R9-05 차례 3 흉내(R9-05 가 지운다): 엔진 행은 다리 갱신기 하나만, 다리 갱신기를 그 자리에.
  local manifest
  for manifest in "${BRIDGE_MANIFESTS[@]}"; do
    { grep -v '^\.project_manager/tools/' "$WORK/cand/$manifest" || true; printf '.project_manager/tools/pm_update.py\n'; } > "$WORK/cand/$manifest.new"
    mv "$WORK/cand/$manifest.new" "$WORK/cand/$manifest"
  done
  cp "$WORK/cand/tools/bridge/pm_update.py" "$WORK/cand/.project_manager/tools/pm_update.py"
}

check_candidate_shape() {  # I-12
  local manifest rows file="$WORK/cand/.project_manager/tools/pm_update.py" key
  for manifest in "${BRIDGE_MANIFESTS[@]}"; do
    [ -f "$WORK/cand/$manifest" ] || die "후보 꼴: $manifest 가 없다"
    rows=$(grep '^\.project_manager/tools/' "$WORK/cand/$manifest" || true)
    [ "$rows" = ".project_manager/tools/pm_update.py" ] || die "후보 꼴: $manifest 의 tools 행이 pm_update.py 하나가 아니다"
  done
  for key in RELEASE_BASE RELEASE_VERSION; do
    [ "$(grep -c "^$key = \"" "$file")" = 1 ] || die "후보 꼴: $file 에 $key 줄이 하나가 아니다"
  done
}

make_fake() {  # <출력> <판> <커밋>: 가짜 pm 에 정체 꼬리를 붙인다.
  cp "$WORK/fake/fake_pm$EXE" "$1"
  printf '\n#pm-fake-identity=%s %s\n' "$2" "$3" >> "$1"
  chmod +x "$1"
}

make_candidate() {
  mkdir -p "$WORK/cand"
  git -C "$SRC" ls-files -z --cached --others --exclude-standard | tar -C "$SRC" --null -T - -cf - | tar -x -C "$WORK/cand"
  simulate_r9_05
  check_candidate_shape
  RELEASE_VERSION=$(sed -n 's/^RELEASE_VERSION = "\(.*\)"$/\1/p' "$WORK/cand/.project_manager/tools/pm_update.py")
  sed "s#^RELEASE_BASE = .*#RELEASE_BASE = \"$(file_url "$WORK/rel")\"#" "$WORK/cand/.project_manager/tools/pm_update.py" > "$WORK/cand/pm_update.new"
  mv "$WORK/cand/pm_update.new" "$WORK/cand/.project_manager/tools/pm_update.py"
  git -C "$WORK/cand" init -q
  commit_all "$WORK/cand" cand
  CAND_HEAD=$(git -C "$WORK/cand" rev-parse HEAD)
  mkdir -p "$WORK/cand/target/release"
  make_fake "$WORK/cand/target/release/pm$EXE" "$RELEASE_VERSION" "$CAND_HEAD"
  git clone -q --bare "$WORK/cand" "$WORK/cand.git"
  # 낡은 빌드: 빈 커밋 하나 뒤의 clone 에 이전 HEAD 정체의 빌드.
  git clone -q "$WORK/cand" "$WORK/cand3"
  git -C "$WORK/cand3" commit -q --allow-empty -m newer
  mkdir -p "$WORK/cand3/target/release"
  cp "$WORK/cand/target/release/pm$EXE" "$WORK/cand3/target/release/pm$EXE"
  # 가짜 릴리즈: 자산과 SHA256SUMS 한 줄. 실패 사례를 위해 좋은 사본(rel.good)을 둔다.
  if [ "$IS_WINDOWS" = 1 ]; then ASSET="pm-x86_64-pc-windows-msvc.exe"; else ASSET="pm-x86_64-unknown-linux-musl"; fi
  REL_DIR="$WORK/rel/download/$RELEASE_VERSION"
  mkdir -p "$REL_DIR"
  make_fake "$REL_DIR/$ASSET" "$RELEASE_VERSION" "$(printf 'a%.0s' $(seq 40))"
  write_sums
  cp -a "$WORK/rel" "$WORK/rel.good"
}

write_sums() { (cd "$REL_DIR" && sha256sum "$ASSET" > SHA256SUMS); }

restore_release() { rm -rf "$WORK/rel" "$WORK/rel.moved"; cp -a "$WORK/rel.good" "$WORK/rel"; }

# --- 사례 도우미 --------------------------------------------------------------------------------------------------

CASE_ID=""
CASE_PROBLEMS=()
RC=0
OUT="" ERR=""

if [ "$IS_WINDOWS" = 1 ]; then UPDATE=(cmd.exe //c pm-update.cmd); CONFIG=(cmd.exe //c pm-config.cmd)
else UPDATE=(./pm-update.sh); CONFIG=(./pm-config.sh); fi

begin_case() {  # <번호>
  CASE_ID=$1
  CASE_PROBLEMS=()
  OUT="$WORK/logs/$1.out"
  ERR="$WORK/logs/$1.err"
  PM_LOG="$WORK/logs/$1.pm"
  : > "$PM_LOG"
}

new_home() {  # <종류> <사례 이름> → HOME_DIR
  HOME_DIR="$WORK/cases/$2"
  mkdir -p "$WORK/cases"
  cp -a "$WORK/homes/$1" "$HOME_DIR"
}

set_upstream() {  # <홈> <값>: 값은 환경 변수로 넘겨 awk 가 그대로 쓴다(역슬래시가 든 Windows 경로가 변하지 않는다).
  local conf="$1/.project_manager/local.conf"
  NEW_UPSTREAM="$2" awk '/^upstream\.path=/ { print "upstream.path=" ENVIRON["NEW_UPSTREAM"]; next } { print }' "$conf" > "$conf.new" \
    && mv "$conf.new" "$conf" || die "local.conf 를 바꾸지 못했다: $conf"
  [ "$(grep -c '^upstream\.path=' "$conf")" = 1 ] && grep -q -x -F -- "upstream.path=$2" "$conf" \
    || die "local.conf 의 upstream.path 줄이 하나가 아니거나 값이 다르다: $conf"
}

write_shell_pm() {  # <출력> <본문>: 판 정체를 답하는 셸 가짜 pm(Linux 만). 본문은 `--version` 이 아닌 호출에서 돈다.
  printf '#!/bin/sh\nif [ "$1" = --version ]; then echo "pm %s (%s)"; exit 0; fi\n%s\n' \
    "$RELEASE_VERSION" "$(printf 'c%.0s' $(seq 40))" "$2" > "$1"
  chmod +x "$1"
}

run_in() {  # <폴더> <가짜 pm 종료 코드> <명령...>: 출력은 $OUT·$ERR 에 덮어쓰고 종료 코드는 RC 에 둔다.
  local dir=$1 fake_rc=$2
  shift 2
  RC=0
  (cd "$dir" && env PM_FAKE_LOG="$PM_LOG" PM_FAKE_RC="$fake_rc" "$@") >"$OUT" 2>"$ERR" || RC=$?
}

pm_calls() { wc -l < "$PM_LOG" | tr -d ' '; }
pm_args() { sed -n "${1}p" "$PM_LOG" | sed 's/^.* args=//'; }
pm_cwd() { sed -n "${1}p" "$PM_LOG" | sed 's/^.* cwd=\(.*\) args=.*$/\1/'; }
home_path() { (cd "$1" && pwd -P); }
git_state() { git -C "$1" status --porcelain; }

problem() { CASE_PROBLEMS+=("$*"); }
expect_equal() { [ "$2" = "$3" ] || problem "$1: 기대 [$3] 실제 [$2]"; }
expect_text() {  # <라벨> <파일> <글>
  grep -q -F -- "$3" "$2" || problem "$1: '$3' 가 $2 에 없다"
}
expect_same_bytes() { cmp -s "$2" "$3" || problem "$1: 바이트가 다르다"; }
expect_bridge_call() {  # <홈> <몇째 호출>
  expect_equal "pm 인자" "$(pm_args "$2")" "--home${UNIT_SEPARATOR}$(native "$(home_path "$1")")${UNIT_SEPARATOR}bridge"
}
expect_files_in() {  # <라벨> <폴더> <개수>
  local count=0
  [ -d "$2" ] && count=$(find "$2" -type f | wc -l | tr -d ' ')
  expect_equal "$1" "$count" "$3"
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

# --- 사례 ---------------------------------------------------------------------------------------------------------

check_started_from_checkout() {  # <홈> <기대 가짜 빌드가 든 경로>: U01·U02 공통
  expect_equal "종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 1
  expect_bridge_call "$1" 1
  expect_same_bytes "bin/pm" "$1/.project_manager/bin/pm$EXE" "$WORK/cand/target/release/pm$EXE"
  expect_equal "git 상태" "$(git_state "$1")" "$START_STATE"
}

case_u01() {
  begin_case U01; new_home claude u01
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  check_started_from_checkout "$HOME_DIR"
  end_case "claude 홈, --from 후보(빌드 복사)"
}

case_u02() {
  begin_case U02; new_home codex u02
  set_upstream "$HOME_DIR" "$(native "$WORK/cand")"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}"
  check_started_from_checkout "$HOME_DIR"
  end_case "codex 홈, upstream.path=후보 경로"
}

case_u03() {
  begin_case U03; new_home opencode u03
  set_upstream "$HOME_DIR" "$(file_url "$WORK/cand.git")"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}"
  expect_equal "종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 1
  expect_same_bytes "bin/pm" "$HOME_DIR/.project_manager/bin/pm$EXE" "$REL_DIR/$ASSET"
  expect_text "출력" "$OUT" "✓ 실행 파일 확인:"
  end_case "opencode 홈, upstream.path=file:// 주소(릴리즈 받기)"
}

case_u04() {
  begin_case U04; new_home all u04
  set_upstream "$HOME_DIR" "$(file_url "$WORK/cand.git")"
  run_in "$HOME_DIR" 3 "${UPDATE[@]}"
  expect_equal "첫 실행 종료 코드" "$RC" 3
  mv "$WORK/rel" "$WORK/rel.moved"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}"
  expect_equal "다시 돌리기 종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 2
  expect_text "출력" "$OUT" "(그대로)"
  restore_release
  # 다른 판의 bin/pm 은 그대로 쓰지 않고 릴리즈에서 다시 받는다.
  make_fake "$HOME_DIR/.project_manager/bin/pm$EXE" v1.9.9 "$(printf 'b%.0s' $(seq 40))"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}"
  expect_equal "다른 판 종료 코드" "$RC" 0
  expect_text "다른 판 출력" "$OUT" "실행 파일 받기:"
  expect_same_bytes "다른 판 bin/pm" "$HOME_DIR/.project_manager/bin/pm$EXE" "$REL_DIR/$ASSET"
  expect_equal "다른 판 pm 호출" "$(pm_calls)" 3
  if [ "$IS_WINDOWS" = 0 ]; then
    # 인계 값은 pm 에 넘기지 않고, 신호로 끝난 pm 은 128 더하기 신호 번호로 전달한다.
    write_shell_pm "$HOME_DIR/.project_manager/bin/pm" "env > \"$WORK/logs/U04.env\""
    local handoff="{\"dest\":\"$HOME_DIR\",\"source\":\"$WORK/v110\",\"transferred\":1}"
    run_in "$HOME_DIR" 0 env PM_UPDATE_COMPLETION="$handoff" "${PY[@]}" "$HOME_DIR/.project_manager/tools/pm_update.py"
    expect_equal "환경 확인 종료 코드" "$RC" 0
    [ -s "$WORK/logs/U04.env" ] || problem "pm 이 받은 환경 기록이 없다"
    ! grep -q '^PM_UPDATE_COMPLETION=' "$WORK/logs/U04.env" || problem "인계 값이 pm 에 넘어갔다"
    write_shell_pm "$HOME_DIR/.project_manager/bin/pm" 'kill -TERM $$'
    run_in "$HOME_DIR" 0 "${UPDATE[@]}"
    expect_equal "신호 종료 코드" "$RC" 143
  fi
  end_case "pm 종료 코드 3 전달, 다시 돌리기는 받지 않고 그대로, 다른 판은 다시 받음, 인계 값 미전달, 신호 종료 코드"
}

tamper_asset() {  # 받은 자산을 바꿔 sha256 이 다르게 한다. Linux 는 실행되면 표지 파일을 만드는 스크립트로 바꾼다.
  if [ "$IS_WINDOWS" = 1 ]; then printf 'x' >> "$REL_DIR/$ASSET"; return; fi
  printf '#!/bin/sh\n: > "%s"\nexit 0\n' "$WORK/tamper.ran" > "$REL_DIR/$ASSET"
  chmod +x "$REL_DIR/$ASSET"
}

case_u05() {
  begin_case U05
  local variant home
  for variant in a b c; do
    new_home all "u05$variant"; home=$HOME_DIR
    set_upstream "$home" "$(file_url "$WORK/cand.git")"
    case "$variant" in
      a) rm "$REL_DIR/SHA256SUMS"; run_in "$home" 0 "${UPDATE[@]}"; expect_text "SHA256SUMS 없음" "$ERR" "받지 못했다:" ;;
      b) tamper_asset; run_in "$home" 0 "${UPDATE[@]}"; expect_text "sha256 다름" "$ERR" "SHA256SUMS(" ;;
      c) make_fake "$REL_DIR/$ASSET" v9.9.9 "$(printf 'a%.0s' $(seq 40))"; write_sums; run_in "$home" 0 "${UPDATE[@]}"; expect_text "판 다름" "$ERR" "요청한 판" ;;
    esac
    expect_equal "$variant 종료 코드" "$RC" 1
    expect_equal "$variant pm 호출" "$(pm_calls)" 0
    expect_equal "$variant git 상태" "$(git_state "$home")" "$FAILED_STATE"
    expect_files_in "$variant bin 파일" "$home/.project_manager/bin" 0
    restore_release
  done
  run_in "$HOME_DIR" 0 "${UPDATE[@]}"
  expect_equal "다시 돌리기 종료 코드" "$RC" 0
  expect_equal "다시 돌리기 pm 호출" "$(pm_calls)" 1
  expect_equal "sha256 다름 자산 실행 표지" "$([ -e "$WORK/tamper.ran" ] && echo ran || echo none)" none
  if [ "$IS_WINDOWS" = 0 ]; then  # d: curl 이 없으면 자산 주소와 bin/pm 자리를 안내하고 아무것도 두지 않는다.
    local calls_before empty="$WORK/emptybin"
    mkdir -p "$empty"
    calls_before=$(pm_calls)
    new_home all u05d
    cp "$WORK/cand/.project_manager/tools/pm_update.py" "$HOME_DIR/.project_manager/tools/pm_update.py"
    run_in "$HOME_DIR" 0 env PATH="$empty" "$(command -v "${PY[0]}")" -I -B "$HOME_DIR/.project_manager/tools/pm_update.py"
    expect_equal "d 종료 코드" "$RC" 1
    expect_text "d curl 없음" "$ERR" "curl 을 찾지 못했다"
    expect_text "d 자산 이름" "$ERR" "$ASSET"
    expect_text "d bin/pm 자리" "$ERR" ".project_manager/bin/pm 에 둔다"
    expect_equal "d pm 호출" "$(pm_calls)" "$calls_before"
    expect_files_in "d bin 파일" "$HOME_DIR/.project_manager/bin" 0
  fi
  end_case "받기 실패 셋은 pm 을 부르지 않고 홈에 파일을 남기지 않는다, 릴리즈를 되돌리면 다시 돌리기 성공"
}

case_u06() {
  begin_case U06; new_home pm u06
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  check_started_from_checkout "$HOME_DIR"
  end_case "PM 홈 꼴(보호 훅, 대여 기록이 있는 홈)"
}

case_u07() {
  begin_case U07; new_home added u07
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  expect_equal "종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 1
  end_case "추가 하네스를 얹은 홈"
}

case_u08() {
  begin_case U08; new_home claude u08
  run_in "$WORK" 0 "${PY[@]}" "$(native "$WORK/v110/.project_manager/tools/pm_update.py")" --into "$(native "$HOME_DIR")" --from "$(native "$WORK/cand")"
  expect_equal "종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 1
  expect_bridge_call "$HOME_DIR" 1
  expect_equal "pm 현재 폴더" "$(pm_cwd 1)" "$(native "$(home_path "$WORK")")"
  end_case "관리자 꼴(--into 홈, 현재 폴더는 홈이 아님)"
}

case_u09() {
  begin_case U09; new_home claude u09
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand")" --dry-run
  expect_equal "㉠ 종료 코드" "$RC" 0
  expect_text "㉠ 출력" "$OUT" "[dry-run] 엔진 코드 1 파일 변경 예정"
  expect_equal "㉠ pm 호출" "$(pm_calls)" 0
  expect_equal "㉠ git 상태" "$(git_state "$HOME_DIR")" ""
  run_in "$HOME_DIR" 3 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  local state_before bin_copy="$WORK/cases/u09.pm.copy"
  state_before=$(git_state "$HOME_DIR")
  cp "$HOME_DIR/.project_manager/bin/pm$EXE" "$bin_copy"
  touch -d 2000-01-01 "$HOME_DIR/.project_manager/bin/pm$EXE"  # 같은 바이트로 다시 써도 수정 시각이 바뀌어 드러난다
  local mtime_before
  mtime_before=$(stat -c %Y "$HOME_DIR/.project_manager/bin/pm$EXE")
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --dry-run
  expect_equal "㉡ 종료 코드" "$RC" 0
  expect_text "㉡ 출력" "$OUT" "[dry-run] 다리 명령:"
  run_in "$HOME_DIR" 0 "${CONFIG[@]}" update --from "$(native "$WORK/cand")" --dry-run
  expect_equal "㉢ 종료 코드" "$RC" 0
  expect_text "㉢ 출력" "$OUT" "[dry-run] 다리 명령:"
  expect_equal "pm 호출" "$(pm_calls)" 1
  expect_equal "git 상태" "$(git_state "$HOME_DIR")" "$state_before"
  expect_same_bytes "bin/pm" "$HOME_DIR/.project_manager/bin/pm$EXE" "$bin_copy"
  expect_equal "bin/pm 수정 시각" "$(stat -c %Y "$HOME_DIR/.project_manager/bin/pm$EXE")" "$mtime_before"
  end_case "--dry-run 은 받지도 쓰지도 pm 을 부르지도 않는다(첫 실행, 다시 돌리기, pm-config update)"
}

case_u10() {
  begin_case U10; new_home claude u10
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand3")"
  expect_equal "종료 코드" "$RC" 1
  expect_text "표준 오류" "$ERR" "다시 빌드한다"
  expect_equal "pm 호출" "$(pm_calls)" 0
  [ ! -e "$HOME_DIR/.project_manager/bin/pm$EXE" ] || problem "bin/pm 이 있다"
  # .git 없는 checkout 은 git 을 부르기 전에 멈춘다.
  mkdir -p "$WORK/nogit/target/release"
  cp "$WORK/cand/target/release/pm$EXE" "$WORK/nogit/target/release/pm$EXE"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/nogit")"
  expect_equal ".git 없음 종료 코드" "$RC" 1
  expect_text ".git 없음 표준 오류" "$ERR" "git checkout 이 아니다"
  expect_equal ".git 없음 pm 호출" "$(pm_calls)" 0
  end_case "낡은 빌드(checkout HEAD 와 빌드 정체가 다름), .git 없는 checkout"
}

case_u11() {
  begin_case U11; new_home claude u11
  run_in "$HOME_DIR" 3 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --bogus
  expect_equal "모르는 인자 종료 코드" "$RC" 2
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --help
  expect_equal "--help 종료 코드" "$RC" 0
  expect_equal "pm 호출" "$(pm_calls)" 1
  end_case "모르는 인자는 종료 2, --help 는 종료 0 이고 둘 다 pm 을 부르지 않는다"
}

case_u12() {
  if [ "$IS_WINDOWS" = 1 ]; then skip_case U12 "bin 이 링크" "Windows 는 링크 권한이 없다"; return; fi
  begin_case U12; new_home claude u12
  mkdir -p "$WORK/outside"
  ln -s "$WORK/outside" "$HOME_DIR/.project_manager/bin"
  run_in "$HOME_DIR" 0 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  expect_equal "종료 코드" "$RC" 1
  expect_text "표준 오류" "$ERR" "안전하지 않"
  expect_files_in "링크 대상" "$WORK/outside" 0
  expect_equal "pm 호출" "$(pm_calls)" 0
  end_case "bin 이 링크면 멈추고 링크 대상에 쓰지 않는다"
}

case_u13() {
  begin_case U13; new_home claude u13
  run_in "$HOME_DIR" 3 "${UPDATE[@]}" --from "$(native "$WORK/cand")"
  local kept="$WORK/cases/u13.pm.copy" handoff
  cp "$HOME_DIR/.project_manager/bin/pm$EXE" "$kept"
  handoff="{\"dest\":\"$(native "$WORK/other" | sed 's#\\#\\\\#g')\",\"source\":\"$(native "$WORK/cand" | sed 's#\\#\\\\#g')\",\"transferred\":1}"
  run_in "$HOME_DIR" 0 env PM_UPDATE_COMPLETION="$handoff" "${PY[@]}" "$(native "$HOME_DIR/.project_manager/tools/pm_update.py")"
  expect_equal "종료 코드" "$RC" 1
  expect_text "표준 오류" "$ERR" "인계 값"
  expect_equal "pm 호출" "$(pm_calls)" 1
  expect_same_bytes "bin/pm" "$HOME_DIR/.project_manager/bin/pm$EXE" "$kept"
  end_case "다른 홈을 가리키는 인계 값은 멈추고 bin/pm 을 바꾸지 않는다"
}

# --- 본문 ---------------------------------------------------------------------------------------------------------

cleanup_on_exit() {
  if [ "$KEEP_WORK" = 0 ] && [ -n "$WORK" ] && [ "$FAILED" = 0 ] && [ "$PASSED" -gt 0 ]; then
    rm -rf "$WORK"
  elif [ -n "$WORK" ]; then
    echo "작업 폴더를 남겼다: $WORK" >&2
  fi
}

main() {
  check_requirements
  prepare_work_dir
  trap cleanup_on_exit EXIT
  compile_fake_pm
  isolate_environment
  make_v110_tree
  make_homes
  make_candidate
  case_u01; case_u02; case_u03; case_u04; case_u05; case_u06; case_u07
  case_u08; case_u09; case_u10; case_u11; case_u12; case_u13
  echo "올라오기 검증 끝: $PASSED 통과, $FAILED 실패, $SKIPPED 건너뜀"
  [ "$FAILED" = 0 ] && [ "$PASSED" -gt 0 ]
}

main
