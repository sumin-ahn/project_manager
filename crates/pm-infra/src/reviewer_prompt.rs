//! 추가 리뷰어 프롬프트 조립 (Python `app/reviewer_prompt.py` 와 `round_store._load_review_context`): 검토 맥락, 출력 형식, 구조화 블록
//! 요구, 티켓 본문, 검토 중점, 리뷰 입력 좌표와 읽기 명령. 티켓 라운드 읽기와 빈 양식 developer 라운드 경고.
//!
//! 글 차례와 바이트는 Python 그대로다. Python 과 다른 곳: 검토 맥락 파일이 있는데 읽지 못하면 기본 머리로 바꾸지 않고 엔진 오류다(D7).

use crate::fs::FsError;
use crate::out::Out;
use crate::paths::{display, resolve_lenient, tickets_dir, TargetRepoResolutionError};
use pm_core::home::Home;
use crate::stores::{load_rounds, RoundsLoadError};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::reviewer_budget::{versioned_block_requirement, AUTHORITATIVE_TICKET_CONTEXT, DEFAULT_CONTEXT_HEADER, OUTPUT_FORMAT_BLOCK};
use pm_core::reviewer_prompt::spawn_empty_form_developer_round_warning;
use pm_core::round_form::{uncollected_developer_round, REVIEW_SUBJECT_ROLE};
use pm_core::round_rules::{latest_round_of_role, round_filename, Round, RoundsError};
use pm_core::shell_render::render_shell_command;
use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use pm_pycompat::pyjson::dumps_str;
use std::path::Path;

/// 인스턴스 검토 맥락 파일(`.project_manager/` 바로 아래, `.gitignore` 등재 대상).
pub const REVIEW_CONTEXT_FILE: &str = "review_context.local.md";
/// 빈 양식 경고에서 실리는 산출 라운드가 없을 때의 글.
const NO_LATEST_ROUND: &str = "없음";
/// 리뷰 입력 확인 절의 안내 글.
const READ_INSTRUCTIONS: &str = "다음 명령으로 대상 트리의 diff를 직접 읽고 변경 파일과 필요한 주변 코드를 검토한다. 출력이 길면 명령의 pathspec 범위 안에서 \
     파일별로 나누어 읽는다. 명령 실패나 트리 불일치는 변경 없음으로 처리하지 않고 판정 불가 사유로 보고한다. 코드와 git 상태를 수정하지 \
     않는다. `--no-index` 명령의 rc=1은 차이가 있음을 뜻한다.\n\n";

fn rounds_error(error: RoundsError) -> EngineError {
    EngineError::new("RoundsError", error.0)
}

/// `_load_review_context(home)` — `<.project_manager>/review_context.local.md` 가 있으면 그 글(앞뒤 공백을 걷고 줄바꿈 하나)에 티켓 결정
/// 권위 규약을 빠짐없이 붙이고, 없으면 기본 머리다. 있는데 읽지 못하면 엔진 오류다(D7).
pub fn load_review_context(home: &Home) -> Result<String, EngineError> {
    let pm_dir = home.local_dir.parent().unwrap_or(&home.local_dir);
    let context_path = pm_dir.join(REVIEW_CONTEXT_FILE);
    if !crate::board_git::path_exists(&context_path)? {
        return Ok(DEFAULT_CONTEXT_HEADER.to_string());
    }
    let mut context = format!("{}\n", py_strip(&crate::fs::read_text(&context_path).map_err(EngineError::from)?));
    if !context.contains(AUTHORITATIVE_TICKET_CONTEXT) {
        context.push('\n');
        context.push_str(AUTHORITATIVE_TICKET_CONTEXT);
        context.push('\n');
    }
    Ok(context)
}

/// 프롬프트 재료.
pub struct PromptInput<'a> {
    pub ticket_body: Option<&'a str>,
    pub adr_refs: &'a [String],
    pub review_ticket: Option<&'a str>,
    pub tree: &'a Path,
    pub base: &'a str,
    pub target: &'a str,
    pub changed_paths: &'a [String],
    pub read_commands: &'a [Vec<String>],
    pub ticket_id: Option<&'a str>,
    pub next_finding_id: Option<&'a str>,
    pub confirmation_ids: Option<&'a [String]>,
    /// 묶음의 티켓 N — (표시 이름, 본문). 비면 `ticket_body` 하나.
    pub ticket_bodies: &'a [(Option<String>, String)],
    pub focus: Option<&'a str>,
    pub versioned_block: bool,
}

/// `build_prompt(home, …)` — 검토 맥락과 리뷰 입력 좌표로 표준 프롬프트를 만든다. `os` 는 읽기 명령 렌더에만 쓴다.
pub fn build_prompt(home: &Home, input: &PromptInput, os: Os) -> Result<String, EngineError> {
    let mut parts: Vec<String> = vec![format!("{}\n\n", py_rstrip(&load_review_context(home)?)), OUTPUT_FORMAT_BLOCK.to_string()];
    if input.versioned_block {
        parts.push(
            versioned_block_requirement(input.next_finding_id, input.confirmation_ids)
                .map_err(|error| EngineError::new("ReviewError", error.to_string()))?,
        );
    }
    if !input.adr_refs.is_empty() {
        parts.push(format!("관련 ADR: {}\n\n", input.adr_refs.join(", ")));
    }
    if let Some(review_ticket) = input.review_ticket.filter(|value| !value.is_empty()) {
        parts.push(format!("리뷰 집계 티켓: {review_ticket}\n\n"));
    }
    let mut bodies: Vec<(Option<String>, String)> = input.ticket_bodies.to_vec();
    if bodies.is_empty() {
        if let Some(body) = input.ticket_body {
            let label = input.ticket_id.filter(|value| !value.is_empty()).or(input.review_ticket);
            bodies.push((label.map(str::to_string), body.to_string()));
        }
    }
    for (label, body) in &bodies {
        let ticket_label = label.as_deref().filter(|value| !value.is_empty()).map(|value| format!(" ({value})")).unwrap_or_default();
        parts.push(format!("### 검토 대상 티켓 본문{ticket_label}\n"));
        parts.push(body.clone());
        if !body.ends_with('\n') {
            parts.push("\n".to_string());
        }
        parts.push("\n".to_string());
    }
    if let Some(focus) = input.focus.map(py_strip).filter(|value| !value.is_empty()) {
        parts.push("### PM 검토 중점\n".to_string());
        parts.push(format!("{focus}\n\n"));
    }
    let tree = if input.tree.is_absolute() { input.tree.to_path_buf() } else { std::path::absolute(input.tree).map_err(|error| FsError::io(error, input.tree))? };
    let changed = format!("[{}]", input.changed_paths.iter().map(|path| dumps_str(path)).collect::<Vec<_>>().join(", "));
    parts.push("### 리뷰 입력 좌표\n".to_string());
    parts.push(format!("- 리뷰 대상 트리: {} ({})\n", display(&resolve_lenient(&tree)?), input.target));
    parts.push(format!("- 기준: {}\n", input.base));
    parts.push(format!("- 변경 파일 {}건: {changed}\n\n", input.changed_paths.len()));
    parts.push("### 리뷰 입력 확인\n".to_string());
    parts.push(READ_INSTRUCTIONS.to_string());
    for argv in input.read_commands {
        let tokens: Vec<&str> = argv.iter().map(String::as_str).collect();
        parts.push(format!("```sh\n{}\n```\n", render_shell_command(os, &tokens)));
    }
    Ok(parts.concat())
}

/// `_load_ticket_rounds_for(home, ticket_id, ticket_text=)` — 티켓 라운드를 순번 순으로 읽는다(없으면 빈 목록). 라운드 폴더 규약 위반은
/// 대상 저장소 거절과 같은 꼴로 돌려준다. `ticket_text` 는 Python 처럼 쓰지 않는다(R4-11 이 같은 서명으로 부른다).
pub fn load_ticket_rounds_for(home: &Home, ticket_id: &str, _ticket_text: &str) -> Result<Result<Vec<Round>, TargetRepoResolutionError>, EngineError> {
    match load_rounds(&tickets_dir(home), ticket_id) {
        Ok(rounds) => Ok(Ok(rounds)),
        Err(RoundsLoadError::Rounds(error)) => {
            Ok(Err(TargetRepoResolutionError(format!("티켓 라운드 사이드카가 손상돼 리뷰 입력을 조립할 수 없습니다: {error}"))))
        }
        Err(RoundsLoadError::Engine(error)) => Err(error),
    }
}

/// `_warn_empty_form_developer_round(rounds, ticket=)` — 산출 없는 developer 라운드 위에서 스폰되면 경고 한 줄(거부 아님). 판정은 준비면과
/// 같은 `uncollected_developer_round` 다.
pub fn warn_empty_form_developer_round(rounds: &[Round], ticket: &str, out: &Out) -> Result<(), EngineError> {
    let Some(stale) = uncollected_developer_round(rounds) else { return Ok(()) };
    let name = round_filename(stale.ordinal, &stale.role).map_err(rounds_error)?;
    let latest = match latest_round_of_role(rounds, REVIEW_SUBJECT_ROLE) {
        Some(latest) => round_filename(latest.ordinal, &latest.role).map_err(rounds_error)?,
        None => NO_LATEST_ROUND.to_string(),
    };
    out.err_line(&spawn_empty_form_developer_round_warning(ticket, &name, &latest));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::Fixture;
    use crate::paths::home_at;

    fn coords<'a>(tree: &'a Path, paths: &'a [String], commands: &'a [Vec<String>]) -> PromptInput<'a> {
        PromptInput {
            ticket_body: None,
            adr_refs: &[],
            review_ticket: None,
            tree,
            base: "HEAD",
            target: "INDEX/WORKTREE",
            changed_paths: paths,
            read_commands: commands,
            ticket_id: None,
            next_finding_id: None,
            confirmation_ids: None,
            ticket_bodies: &[],
            focus: None,
            versioned_block: false,
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// Python `test_build_prompt_requires_coordinates_and_rejects_diff`(바꿔 옮김: 글 단언만, 인자 형 단언은 Rust 형이 맡음).
    #[test]
    fn build_prompt_places_adr_review_ticket_and_body() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let paths = strings(&["x.py"]);
        let commands = vec![strings(&["git", "-C", &display(root), "diff", "--"])];
        let adrs = strings(&["ADR-1"]);
        let input = PromptInput { ticket_body: Some("BODY"), adr_refs: &adrs, review_ticket: Some("T-1"), ..coords(root, &paths, &commands) };
        let prompt = build_prompt(&fixture.home, &input, Os::Other).unwrap();
        for part in ["관련 ADR: ADR-1", "리뷰 집계 티켓: T-1", "### 검토 대상 티켓 본문 (T-1)\nBODY"] {
            assert!(prompt.contains(part), "{part}");
        }
    }

    /// Python `test_build_prompt_ticket_body_header_order_snapshot` — 표지 글의 차례.
    #[test]
    fn build_prompt_ticket_body_header_order_snapshot() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let paths = strings(&["x.py"]);
        let commands = vec![strings(&["git", "-C", &display(root), "diff", "--"])];
        let adrs = strings(&["ADR-0088"]);
        let input = PromptInput {
            ticket_body: Some("## 결정\n확정 설계\n"),
            ticket_id: Some("T-0695"),
            adr_refs: &adrs,
            review_ticket: Some("T-0695"),
            ..coords(root, &paths, &commands)
        };
        let prompt = build_prompt(&fixture.home, &input, Os::Other).unwrap();
        let landmarks = ["관련 ADR: ADR-0088", "리뷰 집계 티켓: T-0695", "### 검토 대상 티켓 본문 (T-0695)", "## 결정\n확정 설계", "### 리뷰 입력 좌표"];
        let positions: Vec<usize> = landmarks.iter().map(|item| prompt.find(item).unwrap_or_else(|| panic!("{item}"))).collect();
        let mut sorted = positions.clone();
        sorted.sort();
        assert_eq!(positions, sorted);
    }

    /// 프롬프트 전체 바이트(측정 A 꼴) — 맥락, 출력 형식, 묶음 본문 둘, 중점, 좌표, 읽기 명령(POSIX 따옴표).
    #[test]
    fn build_prompt_full_bytes() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let paths = strings(&["한글 경로.py", "b.py"]);
        let commands = vec![strings(&["git", "-C", "/w/repo", "--no-pager", "diff", "--", "한글 경로.py"])];
        let bodies = vec![(Some("T-1".to_string()), "본문 하나".to_string()), (None, "본문 둘\n".to_string())];
        let input = PromptInput { ticket_bodies: &bodies, focus: Some("  중점  "), ..coords(root, &paths, &commands) };
        let prompt = build_prompt(&fixture.home, &input, Os::Other).unwrap();
        let expected = format!(
            "{}\n\n{OUTPUT_FORMAT_BLOCK}### 검토 대상 티켓 본문 (T-1)\n본문 하나\n\n### 검토 대상 티켓 본문\n본문 둘\n\n### PM 검토 중점\n중점\n\n### 리뷰 입력 좌표\n- 리뷰 대상 트리: {} (INDEX/WORKTREE)\n- 기준: HEAD\n- 변경 파일 2건: [\"한글 경로.py\", \"b.py\"]\n\n### 리뷰 입력 확인\n{READ_INSTRUCTIONS}```sh\ngit -C /w/repo --no-pager diff -- '한글 경로.py'\n```\n",
            py_rstrip(DEFAULT_CONTEXT_HEADER),
            display(&resolve_lenient(root).unwrap())
        );
        assert_eq!(prompt, expected);
        let versioned = build_prompt(&fixture.home, &PromptInput { versioned_block: true, next_finding_id: Some("R-001"), ..coords(root, &paths, &commands) }, Os::Other).unwrap();
        assert!(versioned.contains(&versioned_block_requirement::<String>(Some("R-001"), None).unwrap()));
    }

    /// Python `test_review_context_always_declares_ticket_decisions_authoritative` — 덮어쓴 맥락에도 권위 규약이 붙는다. 자리는 소유 PM 홈의
    /// `.project_manager/` 다(Python `test_ignore_rule_targets_the_additional_reviewer_overlay_constant` 바꿔 옮김: 읽는 자리는 실제 파일로).
    #[test]
    fn review_context_always_declares_ticket_decisions_authoritative() {
        let fixture = Fixture::new();
        let phrase = "티켓 §결정·§설계·PM 판정 블록은 **권위 있는 확정 사항**";
        assert!(DEFAULT_CONTEXT_HEADER.contains(phrase));
        let code = fixture.dir.path().join("code");
        let owner = fixture.dir.path().join("owner");
        std::fs::create_dir_all(&code).unwrap();
        let home = home_at(&code, Some(&owner), None).unwrap();
        assert_eq!(load_review_context(&home).unwrap(), DEFAULT_CONTEXT_HEADER, "파일이 없으면 기본 머리");
        std::fs::create_dir_all(owner.join(".project_manager")).unwrap();
        std::fs::write(owner.join(".project_manager").join(REVIEW_CONTEXT_FILE), "\r\n# 프로젝트 전용 맥락\r\n\r\n").unwrap();
        let loaded = load_review_context(&home).unwrap();
        assert_eq!(loaded, format!("# 프로젝트 전용 맥락\n\n{AUTHORITATIVE_TICKET_CONTEXT}\n"));
        for part in [phrase, "design-proposal", "must-fix 로 내지 마라"] {
            assert!(loaded.contains(part), "{part}");
        }
        std::fs::write(owner.join(".project_manager").join(REVIEW_CONTEXT_FILE), format!("머리\n{AUTHORITATIVE_TICKET_CONTEXT}\n")).unwrap();
        assert_eq!(load_review_context(&home).unwrap().matches(AUTHORITATIVE_TICKET_CONTEXT).count(), 1);
    }

    /// D7: 맥락 파일이 있는데 읽지 못하면(UTF-8 아님, 폴더) 기본 머리 대신 엔진 오류다.
    #[test]
    fn unreadable_review_context_is_an_engine_error() {
        let fixture = Fixture::new();
        let path = fixture.root().join(".project_manager").join(REVIEW_CONTEXT_FILE);
        std::fs::write(&path, b"\xff\xfe").unwrap();
        let error = load_review_context(&fixture.home).unwrap_err();
        assert_eq!(error.kind, "UnicodeDecodeError");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        // 폴더를 파일로 열면 Unix 는 EISDIR, Windows 는 접근 거부(Python 도 `PermissionError`)다.
        let directory_kind = if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" };
        assert_eq!(load_review_context(&fixture.home).unwrap_err().kind, directory_kind);
    }

    /// 라운드 읽기 — 없으면 빈 목록, 규약 위반(이름 문법 밖 항목)은 대상 저장소 거절 꼴.
    #[test]
    fn ticket_rounds_load_and_sidecar_damage() {
        let fixture = Fixture::new();
        let tickets = tickets_dir(&fixture.home);
        std::fs::create_dir_all(&tickets).unwrap();
        assert!(load_ticket_rounds_for(&fixture.home, "T-0001", "").unwrap().unwrap().is_empty());
        let rounds = tickets.join("rounds").join("T-0002");
        std::fs::create_dir_all(&rounds).unwrap();
        std::fs::write(rounds.join("notes.txt"), "이름 문법 밖\n").unwrap();
        let refusal = load_ticket_rounds_for(&fixture.home, "T-0002", "").unwrap().unwrap_err();
        assert!(refusal.0.starts_with("티켓 라운드 사이드카가 손상돼 리뷰 입력을 조립할 수 없습니다: "), "{}", refusal.0);
    }

    fn round(ordinal: u64, role: &str, pending: bool) -> Round {
        Round { ordinal, role: role.to_string(), file_name: round_filename(ordinal, role).unwrap(), text: String::new(), pending }
    }

    const WARNING_MARK: &str = "산출 없는 developer 라운드 위에서 스폰됩니다";

    fn warned(rounds: &[Round]) -> String {
        let fixture = Fixture::new();
        warn_empty_form_developer_round(rounds, "T-7821", &fixture.out).unwrap();
        fixture.stderr()
    }

    /// R4-08 이 넘긴 `test_spawn_face_shape_a0_no_developer_round_is_silent` — developer 라운드가 없으면 무음.
    #[test]
    fn spawn_face_shape_a0_no_developer_round_is_silent() {
        assert_eq!(warned(&[round(1, "architect", false)]), "");
    }

    /// `test_spawn_face_shape_a1_seed_only_developer_round_warns` — 빈 양식뿐이면 경고 + 이름 + 실리는 산출 "없음".
    #[test]
    fn spawn_face_shape_a1_seed_only_developer_round_warns() {
        let text = warned(&[round(1, "architect", false), round(2, "developer", true)]);
        assert!(text.contains(WARNING_MARK) && text.contains("02-developer.md"), "{text}");
        assert!(text.contains("이번 프롬프트에 실리는 developer 산출 라운드: 없음"), "{text}");
    }

    /// `test_spawn_face_shape_b_latest_seed_after_landed_names_the_prior_output` — 앞 산출의 이름을 말하고 "실리지 않습니다" 라고 단정하지 않는다.
    #[test]
    fn spawn_face_shape_b_latest_seed_after_landed_names_the_prior_output() {
        let text = warned(&[round(1, "architect", false), round(2, "developer", false), round(3, "code-reviewer", false), round(4, "developer", true)]);
        assert!(text.contains(WARNING_MARK) && text.contains("04-developer.md"), "{text}");
        assert!(text.contains("이번 프롬프트에 실리는 developer 산출 라운드: 02-developer.md"), "{text}");
        assert!(!text.contains("실리지 않습니다"));
    }

    /// `test_spawn_face_shape_c_latest_developer_round_is_output_is_silent`.
    #[test]
    fn spawn_face_shape_c_latest_developer_round_is_output_is_silent() {
        assert_eq!(warned(&[round(1, "architect", false), round(2, "developer", false)]), "");
    }

    /// `test_spawn_face_shape_d_non_developer_seed_role_is_silent`.
    #[test]
    fn spawn_face_shape_d_non_developer_seed_role_is_silent() {
        assert_eq!(warned(&[round(1, "architect", true)]), "");
    }

    /// `test_spawn_face_shape_e_paths_review_ticket_without_ticket_is_silent` — 티켓 본문을 조립하지 않는 경로는 라운드를 읽지 않아 경고 함수에
    /// 닿지 않는다. 빈 목록이면 무음.
    #[test]
    fn spawn_face_shape_e_paths_review_ticket_without_ticket_is_silent() {
        assert_eq!(warned(&[]), "");
    }

    /// `test_spawn_face_agrees_with_the_preparation_face_across_the_shape_table` — 같은 목록에서 준비면 판정과 경고 유무가 같고, `pending` 을
    /// 뒤집으면 함께 바뀐다.
    #[test]
    fn spawn_face_agrees_with_the_preparation_face_across_the_shape_table() {
        let shapes: Vec<Vec<Round>> = vec![
            vec![],
            vec![round(1, "developer", true)],
            vec![round(1, "developer", false), round(2, "code-reviewer", false), round(3, "developer", true)],
            vec![round(1, "developer", false)],
            vec![round(1, "architect", true)],
        ];
        for shape in shapes {
            let preparation = uncollected_developer_round(&shape).is_some();
            assert_eq!(warned(&shape).contains(WARNING_MARK), preparation, "{shape:?}");
            let flipped: Vec<Round> = shape.iter().map(|item| Round { pending: !item.pending, ..item.clone() }).collect();
            assert_eq!(warned(&flipped).contains(WARNING_MARK), uncollected_developer_round(&flipped).is_some());
        }
    }
}
