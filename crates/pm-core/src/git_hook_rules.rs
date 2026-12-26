//! git 훅의 순수 규칙과 글 (Python `infra/protected_hooks.py` 의 두 셸 본문 판정·글, `infra/pre_push_hook.py` 의 서명·설치
//! 생략 글, `app/update_adapters.py` 의 다시 설치 요약 글).
//!
//! 훅 파일 셋(보호 pre-push, 보호 pre-commit, PM 홈 pre-push)은 `pm` 을 절대 경로로 부르는 세 줄 sh 파일이다(사용자 결정 U4 B 가정).
//! 판정은 `pm hook git …` 가 한다. 셸 본문의 글은 셸 변수 자리만 값으로 바꾸고 바이트를 그대로 옮겼다.

/// PM 홈 pre-push 훅을 알아보는 서명 바이트(Python `_PM_HOOK_SIGNATURE`). 서명 없는 훅은 남의 훅이다.
pub const HOME_HOOK_SIGNATURE: &str = "pm pre-push gate";
/// 보호 브랜치·브랜치 없는 HEAD commit 허용 변수(값이 정확히 `1` 일 때만 켜진다).
pub const ALLOW_PROTECTED_COMMIT: &str = "PM_ALLOW_PROTECTED_COMMIT";
/// release 의 라이브 시험 우회 변수.
pub const SKIP_LIVE_TEST: &str = "PM_SKIP_LIVE_TEST";
/// 켜짐 값(셸 `[ "$X" = "1" ]`).
pub const SWITCH_ON: &str = "1";
/// git 이 push 하는 브랜치 ref 의 접두.
const BRANCH_REF_PREFIX: &[u8] = b"refs/heads/";
/// 거절 글에 적는 커밋의 길이.
const SHOWN_COMMIT: usize = 8;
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

// ── 글 (5.1절) ───────────────────────────────────────────────────────────

fn lines(text: &[&str]) -> Vec<String> {
    text.iter().map(|line| line.to_string()).collect()
}

/// 보호 브랜치의 손 push. 브랜치를 지우는 push 의 커밋은 0 뿐이다.
pub fn refuse_protected_push(repo: &str, branch: &str, commit: &str) -> Vec<String> {
    if commit.chars().all(|digit| digit == '0') {
        return vec![format!("[pm] 보호 브랜치 `{branch}` 은 push 로 지우지 않는다.")];
    }
    let short: String = commit.chars().take(SHOWN_COMMIT).collect();
    vec![
        format!("[pm] 보호 브랜치 `{branch}` 에는 손으로 push 하지 않는다. 사용자의 확인을 받아 올린다:"),
        format!("  pm release push {branch} --repo {repo} --commit {short}"),
    ]
}

/// D1 — 보호 브랜치 commit.
pub fn refuse_protected_commit(branch: &str) -> Vec<String> {
    vec![
        format!("[pm 보호 가드] 보호 브랜치 '{branch}' 에서의 commit 거부."),
        "  PM 은 보호 브랜치에 자율 commit/push 하지 않는다 — 작업 브랜치로 옮겨 커밋하라:".to_string(),
        "    pm config task branch <task> <슬롯> <브랜치> --from <부모-브랜치>      # 새로 파거나".to_string(),
        "    pm worktree switch <슬롯> <브랜치>    # 이미 있으면 그리로".to_string(),
        format!("  릴리즈도 같다 — 릴리즈 커밋은 release 브랜치에서 하고 '{branch}' 은 그 커밋을 빨리 감기로 받는다"),
        "  (빨리 감기와 merge 는 이 훅이 안 보므로 escape 불요).".to_string(),
        "  사용자가 자기 터미널에서 직접 커밋할 때:".to_string(),
        "    PM_ALLOW_PROTECTED_COMMIT=1 git commit ...".to_string(),
    ]
}

/// D2 — 브랜치 없는 HEAD commit.
pub fn refuse_branchless_commit() -> Vec<String> {
    lines(&[
        "[pm 보호 가드] 브랜치 없는 HEAD 에서의 commit 거부 — 이 커밋은 어느 브랜치에도 남지 않는다.",
        "  새 작업 브랜치: pm config task branch <task> <슬롯> <브랜치> --from <부모-브랜치>",
        "  기존 브랜치로: pm worktree switch <슬롯> <브랜치>",
        "  사용자가 자기 터미널에서 직접 커밋할 때: PM_ALLOW_PROTECTED_COMMIT=1 git commit ...",
    ])
}

/// E1 — git 저장소 지시 변수 목록 조회 실패(새 글).
pub fn refuse_env_list(rc: i32) -> String {
    format!("[pm 보호 가드] git 저장소 지시 변수 목록을 얻지 못해 거부(git rev-parse --local-env-vars rc={rc}).")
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
         회귀·lint 검사가 돌지 않습니다. 검사를 쓰려면 그 파일을 다른 곳으로 옮긴 뒤 pm config init 을 다시 실행하십시오."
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
            format!("    → 설치:  pm config repo add {repo}  (멱등·bare 존재 전제)"),
        ],
        HookStatusLine::Different => vec![
            format!("  훅: {folder} → ⚠ 훅 파일이 지금 pm 이 쓸 내용과 다르다"),
            format!("    → 일치시키려면:  pm config repo add {repo}   (또는 `{bootstrap_entry}` 이 세션 시작에 자동으로 일치시킴)"),
        ],
        HookStatusLine::Unwired => vec![
            format!(
                "  훅: {folder} → ⚠ 훅 미등록, bare `core.hooksPath` 가 이 폴더를 가리키지 않아 pre-push·pre-commit 훅이 실행되지 \
                 않는다(보호 꺼짐)"
            ),
            format!("    → 다시 등록:  pm config repo add {repo}   (멱등·hooksPath 재설정)"),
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
        "→ 보호 훅 대상 아님(bare `.repos/<repo>.git` 부재): {} — 미러를 만들면(`pm config repo add <repo>`) 훅이 걸린다.",
        no_bare.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 훅 파일 바이트·따옴표, 서명, ref 줄, 글.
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
        // 글 몇 개의 바이트.
        assert_eq!(
            refuse_protected_push("shop", "main", "0123456789abcdef"),
            [
                "[pm] 보호 브랜치 `main` 에는 손으로 push 하지 않는다. 사용자의 확인을 받아 올린다:",
                "  pm release push main --repo shop --commit 01234567",
            ]
        );
        assert_eq!(refuse_protected_push("shop", "main", "0000000000"), ["[pm] 보호 브랜치 `main` 은 push 로 지우지 않는다."]);
        assert_eq!(refuse_env_list(128), "[pm 보호 가드] git 저장소 지시 변수 목록을 얻지 못해 거부(git rev-parse --local-env-vars rc=128).");
        assert_eq!(refuse_protected_commit("main").len(), 8);
        assert_eq!(refuse_branchless_commit().len(), 4);
        assert_eq!(hook_status_lines(HookStatusLine::Absent, "/f", "code", "/pm-bootstrap").len(), 2);
        assert_eq!(hook_status_lines(HookStatusLine::Current, "/f", "code", "/pm-bootstrap"), ["  훅: /f → ✓ 일치 (훅 파일·hooksPath 등록)"]);
    }
}
