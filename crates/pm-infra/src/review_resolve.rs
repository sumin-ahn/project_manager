//! 남은 리뷰 지적의 기계 확인 기입과 완료 판정 다시 보기. 티켓 하나씩이고 `pm board review resolve` 와 종결이 부른다.
//!
//! 차례가 계약이다: (1) 확인 입력 점검 (2) 기계 확인·PM 소유 확인 행 만들기 (3) 명세 PM 영역에 확인 절 기입 (4) 명세를 다시 읽어
//! 완료 판정의 남은 리뷰 지적이 풀렸는지 본다. 판정 입력은 리뷰 라운드 파일과 명세 PM 영역뿐이다. 줄은 `ctx.out` 에 바로 쓴다.

use crate::ctx::Ctx;
use crate::fs::read_text_keep_newlines;
use crate::paths::{display, tickets_dir};
use crate::review_command::{run_pm_review_confirmations, ConfirmationsError};
use crate::review_evidence::{append_pm_review_confirmation, ReviewEvidenceError};
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::find_ticket_exact;
use pm_core::exit::EngineError;
use pm_core::review::{ReviewError, INTERNAL_REVIEW_ROLE, PM_REVIEW_CONFIRMATION_RESOLVED};
use pm_core::review_contract::render_pm_review_confirmation_section;
use pm_core::review_state::{
    pm_review_verify_template, review_completion_problem, review_engine_error, review_resolution_input_problem,
    VerifyTemplate,
};
use pm_core::round_rules::Round;
use std::path::Path;

/// 티켓 하나의 실패. 리뷰 거절(`[code]` 를 단 줄), 위임 거절(글만), 엔진 오류.
#[derive(Debug)]
pub enum Failure {
    Review(ReviewError),
    Refused(String),
    Engine(EngineError),
}

impl From<EngineError> for Failure {
    fn from(error: EngineError) -> Self {
        Failure::Engine(error)
    }
}

/// 깊이 초과(R4-02 D8)는 엔진 오류, 그 밖은 리뷰 거절.
impl From<ReviewError> for Failure {
    fn from(error: ReviewError) -> Self {
        if error.json_too_deep { Failure::Engine(review_engine_error(error)) } else { Failure::Review(error) }
    }
}

impl From<ConfirmationsError> for Failure {
    fn from(error: ConfirmationsError) -> Self {
        match error {
            ConfirmationsError::Review(error) => error.into(),
            ConfirmationsError::Refused(text) => Failure::Refused(text),
            ConfirmationsError::Engine(error) => Failure::Engine(error),
        }
    }
}

impl From<ReviewEvidenceError> for Failure {
    fn from(error: ReviewEvidenceError) -> Self {
        match error {
            ReviewEvidenceError::Review(error) => error.into(),
            ReviewEvidenceError::Refused(error) => Failure::Refused(error.message().to_string()),
            ReviewEvidenceError::Engine(error) => Failure::Engine(error),
        }
    }
}

/// `_ticket_spec_and_rounds(home, ticket)` — 명세 원문과 라운드. 라운드 규약 위반(`RoundsError`, Python `RuntimeError`)과 라운드
/// 파일 읽기 실패는 엔진 오류다.
fn spec_and_rounds(ctx: &Ctx, ticket: &str) -> Result<(String, Vec<Round>), Failure> {
    let Some((_, path)) = find_ticket_exact(&ctx.home, ticket)? else {
        return Err(Failure::Refused(format!("ticket not found: {ticket}")));
    };
    let spec = read_text_keep_newlines(&path).map_err(|error| Failure::Refused(format!("티켓 명세 읽기 실패: {}: {error}", display(&path))))?;
    let rounds = match load_rounds(&tickets_dir(&ctx.home), ticket) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Err(EngineError::new("RoundsError", error.0).into()),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    Ok((spec, rounds))
}

fn unresolved_list(ids: &[&str]) -> String {
    if ids.is_empty() { String::new() } else { format!(": {}", ids.join(", ")) }
}

/// 명령으로 확인할 것. 확인할 것이 없으면 None 이고, 확인할 수 없으면 거절이다.
pub fn to_confirm(spec: &str, rounds: &[Round]) -> Result<Option<VerifyTemplate>, Failure> {
    // 거두어진 리뷰의 빈 양식은 없는 것과 같다.
    let rounds: &[Round] = &rounds.iter().filter(|round| !(round.pending && round.role == INTERNAL_REVIEW_ROLE)).cloned().collect::<Vec<_>>();
    if let Some(problem) = review_resolution_input_problem(spec, rounds)? {
        return Err(Failure::Refused(format!("리뷰 확인 입력 preflight 실패: {problem}")));
    }
    if review_completion_problem(spec, rounds)?.is_none() {
        return Ok(None);
    }
    Ok(Some(pm_review_verify_template(spec, rounds, None)?))
}

/// `Ok(true)` 는 성공 줄을 쓸 것, `Ok(false)` 는 무대상(무대상 줄만, Python 과 같음).
fn resolve_steps(ctx: &Ctx, ticket: &str, tree: &Path) -> Result<bool, Failure> {
    let (spec, rounds) = spec_and_rounds(ctx, ticket)?;
    let Some(template) = to_confirm(&spec, &rounds)? else {
        ctx.out.line(&format!("{ticket}: 처분할 남은 리뷰 지적 없음 — 무대상"));
        return Ok(false);
    };
    let rows = run_pm_review_confirmations(ctx, &template, tree)?;
    if rows.is_empty() {
        ctx.out.line(&format!("{ticket}: 기계 확인 대상 0건 — 실행 없이 완료 판정으로 넘어갑니다"));
    } else {
        append_pm_review_confirmation(ctx, ticket, &render_pm_review_confirmation_section(&rows), &rounds)?;
        let unresolved: Vec<&str> = rows.iter().filter(|(_, row)| row.status != PM_REVIEW_CONFIRMATION_RESOLVED).map(|(_, row)| row.id.as_str()).collect();
        let pm_owned = template.pm_owned_rows.len();
        let shown_tree = display(tree);
        if pm_owned > 0 {
            ctx.out.line(&format!(
                "{ticket}: 기계 확인 {}건 + PM-owned terminal 확인 {pm_owned}건 기입 (미해소 {}{}) · 실행 트리={shown_tree}",
                rows.len() - pm_owned,
                unresolved.len(),
                unresolved_list(&unresolved)
            ));
        } else {
            ctx.out.line(&format!("{ticket}: 기계 확인 {}건 기입 (미해소 {}{}) · 실행 트리={shown_tree}", rows.len(), unresolved.len(), unresolved_list(&unresolved)));
        }
    }
    let (spec, rounds) = spec_and_rounds(ctx, ticket)?;
    if let Some(problem) = review_completion_problem(&spec, &rounds)? {
        return Err(Failure::Refused(format!("확인 기입 뒤에도 남은 리뷰 지적이 완료 판정을 막습니다: {problem}")));
    }
    Ok(true)
}

/// 티켓 하나: 입력 확인 → 확인 명령 → 확인 절 기입 → 명세를 다시 읽어 완료 판정. `Ok(true)` 성공(무대상 포함, 무대상은 성공 줄 없음), `Ok(false)` 이 티켓
/// 실패(오류 줄을 이미 씀), `Err` 는 엔진 오류. `ctx.home` 은 소유 PM 홈이다.
pub fn resolve_ticket(ctx: &Ctx, ticket: &str, tree: &Path) -> Result<bool, EngineError> {
    match resolve_steps(ctx, ticket, tree) {
        Ok(false) => Ok(true),
        Ok(true) => {
            let owner = ctx.home.local_dir.parent().and_then(Path::parent).unwrap_or(&ctx.home.root);
            ctx.out.line(&format!("{ticket}: 남은 리뷰 지적 확인 완료 — 완료 판정의 남은 리뷰 지적 없음 · PM 홈={}", display(owner)));
            Ok(true)
        }
        Err(Failure::Review(error)) => {
            ctx.out.err_line(&format!("오류: 남은 리뷰 지적 확인 실패[{}]: {ticket}: {}", error.code.as_str(), error.message));
            Ok(false)
        }
        Err(Failure::Refused(text)) => {
            ctx.out.err_line(&format!("오류: 남은 리뷰 지적 확인 실패: {ticket}: {text}"));
            Ok(false)
        }
        Err(Failure::Engine(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, start_home, PlainDir};
    use crate::out::{Encoding, Out, Sink};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[allow(dead_code)]
    mod review_fixture {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/review_fixture.rs"));
    }

    #[derive(Clone, Default)]
    struct Memory(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Memory {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    const FRONT: &str = "---\nid: T-0001\ntitle: t\nstatus: open\n---\n# T-0001\n";

    /// 임시 홈(board git 없음)에 명세와 라운드 파일을 두고 `resolve_ticket` 를 부른다. (결과, 표준 출력, 표준 오류, 명세 글).
    fn resolve(pm_area: &str, rounds: &[Round]) -> (Result<bool, EngineError>, String, String, String) {
        let dir = PlainDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        let board = root.join(".project_manager/board");
        std::fs::create_dir_all(board.join("tickets/open")).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let spec = board.join("tickets/open/T-0001-t.md");
        std::fs::write(&spec, format!("{FRONT}\n{pm_area}")).unwrap();
        let folder = board.join("tickets/rounds/T-0001");
        std::fs::create_dir_all(&folder).unwrap();
        for item in rounds {
            std::fs::write(folder.join(&item.file_name), &item.text).unwrap();
        }
        let env = hermetic_env(&root);
        start_home(&env, &root);
        let git = crate::git::RealGit::new(&env).unwrap();
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&stdout), sink(&stderr));
        let ctx = Ctx { home: crate::paths::home_at(&root, None, Some(&board)).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let result = resolve_ticket(&ctx, "T-0001", &root);
        out.flush();
        let text = |memory: &Memory| String::from_utf8(memory.0.borrow().clone()).unwrap().replace(&display(&root), "<H>");
        (result, text(&stdout), text(&stderr), std::fs::read_to_string(&spec).unwrap())
    }

    /// 기계 확인을 돌려 기입하고 명세를 다시 읽어 완료 판정을 연다(성공 줄·기계 확인 줄의 글은 Python 과 같음).
    #[test]
    fn machine_confirmation_is_written_then_completion_is_rechecked() {
        let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
        let (result, out, err, written) = resolve(&spec, &rounds);
        assert!(result.unwrap(), "{err}");
        assert_eq!(out, "T-0001: 기계 확인 1건 기입 (미해소 0) · 실행 트리=<H>\nT-0001: 남은 리뷰 지적 확인 완료 — 완료 판정의 남은 리뷰 지적 없음 · PM 홈=<H>\n");
        assert!(written.contains("## PM 기계 확인 (developer round 2)"), "{written}");
    }

    /// 기대값이 맞지 않으면 미해소로 기입하고, 다시 읽은 완료 판정이 막아 이 티켓은 실패다.
    #[test]
    fn unresolved_row_is_written_and_completion_blocks() {
        let (spec, rounds) = review_fixture::accepted_ticket("git --version", "no-such-text");
        let (result, out, err, written) = resolve(&spec, &rounds);
        assert!(!result.unwrap());
        assert_eq!(out, "T-0001: 기계 확인 1건 기입 (미해소 1: F-001) · 실행 트리=<H>\n");
        assert!(err.starts_with("오류: 남은 리뷰 지적 확인 실패: T-0001: 확인 기입 뒤에도 남은 리뷰 지적이 완료 판정을 막습니다: "), "{err}");
        assert!(written.contains("\"status\":\"unresolved\""), "{written}");
    }

    /// 뒤에 낸 리뷰가 새 지적을 냈고 PM 이 모두 물리친 1.x 의 티켓. 앞 지적은 기계 확인이든 리뷰의 확인이든 하나가 있으면 끝난다. 둘 다 없고 되는 확인 명령이
    /// 있으면 돌려 적는다.
    #[test]
    fn one_confirmation_is_enough_when_the_new_findings_are_rejected() {
        let (spec, mut rounds) = review_fixture::accepted_ticket("git --version", "git version");
        let machine = resolve(&spec, &rounds).3.split_once("# T-0001\n").unwrap().1.to_string();
        let silent = review_fixture::reviewer_round_text(&[review_fixture::finding("F-002")]);
        let resolved = silent.replace("\"confirmations\":[]", r#""confirmations":[{"id":"F-001","status":"resolved","evidence":"봤다"}]"#);
        assert_ne!(silent, resolved);
        let rejected = review_fixture::disposition_block(3, vec![review_fixture::decision("F-002", "rejected", None)]);
        for (name, area, text, ran) in [("기계 확인", &machine, &silent, false), ("리뷰의 확인", &spec, &resolved, false), ("둘 다", &machine, &resolved, false), ("없음", &spec, &silent, true)] {
            rounds.truncate(2);
            rounds.push(review_fixture::round(3, "code-reviewer", text.clone()));
            let (result, out, err, written) = resolve(&format!("{area}\n{rejected}"), &rounds);
            assert!(result.unwrap(), "{name}: {err}");
            assert_eq!((out.contains("기계 확인 1건 기입 (미해소 0)"), written.matches("## PM 기계 확인").count()), (ran, usize::from(ran || area == &machine)), "{name}: {out}");
        }
    }

    /// 거두어진 리뷰의 빈 양식은 확인을 막지 않고, 리뷰 라운드가 없는 `pm-direct` 티켓에는 확인할 것이 없다. 다른 티켓의 리뷰가 없으면 그대로 거절한다.
    #[test]
    fn a_blank_review_and_a_direct_ticket_do_not_stop_the_confirmation() {
        let (area, mut rounds) = review_fixture::accepted_ticket("git --version", "git version");
        rounds.push(Round { pending: true, ..review_fixture::round(3, "code-reviewer", "## 리뷰\n".into()) });
        assert_eq!(to_confirm(&format!("{FRONT}\n{area}"), &rounds).unwrap().unwrap().machine_rows.len(), 1);
        let direct = FRONT.replace("title: t\n", "title: t\ntier: pm-direct\n");
        assert!(to_confirm(&direct, &[]).unwrap().is_none());
        assert!(matches!(to_confirm(FRONT, &[]), Err(Failure::Refused(_))));
    }

    /// must-fix 0 이면 명령을 돌리지 않고 무대상, PM 소유 행만 있으면 실행 없이 기입, 입력 점검 실패는 명령 앞에서 거절.
    #[test]
    fn no_target_pm_owned_and_review_refusals() {
        let clean = vec![review_fixture::round(1, "code-reviewer", review_fixture::reviewer_round_text(&[]))];
        let (result, out, _, written) = resolve("", &clean);
        assert!(result.unwrap());
        assert_eq!(out, "T-0001: 처분할 남은 리뷰 지적 없음 — 무대상\n");
        assert!(!written.contains("PM 기계 확인"));
        let (spec, rounds) = review_fixture::partially_confirmed_pm_owned_ticket();
        let (result, out, err, _) = resolve(&spec, &rounds);
        assert!(result.unwrap(), "{err}");
        assert!(out.starts_with("T-0001: 기계 확인 0건 + PM-owned terminal 확인 1건 기입 (미해소 0) · 실행 트리=<H>\n"), "{out}");
        let (spec, rounds) = review_fixture::accepted_ticket("git --version && true", "x");
        let (result, _, err, _) = resolve(&spec, &rounds);
        assert!(!result.unwrap());
        assert!(err.starts_with("오류: 남은 리뷰 지적 확인 실패: T-0001: 리뷰 확인 입력 preflight 실패: "), "{err}");
        let (result, _, err, _) = resolve(&review_fixture::accepted_ticket("x", "y").0, &[]);
        assert!(!result.unwrap());
        assert!(err.starts_with("오류: 남은 리뷰 지적 확인 실패"), "{err}");
    }
}
