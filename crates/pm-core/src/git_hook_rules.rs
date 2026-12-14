//! git 훅의 순수 규칙과 글 (Python `infra/protected_hooks.py` 의 두 셸 본문 판정·글, `infra/pre_push_hook.py` 의 서명·설치
//! 생략 글, `app/repo_protection.py` 의 낮춤 경고, `app/update_adapters.py` 의 다시 설치 요약 글).
//!
//! 훅 파일 셋(보호 pre-push, 보호 pre-commit, PM 홈 pre-push)은 `pm` 을 절대 경로로 부르는 세 줄 sh 파일이다(사용자 결정 U4 B 가정).
//! 판정은 `pm hook git …` 가 한다. 셸 본문의 글은 셸 변수 자리만 값으로 바꾸고 바이트를 그대로 옮겼다. 글 안의 Python 명령
//! 이름(`board.py`, `pm-config`, `worktree_pool.py`, `additional_reviewer.py`)은 9단계 문서 작업이 바꾼다.

use crate::ticket_rules::py_decimal_value;
use std::path::Path;

/// PM 홈 pre-push 훅을 알아보는 서명 바이트(Python `_PM_HOOK_SIGNATURE`). 서명 없는 훅은 남의 훅이다.
pub const HOME_HOOK_SIGNATURE: &str = "pm pre-push gate";
/// 보호 push 허용 변수(값이 정확히 `1` 일 때만 켜진다).
pub const ALLOW_PROTECTED_PUSH: &str = "PM_ALLOW_PROTECTED_PUSH";
/// 보호 브랜치·브랜치 없는 HEAD commit 허용 변수.
pub const ALLOW_PROTECTED_COMMIT: &str = "PM_ALLOW_PROTECTED_COMMIT";
/// release 의 라이브 시험 우회 변수.
pub const SKIP_LIVE_TEST: &str = "PM_SKIP_LIVE_TEST";
/// self-test 의 자기 검증 우회 변수.
pub const SKIP_SELF_TEST: &str = "PM_SKIP_SELF_TEST";
/// 자기 검증 우회 사유 변수.
pub const SELF_TEST_BYPASS_REASON: &str = "PM_SELF_TEST_BYPASS_REASON";
/// 켜짐 값(셸 `[ "$X" = "1" ]`).
pub const SWITCH_ON: &str = "1";
/// git 이 push 하는 브랜치 ref 의 접두.
const BRANCH_REF_PREFIX: &[u8] = b"refs/heads/";
/// 우회 사유에서 공백 하나로 바꾸는 글자(셸 `tr '\r\n\t' '   '`).
const REASON_BREAKERS: [char; 3] = ['\r', '\n', '\t'];
/// dash `[:space:]` 의 ASCII 공백(C 로케일 `isspace`).
const ASCII_SPACE: [char; 6] = [' ', '\t', '\n', '\u{b}', '\u{c}', '\r'];
/// 표식 파일의 두 값(Python `release-must-fix` 한 줄).
const MARKER_CLEAR: &[u8] = b"clear";
const MARKER_BLOCKED: &[u8] = b"blocked";
/// UTC 시각 글의 끝(`iso_seconds(now, 0)`)과 감사 기록의 끝(`date -u '+…Z'`).
const UTC_OFFSET_SUFFIX: &str = "+00:00";
const UTC_ZULU_SUFFIX: &str = "Z";
/// 훅 파일 첫 줄.
const SHEBANG: &str = "#!/bin/sh";
/// 훅 파일 둘째 줄의 꼬리.
const WRITTEN_BY_PM: &str = "(pm 이 쓴 파일. 고치지 말 것)";

/// 훅 파일의 갈래.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookFile {
    ProtectedPrePush,
    ProtectedPreCommit,
    HomePrePush,
}

/// 셸 작은따옴표 감싸기 — 안의 `'` 는 `'\''` 로 쓴다.
pub fn sh_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// 훅 파일 바이트(LF). `HomePrePush` 는 `repo` 를 쓰지 않는다. `pm`·`home` 은 sh 가 읽는 경로 글(Windows 는 `/` 구분자)이다.
pub fn hook_file_bytes(kind: HookFile, pm: &str, home: &str, repo: &str) -> Vec<u8> {
    let (comment, command) = match kind {
        HookFile::ProtectedPrePush => {
            ("# pm 보호 브랜치 pre-push 훅".to_string(), format!("hook git pre-push --repo {}", sh_single_quote(repo)))
        }
        HookFile::ProtectedPreCommit => {
            ("# pm 보호 브랜치 pre-commit 훅".to_string(), format!("hook git pre-commit --repo {}", sh_single_quote(repo)))
        }
        HookFile::HomePrePush => (format!("# {HOME_HOOK_SIGNATURE}"), "hook git home-pre-push".to_string()),
    };
    format!(
        "{SHEBANG}\n{comment} {WRITTEN_BY_PM}\nexec {} --home {} {command}\n",
        sh_single_quote(pm),
        sh_single_quote(home)
    )
    .into_bytes()
}

/// 훅 바이트에 PM 홈 훅 서명이 있는가(Python `_is_pm_hook`, 인코딩 무관 바이트 포함).
pub fn is_home_hook(bytes: &[u8]) -> bool {
    let signature = HOME_HOOK_SIGNATURE.as_bytes();
    bytes.windows(signature.len()).any(|window| window == signature)
}

/// push 하는 ref 한 줄에서 판정이 쓰는 두 칸.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushRef<'a> {
    pub local_sha: &'a [u8],
    pub remote_ref: &'a [u8],
}

/// pre-push 표준 입력을 ref 줄로 가른다. 줄마다 공백으로 넷이어야 한다(`Err` 는 넷이 아닌 줄). 빈 입력은 빈 목록이다.
pub fn parse_push_refs(input: &[u8]) -> Result<Vec<PushRef<'_>>, Vec<u8>> {
    let body = input.strip_suffix(b"\n").unwrap_or(input);
    if body.is_empty() {
        return Ok(Vec::new());
    }
    body.split(|byte| *byte == b'\n')
        .map(|line| {
            let fields: Vec<&[u8]> = line.split(|byte| *byte == b' ').collect();
            match fields[..] {
                [local_ref, local_sha, remote_ref, remote_sha]
                    if [local_ref, local_sha, remote_ref, remote_sha].iter().all(|field| !field.is_empty()) =>
                {
                    Ok(PushRef { local_sha, remote_ref })
                }
                _ => Err(line.to_vec()),
            }
        })
        .collect()
}

/// `refs/heads/<브랜치>` 의 브랜치 바이트. 브랜치 ref 가 아니면(태그 등) None.
pub fn pushed_branch(remote_ref: &[u8]) -> Option<&[u8]> {
    remote_ref.strip_prefix(BRANCH_REF_PREFIX)
}

/// release 의 라이브 시험 우회 때 읽는 남은 must-fix 표식의 판정(표 5-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MustFixMarker {
    Clear,
    Blocked,
    /// 없음, 끝 줄바꿈 없음, 둘째 줄이 있음.
    Unreadable,
    /// 첫 줄이 `clear`·`blocked` 가 아님 — 첫 줄 원문(CR 포함).
    Malformed(Vec<u8>),
}

/// 표식 바이트(없으면 None)를 판정한다. 셸 `read` 두 번과 같은 결과다.
pub fn parse_must_fix_marker(bytes: Option<&[u8]>) -> MustFixMarker {
    let Some(bytes) = bytes else { return MustFixMarker::Unreadable };
    let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') else { return MustFixMarker::Unreadable };
    let (first, rest) = (&bytes[..newline], &bytes[newline + 1..]);
    if !rest.is_empty() {
        return MustFixMarker::Unreadable;
    }
    match first {
        MARKER_CLEAR => MustFixMarker::Clear,
        MARKER_BLOCKED => MustFixMarker::Blocked,
        other => MustFixMarker::Malformed(other.to_vec()),
    }
}

/// 우회 사유 — CR·LF·TAB 을 공백 하나씩으로 바꾼다. ASCII 공백뿐이거나 비었으면 None(거절).
pub fn bypass_reason(raw: &str) -> Option<String> {
    let reason: String = raw.chars().map(|c| if REASON_BREAKERS.contains(&c) { ' ' } else { c }).collect();
    reason.chars().any(|c| !ASCII_SPACE.contains(&c)).then_some(reason)
}

/// 우회 중 작업 트리 상태(감사 값).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dirty {
    True,
    False,
    /// `git status` 를 띄우지 못했거나 종료 코드가 0 이 아님(14장 P3).
    Unknown,
}

impl Dirty {
    pub fn as_str(self) -> &'static str {
        match self {
            Dirty::True => "true",
            Dirty::False => "false",
            Dirty::Unknown => "unknown",
        }
    }
}

/// `iso_seconds(now, 0)` 글을 감사 기록 시각(`…Z`)으로 바꾼다.
pub fn zulu_time(iso_utc: &str) -> String {
    match iso_utc.strip_suffix(UTC_OFFSET_SUFFIX) {
        Some(head) => format!("{head}{UTC_ZULU_SUFFIX}"),
        None => iso_utc.to_string(),
    }
}

/// 우회 기록 한 줄(줄 끝 LF).
pub fn bypass_audit_line(at_z: &str, repo: &str, branch: &str, sha: &str, dirty: Dirty, reason: &str) -> String {
    format!("{at_z}\trepo={repo}\tbranch={branch}\tsha={sha}\tdirty={}\treason={reason}\n", dirty.as_str())
}

/// 허용된 보호 push 에 더 요구하는 증거.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    /// 그 커밋의 라이브 시험 green 기록(프레임워크 자기 저장소).
    Release,
    /// 그 트리의 회귀 green(채택자).
    SelfTest,
}

/// upstream 경로(풀린 절대 경로)가 이 홈의 `work/<저장소>_<번호>` 슬롯인가. 번호는 10진 숫자(Python `\d` 와 같은 규칙)다.
pub fn is_release_slot(work_root: &Path, candidate: &Path, repo: &str) -> bool {
    if candidate.parent() != Some(work_root) {
        return false;
    }
    let Some(name) = candidate.file_name().and_then(|name| name.to_str()) else { return false };
    let Some((head, number)) = name.rsplit_once('_') else { return false };
    head == repo && !number.is_empty() && number.chars().all(|c| py_decimal_value(c).is_some())
}

// ── 글 (5.1절) ───────────────────────────────────────────────────────────

fn lines(text: &[&str]) -> Vec<String> {
    text.iter().map(|line| line.to_string()).collect()
}

/// A1 — 보호 ref, 허용 없음.
pub fn refuse_protected_push(branch: &str) -> Vec<String> {
    let mut out = vec![format!("[pm 보호 가드] 보호 브랜치 '{branch}' 로의 push 거부.")];
    out.extend(lines(&[
        "  PM 은 보호 브랜치에 자율 commit/push 하지 않는다 — feature 브랜치로 작업하고",
        "  main 갱신은 사용자에게 맡긴다(PR/머지). 사용자 명시 OK 면:",
        "    PM_ALLOW_PROTECTED_PUSH=1 git push ...",
    ]));
    out
}

/// B1 — release, 라이브 시험 확인이 성공 아님.
pub fn refuse_live_test_not_green(branch: &str) -> Vec<String> {
    let mut out = vec![format!("[pm 라이브 시험 통과 조건] 보호 브랜치 '{branch}' push 거부 — 라이브 시험 통과 조건 미충족(green 아님).")];
    out.extend(lines(&[
        "  릴리즈(main 머지)는 릴리즈 라이브 시험 묶음이 이 커밋에서 green 이어야 한다(위 사유 참조).",
        "  - 환경 문제(오프라인·LLM 서비스 장애/한도·통과 조건 검사 오작동)면 — 우회 아님·환경 복구 후 재실행:",
        "      board.py live-test record",
        "  - 라이브-무관 변경(docs 등)·긴급 hotfix 면 — 우회(현행 남은 must-fix 없음 표시 clear 필요·부재면 record 1회 선행):",
        "      PM_SKIP_LIVE_TEST=1 PM_ALLOW_PROTECTED_PUSH=1 git push ...",
    ]));
    out
}

/// B2 — 표식을 읽을 수 없음.
pub fn refuse_marker_unreadable(branch: &str) -> Vec<String> {
    let mut out =
        vec![format!("[pm 라이브 시험 통과 조건] 보호 브랜치 '{branch}' push 거부 — 남은 must-fix 판정 표시를 읽을 수 없음.")];
    out.extend(lines(&[
        "  PM_SKIP_LIVE_TEST 는 남은 must-fix 가 없다는 현행 표시(clear)가 명확할 때만 허용된다 — 부재·손상·판독 실패는 fail-closed.",
        "  기록/환경을 복구하고 표시를 다시 생성하라:",
        "    board.py live-test record",
    ]));
    out
}

/// B3 — 표식 `blocked`.
pub fn refuse_marker_blocked(branch: &str) -> Vec<String> {
    let mut out = vec![format!("[pm 라이브 시험 통과 조건] 보호 브랜치 '{branch}' push 거부 — 남은 must-fix 있음.")];
    out.extend(lines(&[
        "  PM_SKIP_LIVE_TEST 는 라이브 시험을 건너뛰는 우회이고 이 차단은 남은 must-fix 때문이다 — 우회 대상이 아니다.",
        "  현재 티켓 fix의 기계 확인 증거로 리뷰 집계 티켓마다 처분을 선언한 뒤 다시 기록하라:",
        "    additional_reviewer.py --resolve-review <T-NNNN> --pm-verified",
        "    board.py live-test record",
    ]));
    out
}

/// B4 — 표식 형식 오류. 첫 줄 원문은 UTF-8 이 아니면 대체 문자로 보인다.
pub fn refuse_marker_malformed(branch: &str, first_line: &[u8]) -> Vec<String> {
    vec![
        format!(
            "[pm 라이브 시험 통과 조건] 보호 브랜치 '{branch}' push 거부 — 남은 must-fix 판정 표시 형식 오류('{}').",
            String::from_utf8_lossy(first_line)
        ),
        "  허용 형식은 writer가 원자 기록한 clear 또는 blocked 정확 한 줄뿐이다. board.py live-test record를 다시 실행하라.".to_string(),
    ]
}

/// C1 — HEAD 고정 거부. `head` 가 None 이면 `미해소`.
pub fn refuse_head_pin(head: Option<&str>, push_sha: &str) -> Vec<String> {
    let mut out = lines(&[
        "[pm 보호 가드] 채택자 자기 검증 기준을 push SHA에 고정할 수 없어 거부.",
        "  push 대상 브랜치를 checkout한 뒤 같은 HEAD에서 다시 push하라.",
    ]);
    out.push(format!("  checkout HEAD={} · push={push_sha}", head.unwrap_or("미해소")));
    out
}

/// C2 — clean 확인 불가.
pub fn refuse_clean_unknown() -> Vec<String> {
    lines(&[
        "[pm 보호 가드] 채택자 자기 검증 전 워킹트리 clean 상태를 확인할 수 없어 거부.",
        "  push 대상 checkout의 git status를 복구한 뒤 다시 push하라.",
    ])
}

/// C3 — 더러운 작업 폴더.
pub fn refuse_dirty_tree() -> Vec<String> {
    lines(&[
        "[pm 보호 가드] push SHA와 다른 dirty 워킹트리에서는 자기 검증할 수 없어 거부.",
        "  tracked/staged/untracked 변경을 commit·stash·정리한 clean checkout에서 다시 push하라.",
    ])
}

/// C4 — 자기 검증 시작.
pub fn self_test_start(root: &str) -> String {
    format!("[pm 보호 가드] 채택자 자기 검증: board.py regression check --cwd {root}")
}

/// C5 — 자기 검증 실패.
pub fn refuse_self_test_failed(rc: u8, repo: &str) -> Vec<String> {
    vec![
        format!("[pm 보호 가드] 채택자 자기 검증 통과 못 함(rc={rc}) — 보호 push 거부. 사유는 위 regression 출력."),
        format!("  검증 방법 보기·정하기: pm-config verify {repo}"),
        "  긴급 우회(감사 기록 필수): PM_SKIP_SELF_TEST=1 PM_SELF_TEST_BYPASS_REASON='사유' PM_ALLOW_PROTECTED_PUSH=1 git push ...".to_string(),
    ]
}

/// C6 — 우회 사유 없음.
pub fn refuse_bypass_without_reason() -> Vec<String> {
    lines(&["[pm 보호 가드] 채택자 자기 검증 우회 거부 — PM_SELF_TEST_BYPASS_REASON 사유가 필요하다."])
}

/// C7 — 우회 기록이 일반 파일이 아님.
pub fn refuse_bypass_log_not_regular() -> Vec<String> {
    lines(&["[pm 보호 가드] 채택자 자기 검증 우회 감사 로그가 일반 파일이 아님 — 보호 push 거부."])
}

/// C8 — 우회 기록 쓰기 실패.
pub fn refuse_bypass_log_write() -> Vec<String> {
    lines(&["[pm 보호 가드] 채택자 자기 검증 우회 감사 로그 기록 실패 — 보호 push 거부."])
}

/// C9 — 우회 사용 감사.
pub fn bypass_used(branch: &str, sha: &str, dirty: Dirty, reason: &str, log: &str) -> Vec<String> {
    vec![
        format!("[pm 보호 가드·감사] 채택자 자기 검증 우회 사용: branch={branch} sha={sha} dirty={}", dirty.as_str()),
        format!("  사유: {reason}"),
        format!("  기록: {log}"),
    ]
}

/// D1 — 보호 브랜치 commit.
pub fn refuse_protected_commit(branch: &str) -> Vec<String> {
    vec![
        format!("[pm 보호 가드] 보호 브랜치 '{branch}' 에서의 commit 거부."),
        "  PM 은 보호 브랜치에 자율 commit/push 하지 않는다 — 작업 브랜치로 옮겨 커밋하라:".to_string(),
        "    git switch -c <작업-브랜치>      # 새로 파거나".to_string(),
        "    git switch <기존-작업-브랜치>    # 이미 있으면 그리로".to_string(),
        format!("  릴리즈도 같다 — 릴리즈 커밋은 release 브랜치에서 하고 '{branch}' 은 merge 로 받는다"),
        "  (merge 커밋은 이 훅이 안 보므로 escape 불요).".to_string(),
        "  사용자 명시 OK 면:".to_string(),
        "    PM_ALLOW_PROTECTED_COMMIT=1 git commit ...".to_string(),
    ]
}

/// D2 — 브랜치 없는 HEAD commit.
pub fn refuse_branchless_commit() -> Vec<String> {
    lines(&[
        "[pm 보호 가드] 브랜치 없는 HEAD 에서의 commit 거부 — 이 커밋은 어느 브랜치에도 남지 않는다.",
        "  새 작업 브랜치: pm-config task branch <task> <슬롯> <브랜치> --from <부모-브랜치>",
        "  기존 브랜치로: worktree_pool.py switch <슬롯> <브랜치>",
        "  사용자 명시 OK 면: PM_ALLOW_PROTECTED_COMMIT=1 git commit ...",
    ])
}

/// E1 — git 저장소 지시 변수 목록 조회 실패(새 글).
pub fn refuse_env_list(rc: i32) -> String {
    format!("[pm 보호 가드] git 저장소 지시 변수 목록을 얻지 못해 거부(git rev-parse --local-env-vars rc={rc}).")
}

/// W1 — upstream 값을 얻지 못해 self-test 로 낮춤.
pub fn downgrade_without_upstream(repo: &str) -> String {
    format!(
        "⚠ 보호 push 통과 조건 수준 낮춤({repo}): local.conf upstream.path 값을 해소하지 못함 — release 대신 self-test를 사용한다; \
         upstream을 설정하라."
    )
}

/// W2 — 등록부 git 값을 얻지 못해 self-test 로 낮춤.
pub fn downgrade_without_registry_git(repo: &str) -> String {
    format!(
        "⚠ 보호 push 통과 조건 수준 낮춤({repo}): areas.md git 값을 해소하지 못함 — release 대신 self-test를 사용한다; 해당 repo의 \
         git URL을 등록하라."
    )
}

/// upstream 경로 해소 실패(Python `repo_protection.py` 85행 글).
pub fn upstream_path_unresolvable(value: &str, kind: &str, detail: &str) -> String {
    format!("upstream 경로 해소 실패({value}) — {kind}: {detail}")
}

// ── 설치·상태 글 (7장) ────────────────────────────────────────────────────

/// PM 홈 훅 알림 접두(Python `PM_HOOK_NOTICE_PREFIX`).
const HOME_HOOK_NOTICE_PREFIX: &str = "pre-push 훅: ";

/// 보호 훅 설치 성공 줄(표준 출력).
pub fn protected_hooks_installed(action: &str, repo: &str) -> String {
    format!("✓ 보호 브랜치 pre-push + pre-commit 훅 {action}: {repo}.")
}

/// PM 홈 훅 설치 생략 — 자기 `.git` 폴더 없음.
pub fn home_hook_no_own_git_dir(own: &str) -> String {
    format!("{HOME_HOOK_NOTICE_PREFIX}설치 생략 — 자기 `.git` 디렉터리가 없습니다 ({own}) · 훅은 자기 저장소의 `.git/hooks` 에만 씁니다.")
}

/// PM 홈 훅 설치 생략 — 훅 폴더가 자기 `.git` 밖.
pub fn home_hook_outside(hooks: &str, own: &str) -> String {
    format!("{HOME_HOOK_NOTICE_PREFIX}설치 생략 — 해소된 훅 폴더가 자기 `.git` 밖입니다 (훅 폴더 {hooks} · 자기 .git {own}).")
}

/// PM 홈 훅 설치 생략 — 서명 없는 남의 훅.
pub fn home_hook_foreign_kept(hook: &str) -> String {
    format!(
        "{HOME_HOOK_NOTICE_PREFIX}설치 생략 — 이미 있는 pre-push 가 PM 훅이 아니라 그대로 둡니다({hook}). 이 상태로는 push 때 PM 의 \
         회귀·lint 검사가 돌지 않습니다. 검사를 쓰려면 그 파일을 다른 곳으로 옮긴 뒤 pm-config init 을 다시 실행하십시오."
    )
}

/// `board init` 의 PM 홈 훅 설치 줄(표준 출력).
pub const HOME_HOOK_INSTALLED: &str =
    "✓ pre-push 훅 설치 — 자기 저장소의 .git/hooks (lint 통과 조건은 항상 · 회귀 통과 조건은 PM 홈이 담은 등록 저장소가 있을 때만)";
/// 부트스트랩의 PM 홈 훅 다시 쓰기 줄(표준 오류).
pub const HOME_HOOK_REWRITTEN_BOOTSTRAP: &str = "✓ PM 홈 pre-push 훅을 다시 썼다(설치된 훅이 지금 pm 이 쓸 내용과 달랐다).";
/// 갱신의 PM 홈 훅 다시 쓰기 줄(표준 출력).
pub const HOME_HOOK_REWRITTEN_UPDATE: &str = "  ✓ PM 홈 pre-push 훅을 다시 씀";
/// 갱신 dry-run 의 PM 홈 훅 다시 쓰기 예정 줄(표준 출력).
pub const HOME_HOOK_REWRITE_PLANNED: &str = "[dry-run] PM 홈 pre-push 훅을 다시 씀 예정";

/// 부트스트랩 맞추기의 원인 갈래.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileCause {
    HookFiles,
    Wiring,
    Both,
}

/// 부트스트랩 맞추기 알림(표준 오류).
pub fn reconcile_notice(repo: &str, cause: ReconcileCause) -> String {
    let cause = match cause {
        ReconcileCause::HookFiles => "훅 파일",
        ReconcileCause::Wiring => "bare core.hooksPath 등록",
        ReconcileCause::Both => "훅 파일·bare core.hooksPath 등록",
    };
    format!("[알림·0단계] {repo} 보호 훅의 {cause}이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.")
}

/// `repo protected <이름>` 보기의 훅 상태(7.6절).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookStatusLine {
    Absent,
    Different,
    Unwired,
    CurrentWiringUnknown,
    Current,
}

/// `repo protected <이름>` 보기의 셋째 줄(과 안내 줄). `bootstrap_entry` 는 `/pm-bootstrap`·`$pm-bootstrap`.
pub fn hook_status_lines(state: HookStatusLine, folder: &str, repo: &str, bootstrap_entry: &str) -> Vec<String> {
    match state {
        HookStatusLine::Absent => vec![
            format!("  훅: {folder} → (미설치) ⚠ 이 clone 엔 보호 훅이 아직 없다"),
            format!("    → 설치:  pm-config repo add {repo}  (멱등·bare 존재 전제)"),
        ],
        HookStatusLine::Different => vec![
            format!("  훅: {folder} → ⚠ 훅 파일이 지금 pm 이 쓸 내용과 다르다"),
            format!("    → 일치시키려면:  pm-config repo add {repo}   (또는 `{bootstrap_entry}` 이 세션 시작에 자동으로 일치시킴)"),
        ],
        HookStatusLine::Unwired => vec![
            format!(
                "  훅: {folder} → ⚠ 훅 미등록, bare `core.hooksPath` 가 이 폴더를 가리키지 않아 pre-push·pre-commit 훅이 실행되지 \
                 않는다(보호 꺼짐)"
            ),
            format!("    → 다시 등록:  pm-config repo add {repo}   (멱등·hooksPath 재설정)"),
        ],
        HookStatusLine::CurrentWiringUnknown => vec![format!("  훅: {folder} → ✓ 훅 파일 일치 (등록 확인 불가, bare 부재)")],
        HookStatusLine::Current => vec![format!("  훅: {folder} → ✓ 일치 (훅 파일·hooksPath 등록)")],
    }
}

/// 갱신 dry-run 의 다시 설치 예정 줄(Python `update_adapters.py` 567행).
pub fn reinstall_planned(drifted: &[String]) -> String {
    format!("→ 보호 브랜치 훅 (재)설치 예정: {} (설치된 훅이 현 엔진과 불일치·적용 안 함)", drifted.join(", "))
}

/// 갱신의 bare 없음 줄(Python `update_adapters.py` 571행).
pub fn reinstall_no_bare(no_bare: &[String]) -> String {
    format!(
        "→ 보호 훅 대상 아님(bare `.repos/<repo>.git` 부재): {} — 미러를 만들면(`pm-config repo add <repo>`) 훅이 걸린다.",
        no_bare.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 바꿔 옮김 `test_generated_hook_rejects_crlf_must_fix_marker`(표 5-1 전부), `test_generated_hook_adopter_bypass_neutralizes_tab_in_reason`
    /// 과 새 시험(훅 파일 바이트·따옴표, ref 줄, 사유 공백 규칙, 기록 줄, 서명, release 슬롯 경로). 한 시험에 모은다(계약 AT-001).
    #[test]
    fn git_hook_rules_cover_the_pure_decisions() {
        // 훅 파일 바이트(G1·G2·G3) — 공백·작은따옴표·한글 홈.
        let pm = "/h/홈 it's/.project_manager/bin/pm";
        let home = "/h/홈 it's";
        assert_eq!(
            String::from_utf8(hook_file_bytes(HookFile::ProtectedPrePush, pm, home, "code")).unwrap(),
            "#!/bin/sh\n# pm 보호 브랜치 pre-push 훅 (pm 이 쓴 파일. 고치지 말 것)\n\
             exec '/h/홈 it'\\''s/.project_manager/bin/pm' --home '/h/홈 it'\\''s' hook git pre-push --repo 'code'\n"
        );
        assert_eq!(
            String::from_utf8(hook_file_bytes(HookFile::ProtectedPreCommit, "/p", "/h", "c-1")).unwrap(),
            "#!/bin/sh\n# pm 보호 브랜치 pre-commit 훅 (pm 이 쓴 파일. 고치지 말 것)\nexec '/p' --home '/h' hook git pre-commit --repo 'c-1'\n"
        );
        let home_hook = hook_file_bytes(HookFile::HomePrePush, "/p", "/h", "무시");
        assert_eq!(
            String::from_utf8(home_hook.clone()).unwrap(),
            "#!/bin/sh\n# pm pre-push gate (pm 이 쓴 파일. 고치지 말 것)\nexec '/p' --home '/h' hook git home-pre-push\n"
        );
        assert!(!home_hook.contains(&b'\r'));
        assert_eq!(sh_single_quote("a'b"), "'a'\\''b'");
        assert_eq!(sh_single_quote(""), "''");
        // 서명.
        assert!(is_home_hook(&home_hook));
        assert!(is_home_hook(b"\xff\xfe pm pre-push gate \xff"));
        assert!(!is_home_hook(b"#!/bin/sh\necho pm pre-push\n"));
        assert!(!is_home_hook(b""));
        // ref 줄.
        assert_eq!(parse_push_refs(b"").unwrap(), Vec::new());
        assert_eq!(parse_push_refs(b"\n").unwrap(), Vec::new());
        let refs = parse_push_refs(b"refs/heads/a 111 refs/heads/main 000\nrefs/tags/v1 222 refs/tags/v1 000\n").unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0], PushRef { local_sha: b"111", remote_ref: b"refs/heads/main" });
        assert_eq!(pushed_branch(refs[0].remote_ref), Some(&b"main"[..]));
        assert_eq!(pushed_branch(refs[1].remote_ref), None);
        for broken in [&b"a b c\n"[..], b"a b c d e\n", b"a  b c\n", b"a b c d\n\nx y z w\n", b"one\n"] {
            assert!(parse_push_refs(broken).is_err(), "{:?}", String::from_utf8_lossy(broken));
        }
        assert_eq!(parse_push_refs(b"a b c\n").unwrap_err(), b"a b c".to_vec());
        // 표식 표 5-1.
        assert_eq!(parse_must_fix_marker(None), MustFixMarker::Unreadable);
        assert_eq!(parse_must_fix_marker(Some(b"clear\n")), MustFixMarker::Clear);
        assert_eq!(parse_must_fix_marker(Some(b"blocked\n")), MustFixMarker::Blocked);
        for unreadable in [&b"clear"[..], b"", b"clear\nclear\n", b"clear\n\n", b"clear\nx"] {
            assert_eq!(parse_must_fix_marker(Some(unreadable)), MustFixMarker::Unreadable, "{unreadable:?}");
        }
        assert_eq!(parse_must_fix_marker(Some(b"maybe\n")), MustFixMarker::Malformed(b"maybe".to_vec()));
        assert_eq!(parse_must_fix_marker(Some(b"clear\r\n")), MustFixMarker::Malformed(b"clear\r".to_vec()));
        assert_eq!(parse_must_fix_marker(Some(b"\n")), MustFixMarker::Malformed(Vec::new()));
        assert!(refuse_marker_malformed("main", b"\xffx")[0].contains("('\u{fffd}x')"));
        // 우회 사유.
        assert_eq!(bypass_reason("긴급\n수정\t건").as_deref(), Some("긴급 수정 건"));
        assert_eq!(bypass_reason("a\r\nb").as_deref(), Some("a  b"));
        for empty in ["", " ", " \t", "\n\r\t", "\u{b}\u{c}"] {
            assert_eq!(bypass_reason(empty), None, "{empty:?}");
        }
        assert_eq!(bypass_reason("\u{3000}").as_deref(), Some("\u{3000}"));
        // 기록 줄과 시각.
        assert_eq!(zulu_time("2026-12-15T01:02:03+00:00"), "2026-12-15T01:02:03Z");
        assert_eq!(
            bypass_audit_line("2026-12-15T01:02:03Z", "code", "main", "abc", Dirty::True, "긴급 수정 건"),
            "2026-12-15T01:02:03Z\trepo=code\tbranch=main\tsha=abc\tdirty=true\treason=긴급 수정 건\n"
        );
        assert_eq!([Dirty::True, Dirty::False, Dirty::Unknown].map(Dirty::as_str), ["true", "false", "unknown"]);
        // release 슬롯 경로.
        let work = PathBuf::from("/h/work");
        assert!(is_release_slot(&work, &work.join("code_3"), "code"));
        assert!(is_release_slot(&work, &work.join("code_12"), "code"));
        assert!(is_release_slot(&work, &work.join("my_code_1"), "my_code"));
        for (candidate, repo) in [
            (work.join("code"), "code"),
            (work.join("code_"), "code"),
            (work.join("code_x"), "code"),
            (work.join("code_\u{b2}"), "code"),
            (work.join("other_1"), "code"),
            (work.join("sub").join("code_1"), "code"),
            (PathBuf::from("/elsewhere/code_1"), "code"),
        ] {
            assert!(!is_release_slot(&work, &candidate, repo), "{}", candidate.display());
        }
        // 글 몇 개의 바이트.
        assert_eq!(refuse_protected_push("main")[0], "[pm 보호 가드] 보호 브랜치 'main' 로의 push 거부.");
        assert_eq!(refuse_head_pin(None, "abc")[2], "  checkout HEAD=미해소 · push=abc");
        assert_eq!(refuse_env_list(128), "[pm 보호 가드] git 저장소 지시 변수 목록을 얻지 못해 거부(git rev-parse --local-env-vars rc=128).");
        assert_eq!(refuse_protected_commit("main").len(), 8);
        assert_eq!(refuse_branchless_commit().len(), 4);
        assert_eq!(hook_status_lines(HookStatusLine::Absent, "/f", "code", "/pm-bootstrap").len(), 2);
        assert_eq!(hook_status_lines(HookStatusLine::Current, "/f", "code", "/pm-bootstrap"), ["  훅: /f → ✓ 일치 (훅 파일·hooksPath 등록)"]);
    }
}
