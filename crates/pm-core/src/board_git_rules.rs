//! board git 동기의 순수 규칙 (Python `domain/board_git_rules.py`, `infra/board_git.py` 의 판정·글 부분,
//! `app/board_claim._claim_block_message`, `app/board_sync._warn_board_git_local_commit_failed` 의 글,
//! `infra/git.git_parse_porcelain_z`). 파일·프로세스를 건드리지 않는다.

use crate::gitattributes_rules::{
    areas_union_declared, attribute_fields, gitattributes_pattern_matches, AREAS_UNION_DRIVER, BOARD_AREAS_ATTR_TARGETS,
};
use crate::round_rules::round_filename;
use crate::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};

/// 엔진이 board git 에 배포하는 루트 파일. 순서는 pathspec·복구 안내의 나열 순서다.
pub const ROOT_FILES: [&str; 2] = [".gitattributes", ".gitignore"];
/// 어떤 쓰기도 커밋하지 않는 board git 구역(미충전 draft).
pub const SCOPE_EXCLUDE: [&str; 1] = ["tickets/.drafts/"];
/// 남은 차단 진단에 나열할 더러운 파일 표본 상한.
pub const DIRTY_SAMPLE_MAX: usize = 5;
/// 진단에 인용할 git 출력 길이 상한(글자 수).
pub const DETAIL_MAX: usize = 200;
/// local commit 실패 안내의 상태 표본 상한.
const LOCAL_COMMIT_SAMPLE_MAX: usize = 5;
/// 엔진이 board 에 넣는 텍스트 파일 확장자.
const BOARD_TEXT_ATTR_EXTENSIONS: [&str; 4] = ["md", "json", "txt", "jsonl"];
/// `text` 를 켜는 표기(`text`·`text=auto`).
const GITATTRIBUTES_TEXT_ENABLED: [&str; 2] = ["set", "auto"];
/// `.gitignore` 의 draft 무시 패턴.
const DRAFT_IGNORE_PATTERN: &str = "tickets/.drafts/";
/// draft 무시로 인정하는 정규화 표기(앵커드면 첫 표기만).
const DRAFT_IGNORE_FORMS: [&str; 2] = ["tickets/.drafts", ".drafts"];
/// board git 안내에 적는 board 경로.
const BOARD_GIT_DIR_TEXT: &str = ".project_manager/board";

/// `_BOARD_GITATTRIBUTES_BLOCK`.
pub fn gitattributes_block() -> String {
    let mut block = String::from(
        "# areas.md = 멀티-PM prefix 레지스트리 — 동시 등록(행 append)이 merge 에서 충돌하지 않도록\n\
         # git 내장 union merge 드라이버로 양쪽 행을 모두 보존한다.\n\
         # board 는 별도 git 이라 superproject 루트의 같은 선언이 닿지 않는다 — 여기가 그 배포처다.\n",
    );
    block.push_str(&format!("areas.md merge={AREAS_UNION_DRIVER}\n"));
    block.push_str(
        "# Windows checkout에서도 엔진-소유 텍스트의 논리 개행을 LF로 유지한다(라운드 돌려받기 bytes·\n\
         # 재작성 byte 판정). 엔진의 표기 보존이 근본이고 이 선언은 그 위의 방어층이다.\n",
    );
    for extension in BOARD_TEXT_ATTR_EXTENSIONS {
        block.push_str(&format!("*.{extension} text eol=lf\n"));
    }
    block
}

/// `_BOARD_GITIGNORE_BLOCK`.
pub const GITIGNORE_BLOCK: &str = "# tickets/.drafts/ = 미충전 draft 티켓 — 설계상 board-git 미커밋(promote 가 open/ 으로 옮긴다).\n\
# 선언하지 않으면 draft 가 untracked 로 남아 dirty-tree 관측이 매번 남은 미커밋 변경으로 오탐한다.\n\
tickets/.drafts/\n";

/// 루트 파일 이름의 보강 블록.
pub fn root_file_block(name: &str) -> Option<String> {
    match name {
        ".gitattributes" => Some(gitattributes_block()),
        ".gitignore" => Some(GITIGNORE_BLOCK.to_string()),
        _ => None,
    }
}

// ── .gitattributes 텍스트 LF 선언 ─────────────────────────────────────────

/// `_board_text_attr_targets` — 상태 경로 × 확장자, board 루트 직계, 라운드 파일 자리.
pub fn board_text_attr_targets(rounds_dirname: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for status in STATUS_DIRS.iter().copied().chain([".drafts"]) {
        for extension in BOARD_TEXT_ATTR_EXTENSIONS {
            targets.push(format!("tickets/{status}/T-0000-ticket.{extension}"));
        }
    }
    for extension in BOARD_TEXT_ATTR_EXTENSIONS {
        targets.push(format!("board-root-file.{extension}"));
    }
    let round = round_filename(1, "developer").expect("고정 순번·역할의 라운드 파일 이름");
    targets.push(format!("tickets/{rounds_dirname}/T-0/{round}"));
    targets
}

/// `_gitattributes_text_eol_attrs` — 대상에 걸린 마지막 `text`·`eol` 값.
pub fn gitattributes_text_eol_attrs(text: &str, targets: &[&str]) -> (Option<String>, Option<String>) {
    let (mut text_attr, mut eol_attr): (Option<String>, Option<String>) = (None, None);
    for raw in py_splitlines(text, false) {
        let Some(fields) = attribute_fields(raw) else { continue };
        let pattern = fields[0];
        if pattern.starts_with('!') {
            text_attr = None;
            eol_attr = None;
            continue;
        }
        if !gitattributes_pattern_matches(pattern, targets) {
            continue;
        }
        for attr in &fields[1..] {
            if *attr == "text" {
                text_attr = Some("set".into());
            } else if matches!(*attr, "-text" | "!text") {
                text_attr = Some(String::new());
            } else if let Some(value) = attr.strip_prefix("text=") {
                text_attr = Some(value.into());
            } else if let Some(value) = attr.strip_prefix("eol=") {
                eol_attr = Some(value.into());
            } else if matches!(*attr, "-eol" | "!eol") {
                eol_attr = Some(String::new());
            }
        }
    }
    (text_attr, eol_attr)
}

/// `_target_lf_declared`.
fn target_lf_declared(text: &str, target: &str) -> bool {
    let (text_attr, eol_attr) = gitattributes_text_eol_attrs(text, &[target]);
    text_attr.is_some_and(|value| GITATTRIBUTES_TEXT_ENABLED.contains(&value.as_str())) && eol_attr.as_deref() == Some("lf")
}

/// `_board_gitattributes_declared` — areas union 과 모든 대상의 텍스트 LF 가 함께 선언됐는가.
pub fn board_gitattributes_declared(text: &str, text_targets: &[String]) -> bool {
    areas_union_declared(text, &BOARD_AREAS_ATTR_TARGETS)
        && text_targets.iter().all(|target| target_lf_declared(text, target))
}

// ── .gitignore draft 무시 선언 ─────────────────────────────────────────────

/// `_gitignore_pattern_targets_drafts` — 한 줄이 draft 폴더를 가리키는가(부정 줄 포함).
pub fn gitignore_pattern_targets_drafts(pattern: &str) -> bool {
    let mut pat = py_strip(pattern);
    if let Some(rest) = pat.strip_prefix('!') {
        pat = py_strip(rest);
    }
    let anchored = pat.starts_with('/');
    if anchored {
        pat = &pat[1..];
    }
    pat = pat.trim_end_matches('/');
    if let Some(rest) = pat.strip_prefix("**/") {
        pat = rest;
    }
    let forms: &[&str] = if anchored { &DRAFT_IGNORE_FORMS[..1] } else { &DRAFT_IGNORE_FORMS };
    debug_assert_eq!(DRAFT_IGNORE_FORMS[0], DRAFT_IGNORE_PATTERN.trim_end_matches('/'));
    forms.contains(&pat)
}

/// `_drafts_ignore_declared`.
pub fn drafts_ignore_declared(text: &str) -> bool {
    py_splitlines(text, false).into_iter().any(|raw| {
        let line = py_strip(raw);
        !line.is_empty() && !line.starts_with('#') && gitignore_pattern_targets_drafts(line)
    })
}

// ── 루트 파일 상태 ─────────────────────────────────────────────────────────

/// `_BoardGitRootFileState` — 있음과 정규 파일 바이트(정규 파일이 아니면 None).
#[derive(Clone, Debug, PartialEq)]
pub struct RootFileState {
    pub existed: bool,
    pub contents: Option<Vec<u8>>,
}

/// `_board_git_expected_backfill_state` — 원본에 엔진 블록 하나를 덧붙인 정확한 상태.
pub fn expected_backfill_state(name: &str, before: &RootFileState) -> Option<RootFileState> {
    if before.existed && before.contents.is_none() {
        return None;
    }
    let original = before.contents.clone().unwrap_or_default();
    let separator: &[u8] = if original.is_empty() {
        b""
    } else if original.ends_with(b"\n") {
        b"\n"
    } else {
        b"\n\n"
    };
    let block = root_file_block(name)?;
    Some(RootFileState { existed: true, contents: Some([original.as_slice(), separator, block.as_bytes()].concat()) })
}

// ── git 출력 해석 ─────────────────────────────────────────────────────────

/// `git_parse_porcelain_z` — `status --porcelain -z` 를 `(XY, 경로)` 로. rename·copy 는 원본 토큰을 건너뛴다.
pub fn parse_porcelain_z(out: &str) -> Vec<(String, String)> {
    let tokens: Vec<&str> = out.split('\0').collect();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let entry = tokens[index];
        index += 1;
        let chars: Vec<char> = entry.chars().collect();
        if chars.len() < 4 {
            continue;
        }
        let code: String = chars[..2].iter().collect();
        let path: String = chars[3..].iter().collect();
        if matches!(chars[0], 'R' | 'C') {
            index += 1;
        }
        if !path.is_empty() {
            entries.push((code, path));
        }
    }
    entries
}

/// `_board_git_dirty_entries` 의 해석 — `status --porcelain` 줄을 `(코드, 경로)` 로.
pub fn parse_dirty_entries(status_out: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for line in py_splitlines(status_out, false) {
        let chars: Vec<char> = line.chars().collect();
        if chars.len() < 4 {
            continue;
        }
        let code: String = chars[..2].iter().collect();
        let rest: String = chars[3..].iter().collect();
        let mut path = py_strip(&rest);
        if let Some((_, after)) = path.split_once(" -> ") {
            path = after;
        }
        let path = py_strip(path).trim_matches('"');
        if !path.is_empty() {
            entries.push((code, path.to_string()));
        }
    }
    entries
}

/// `_dirty_has_tracked` — 미추적(`??`) 밖의 변경이 있는가.
pub fn dirty_has_tracked(entries: &[(String, String)]) -> bool {
    entries.iter().any(|(code, _)| code != "??")
}

/// `_board_git_dirty_hint` — 더러운 파일 표본·총계·경로 범위 커밋 안내.
pub fn dirty_hint(entries: &[(String, String)]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let sample: Vec<&str> = entries.iter().take(DIRTY_SAMPLE_MAX).map(|(_, path)| path.as_str()).collect();
    let listed = sample.iter().map(|path| format!("'{path}'")).collect::<Vec<_>>().join(" ");
    let more = if entries.len() > sample.len() { format!(" (외 {}건)", entries.len() - sample.len()) } else { String::new() };
    let untracked: Vec<&str> = entries.iter().filter(|(code, _)| code == "??").map(|(_, path)| path.as_str()).collect();
    let untracked_note = if untracked.is_empty() {
        String::new()
    } else {
        let shown: Vec<&str> = untracked.iter().take(DIRTY_SAMPLE_MAX).copied().collect();
        format!(
            " 미추적 {}건({})은 커밋하거나 board 밖으로 옮겨라 — 원격에서 같은 경로가 들어오면 git 이 덮어쓰기를 거부한다.",
            untracked.len(),
            shown.join(", ")
        )
    };
    format!(
        "미커밋 {}건: {}{more}. **자기 변경만** 골라 커밋하라 — `git -C {BOARD_GIT_DIR_TEXT} add -- {listed} && git -C {BOARD_GIT_DIR_TEXT} commit`. (`add -A` 로 쓸어담지 마라 — 남의 미완성 편집까지 커밋된다.){untracked_note}",
        entries.len(),
        sample.join(", ")
    )
}

/// `ls-tree -z` 한 항목(앞뒤 공백은 뗀다)이 `tickets/<상태>/<ID>[-…].md` 면 그 상태 폴더.
/// Python 정규식 `^tickets/(상태들)/<ID>(-.*)?\.md$` 와 같은 판정을 글 비교로 한다(`.` 은 줄바꿈과 맞지 않는다).
pub fn ticket_status_in_tree(entry: &str, ticket_id: &str) -> Option<&'static str> {
    let rest = py_strip(entry).strip_prefix("tickets/")?;
    let (status, name) = rest.split_once('/')?;
    let status = STATUS_DIRS.iter().copied().find(|known| *known == status)?;
    let tail = name.strip_prefix(ticket_id)?;
    if tail == ".md" {
        return Some(status);
    }
    let middle = tail.strip_prefix('-')?.strip_suffix(".md")?;
    (!middle.contains('\n')).then_some(status)
}

// ── claim 차단 사유와 안내 ─────────────────────────────────────────────────

/// claim 을 막는 사유 (`_CLAIM_BLOCK_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimBlock {
    Rebase,
    Detached,
    NoUpstream,
    Offline,
    RaceLost,
    Dirty,
    Integration,
    NoHead,
}

impl ClaimBlock {
    /// Python 사유 코드 글.
    pub fn code(self) -> &'static str {
        match self {
            ClaimBlock::Rebase => "rebase",
            ClaimBlock::Detached => "detached",
            ClaimBlock::NoUpstream => "no-upstream",
            ClaimBlock::Offline => "offline",
            ClaimBlock::RaceLost => "race-lost",
            ClaimBlock::Dirty => "dirty",
            ClaimBlock::Integration => "integration",
            ClaimBlock::NoHead => "no-anchor",
        }
    }

    /// `_BOARD_GIT_BLOCK_LABELS.get(block, block)` — 이름표 넷 밖은 사유 코드 글.
    pub fn label(self) -> &'static str {
        match self {
            ClaimBlock::Rebase => "rebase 진행 중·충돌 미해소",
            ClaimBlock::Dirty => "미커밋 파일이 통합을 막음",
            ClaimBlock::Offline => "원격 도달 불가",
            ClaimBlock::Integration => "원인 미상·네트워크는 정상",
            other => other.code(),
        }
    }

    /// 사유 코드 글에서.
    pub fn from_code(code: &str) -> Option<ClaimBlock> {
        [
            ClaimBlock::Rebase,
            ClaimBlock::Detached,
            ClaimBlock::NoUpstream,
            ClaimBlock::Offline,
            ClaimBlock::RaceLost,
            ClaimBlock::Dirty,
            ClaimBlock::Integration,
            ClaimBlock::NoHead,
        ]
        .into_iter()
        .find(|block| block.code() == code)
    }
}

/// 막힌 claim 과 안내 재료(`_ClaimPrefetch` 의 차단 갈래). behind 의 Python 기본값은 0 이다.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaimBlocked {
    pub block: ClaimBlock,
    pub behind: Option<i64>,
    pub dirty: Vec<(String, String)>,
    pub detail: String,
}

impl ClaimBlocked {
    /// 재료 없는 차단(Python 기본값 behind 0).
    pub fn bare(block: ClaimBlock) -> ClaimBlocked {
        ClaimBlocked { block, behind: Some(0), dirty: Vec::new(), detail: String::new() }
    }
}

/// Python `f"{behind}"` — None 은 `None`.
fn py_optional_int(value: Option<i64>) -> String {
    value.map_or_else(|| "None".to_string(), |n| n.to_string())
}

/// `_claim_block_message` — 차단 사유 하나에 안내 하나.
pub fn claim_block_message(ticket_id: &str, blocked: &ClaimBlocked) -> String {
    let behind = py_optional_int(blocked.behind);
    let board = BOARD_GIT_DIR_TEXT;
    match blocked.block {
        ClaimBlock::Rebase => format!(
            "board submodule 이 rebase 진행 중(충돌 미해소) — {ticket_id} claim 불가. `git -C {board} rebase --abort` 로 되돌리거나, 충돌을 해소하고 `git -C {board} rebase --continue` 후 재시도 (offline 아님·네트워크 정상)."
        ),
        ClaimBlock::Detached => format!(
            "board submodule 이 detached HEAD 상태 — {ticket_id} claim 불가(되돌릴 기준 커밋 없음). `git -C {board} checkout <branch>`(예: main) 로 브랜치에 복귀 후 claim 재시도 (offline 아님·네트워크 정상). detached 에서 이미 쌓인 로컬 commit 이 있으면 복귀 후 `git -C {board} cherry-pick <sha>` 로 이식."
        ),
        ClaimBlock::NoUpstream => format!(
            "board submodule 에 추적 브랜치(upstream)가 없다 — {ticket_id} claim 불가. claim 은 원격 push 로 소유를 확정하므로 조율할 원격이 필요하다(offline 아님). `git -C {board} push -u origin <branch>` 로 upstream 을 설정하라."
        ),
        ClaimBlock::RaceLost => {
            let place = if blocked.detail.is_empty() { "claimed" } else { blocked.detail.as_str() };
            let gap = match blocked.behind {
                Some(n) => format!("원격보다 {n} 커밋 뒤처진 상태에서 조회됐다(list/show 의 freshness 와 같은 판정)"),
                None => "뒤처진 커밋 수는 판정불가다(rev-list 실패·list/show 의 freshness 와 같은 판정)".to_string(),
            };
            format!(
                "claim race lost on {ticket_id} — 원격 board 에서 이미 {place}/ 상태다(다른 세션이 먼저 잡았거나 이미 처리됨·로컬 변경 0). 로컬 사본이 stale 했다 — {gap}. `board.py list --all` 로 현황을 확인하라."
            )
        }
        ClaimBlock::Dirty => format!(
            "board 가 원격보다 {behind} 커밋 뒤졌는데 미커밋 파일이 통합(pull --rebase)을 막는다 — {ticket_id} claim 불가 (offline 아님·네트워크 정상: fetch 성공). {}",
            dirty_hint(&blocked.dirty)
        ),
        ClaimBlock::Integration => {
            let quoted = if blocked.detail.is_empty() { String::new() } else { format!(" (git: {})", blocked.detail) };
            format!(
                "board 가 원격보다 {behind} 커밋 뒤졌는데 통합(pull --rebase)이 실패했다 — {ticket_id} claim 불가. **네트워크는 정상**(fetch 성공)이고 미커밋 파일도 없다 — 원인 미상이므로 `git -C {board} pull --rebase` 를 직접 돌려 출력을 확인하라.{quoted}"
            )
        }
        ClaimBlock::NoHead => format!(
            "board git 의 HEAD 를 확인할 수 없다 — {ticket_id} claim 불가(되돌릴 기준 커밋 없이는 거짓 소유를 되돌릴 수 없다). `git -C {board} status` 로 board git 상태를 확인하라."
        ),
        ClaimBlock::Offline => {
            let hint = dirty_hint(&blocked.dirty);
            let ahead = match blocked.behind {
                Some(n) if n != 0 => format!(" (원격이 {n} 커밋 앞섬)"),
                _ => String::new(),
            };
            let hint = if hint.is_empty() { hint } else { format!(" {hint}") };
            format!("offline — board 도달 불가, {ticket_id} claim 불가{ahead}{hint}")
        }
    }
}

/// `_classify_pull_failure` 의 인용 줄 — 표준 오류의 마지막 빈 아닌 줄, 앞뒤 공백을 떼고 200글자.
pub fn pull_failure_detail(stderr: &str) -> String {
    py_splitlines(py_strip(stderr), false)
        .into_iter()
        .rev()
        .map(py_strip)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(DETAIL_MAX).collect())
        .unwrap_or_default()
}

/// 되돌린 뒤 받아 오기를 미커밋 변경 때문에 건너뛸 때의 경고.
pub fn stale_view_dirty_line(behind: i64) -> String {
    format!(
        "  ⚠ 로컬 board 뷰 stale — 원격이 {behind} 커밋 앞서지만 미커밋 변경이 있어 pull --rebase 를 생략했다(남의 작업을 치우지 않는다). 정리 후 `git -C {BOARD_GIT_DIR_TEXT} pull --rebase` 로 최신화하라."
    )
}

/// 되돌린 뒤 받아 오기가 실패했을 때의 경고.
pub fn stale_view_pull_failed_line(behind: i64, failure: &ClaimBlocked) -> String {
    let hint = dirty_hint(&failure.dirty);
    let detail =
        if !failure.detail.is_empty() && hint.is_empty() { format!(" (git: {})", failure.detail) } else { String::new() };
    let mut parts = vec![format!(
        "  ⚠ 로컬 board 뷰 stale — 원격이 {behind} 커밋 앞서는데 pull --rebase 가 실패했다({}){detail}.",
        failure.block.label()
    )];
    if !hint.is_empty() {
        parts.push(hint);
    }
    parts.push(format!("해소 후 `git -C {BOARD_GIT_DIR_TEXT} pull --rebase` 로 최신화하라."));
    parts.join(" ")
}

/// Python `shlex.quote`.
fn shlex_quote(text: &str) -> String {
    if text.is_empty() {
        return "''".into();
    }
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if text.chars().all(safe) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// `_warn_board_git_local_commit_failed` 의 네 줄.
pub fn local_commit_failed_lines(
    message: &str,
    entries: &[(String, String)],
    recovery_paths: &[String],
    detail: Option<&str>,
) -> Vec<String> {
    let shown = entries
        .iter()
        .take(LOCAL_COMMIT_SAMPLE_MAX)
        .map(|(code, path)| format!("{code} {path}"))
        .collect::<Vec<_>>()
        .join(", ");
    let more = if entries.len() > LOCAL_COMMIT_SAMPLE_MAX {
        format!(" (+{}건)", entries.len() - LOCAL_COMMIT_SAMPLE_MAX)
    } else {
        String::new()
    };
    let quoted_paths = recovery_paths.iter().map(|path| shlex_quote(path)).collect::<Vec<_>>().join(" ");
    let quoted_message = shlex_quote(message);
    let detail = detail.map_or_else(String::new, |text| format!(" ({text})"));
    vec![
        format!("  ⚠ board local commit 실패 — 이번 mutation 파일이 uncommitted 상태로 남았다. pull/push는 건너뛴다{detail}"),
        format!("    상태: {shown}{more}"),
        format!("    복구: `git -C {BOARD_GIT_DIR_TEXT} add -A -- {quoted_paths}`"),
        format!("          `git -C {BOARD_GIT_DIR_TEXT} commit -m {quoted_message} -- {quoted_paths}`"),
    ]
}

/// `_board_git_mutation_state_suffix`.
pub fn mutation_state_suffix(local_commit_ready: bool) -> &'static str {
    if local_commit_ready { "" } else { " (board-git 기록 보류: local-only/uncommitted)" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_status_in_tree_follows_python_pattern() {
        assert_eq!(ticket_status_in_tree("tickets/claimed/T-0001-x.md", "T-0001"), Some("claimed"));
        assert_eq!(ticket_status_in_tree(" tickets/open/T-0001.md\n", "T-0001"), Some("open"));
        assert_eq!(ticket_status_in_tree("tickets/open/T-00012.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/.drafts/T-0001.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/done/T-0001-a\nb.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/done/T-0001-.md", "T-0001"), Some("done"));
    }

    #[test]
    fn shlex_quote_follows_python() {
        assert_eq!(shlex_quote(""), "''");
        assert_eq!(shlex_quote("tickets/open/T-1.md"), "tickets/open/T-1.md");
        assert_eq!(shlex_quote("a b"), "'a b'");
        assert_eq!(shlex_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shlex_quote("~x"), "'~x'");
        assert_eq!(shlex_quote("한글"), "'한글'");
    }

    #[test]
    fn pull_failure_detail_takes_last_line_in_characters() {
        assert_eq!(pull_failure_detail("a\n  b  \n\n"), "b");
        assert_eq!(pull_failure_detail(&"가".repeat(300)).chars().count(), DETAIL_MAX);
        assert_eq!(pull_failure_detail(" \n \n"), "");
    }
}
