//! 라운드 파일 저장 (Python `infra/round_store.py` 의 순번 예약·다시 열기·원자 교체).
//!
//! 순번 예약과 다시 열기는 보드 잠금(`fs::board_lock`) 안에서 폴더를 훑고 판정한다. 부르는 쪽이 이미 보드 잠금을 쥐었으면
//! `_locked` 판을 쓴다(Python 의 `nullcontext()`). 교체(돌려받기)는 잠금이 없고 같은 폴더의 점 접두 임시 파일
//! `.<이름>.<pid>.<uuid>.tmp` 를 원자 교체한다. 폴더 훑기는 `stores::scan_round_files` 와 같은 함수다.

use crate::fs::{atomic_replace, board_lock, is_absent, FsError};
use crate::paths::display;
use crate::stores::{rounds_dir_for_ticket, scan_round_files, RoundsLoadError, ROUND_TEMPORARY_PREFIX};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::round_rules::{require_role, round_filename, RoundsError};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 라운드 파일 권한 — 보드 git 이 추적하는 일반 파일이다(umask 적용).
pub const ROUND_FILE_MODE: u32 = 0o644;
/// 교체 임시 파일 꼬리(점 접두와 함께 라운드 이름 문법 밖에 둔다).
pub const ROUND_TEMPORARY_SUFFIX: &str = ".tmp";

/// `_write_new_file` — 배타 생성(0644)으로 바이트 그대로 쓰고 sync 한다. 이미 있으면 `AlreadyExists` OS 오류다.
fn write_new_file(path: &Path, text: &str) -> Result<(), FsError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, ROUND_FILE_MODE);
    let mut file = options.open(path).map_err(|error| FsError::io(error, path))?;
    file.write_all(text.as_bytes()).map_err(|error| FsError::io(error, path))?;
    file.sync_all().map_err(|error| FsError::io(error, path))
}

/// 예약 순번 자리에 글을 배타 생성한다. 같은 이름이 이미 있으면(훑기가 낡았다) 덮지 않고 `RoundsError` 다.
fn create_reserved(path: &Path, content: &str) -> Result<Result<(), RoundsError>, EngineError> {
    match write_new_file(path, content) {
        Ok(()) => Ok(Ok(())),
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(Err(RoundsError(format!(
            "라운드 예약 충돌 — 이미 있는 파일: {} (같은 순번을 두 예약이 잡았다)",
            display(path)
        )))),
        Err(error) => Err(error.into()),
    }
}

/// 훑은 라운드 파일 (순번, 역할, 이름, 경로).
type ScannedRound = (u64, String, String, PathBuf);

/// 훑기 실패를 (규약 위반 값, 엔진 오류) 로 가른다.
fn scanned(directory: &Path) -> Result<Result<Vec<ScannedRound>, RoundsError>, EngineError> {
    match scan_round_files(directory) {
        Ok(found) => Ok(Ok(found)),
        Err(RoundsLoadError::Rounds(error)) => Ok(Err(error)),
        Err(RoundsLoadError::Engine(error)) => Err(error),
    }
}

/// 역할과 티켓 ID 를 확인하고 그 티켓의 라운드 폴더를 낸다.
fn checked_directory(tickets_dir: &Path, ticket_id: &str, role: &str) -> Result<PathBuf, RoundsError> {
    require_role(role)?;
    rounds_dir_for_ticket(ticket_id, tickets_dir)
}

/// `reserve_round(..., lock=board_lock(home))` — 보드 잠금 안에서 다음 순번을 정해 `NN-<role>.md` 를 `content` 로 배타 생성한다.
pub fn reserve_round(home: &Home, tickets_dir: &Path, ticket_id: &str, role: &str, content: &str) -> Result<Result<PathBuf, RoundsError>, PmError> {
    let directory = match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => directory,
        Err(error) => return Ok(Err(error)),
    };
    board_lock(home, || Ok(reserve_in(&directory, role, content)?))
}

/// `reserve_round(..., lock=nullcontext())` — 부르는 쪽이 보드 잠금을 쥔 채로 부른다.
pub fn reserve_round_locked(tickets_dir: &Path, ticket_id: &str, role: &str, content: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => reserve_in(&directory, role, content),
        Err(error) => Ok(Err(error)),
    }
}

/// 다음 순번의 라운드 파일 자리(파일은 만들지 않는다). 기록을 올리는 plan 안에서 부른다.
pub fn next_round_path(tickets_dir: &Path, ticket_id: &str, role: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => next_in(&directory, role),
        Err(error) => Ok(Err(error)),
    }
}

fn next_in(directory: &Path, role: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    let existing = match scanned(directory)? {
        Ok(existing) => existing,
        Err(error) => return Ok(Err(error)),
    };
    let ordinal = existing.iter().map(|item| item.0).max().map_or(1, |highest| highest.saturating_add(1));
    Ok(round_filename(ordinal, role).map(|name| directory.join(name)))
}

fn reserve_in(directory: &Path, role: &str, content: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    std::fs::create_dir_all(directory).map_err(|error| FsError::io(error, directory))?;
    let path = match next_in(directory, role)? {
        Ok(path) => path,
        Err(error) => return Ok(Err(error)),
    };
    Ok(create_reserved(&path, content)?.map(|()| path))
}

/// `reopen_round(..., lock=board_lock(home))` — 이미 예약된 그 순번을 다시 열어 경로만 돌려준다(순번도 파일도 만들지 않는다).
pub fn reopen_round(home: &Home, tickets_dir: &Path, ticket_id: &str, role: &str, ordinal: u64) -> Result<Result<PathBuf, RoundsError>, PmError> {
    let directory = match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => directory,
        Err(error) => return Ok(Err(error)),
    };
    board_lock(home, || Ok(reopen_in(&directory, ticket_id, role, ordinal)?))
}

/// `reopen_round(..., lock=nullcontext())` — 부르는 쪽이 보드 잠금을 쥔 채로 부른다.
pub fn reopen_round_locked(tickets_dir: &Path, ticket_id: &str, role: &str, ordinal: u64) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => reopen_in(&directory, ticket_id, role, ordinal),
        Err(error) => Ok(Err(error)),
    }
}

/// 잠금 안 몫 — 그 순번이 하나이고 역할이 같을 때만 그 경로다. 없음·둘 이상·다른 역할은 `RoundsError`.
fn reopen_in(directory: &Path, ticket_id: &str, role: &str, ordinal: u64) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    let existing = match scanned(directory)? {
        Ok(existing) => existing,
        Err(error) => return Ok(Err(error)),
    };
    let matched: Vec<&ScannedRound> = existing.iter().filter(|item| item.0 == ordinal).collect();
    match matched.as_slice() {
        [] => {
            let reserved: Vec<&str> = existing.iter().map(|item| item.2.as_str()).collect();
            let reserved = if reserved.is_empty() { "없음".to_string() } else { reserved.join(", ") };
            Ok(Err(RoundsError(format!("재개방할 라운드가 없다: {ticket_id} ordinal={ordinal} (예약된 라운드: {reserved})"))))
        }
        [(_, found_role, _, path)] if found_role == role => Ok(Ok(path.clone())),
        [(_, found_role, _, _)] => Ok(Err(RoundsError(format!(
            "재개방 대상의 역할이 다르다: {ticket_id} ordinal={ordinal} role={found_role} · 요청={role} (한 순번은 한 역할이다)"
        )))),
        several => {
            let mut roles: Vec<&str> = several.iter().map(|item| item.1.as_str()).collect();
            roles.sort();
            Ok(Err(RoundsError(format!("재개방 대상이 모호하다 — 순번 중복: {ticket_id} ordinal={ordinal} ({})", roles.join(", ")))))
        }
    }
}

/// `_temporary_round_path` — 같은 폴더(원자 교체 요건)의 `.<이름>.<pid>.<uuid4 16진>.tmp`(점 접두라 라운드 훑기 밖).
pub fn temporary_round_path(target: &Path) -> Result<PathBuf, EngineError> {
    let name = target
        .file_name()
        .ok_or_else(|| EngineError::new("값 오류", format!("라운드 파일 이름이 없는 경로: {}", display(target))))?;
    let mut temporary = std::ffi::OsString::from(ROUND_TEMPORARY_PREFIX);
    temporary.push(name);
    temporary.push(format!(".{}.{}{ROUND_TEMPORARY_SUFFIX}", std::process::id(), crate::random::uuid4_hex()?));
    Ok(target.with_file_name(temporary))
}

/// `replace_round` — 같은 폴더 임시 파일을 거쳐 원자 교체한다(바이트·줄 끝 그대로, 결과 권한 0644). 잠금은 없다. 실패하면 임시
/// 파일을 지우고, 지우기도 실패하면 그 사실을 원인 줄로 싣는다.
pub fn replace_round(path: &Path, text: &str) -> Result<(), EngineError> {
    let target = std::path::absolute(path).map_err(|error| EngineError::from(FsError::io(error, path)))?;
    let temporary = temporary_round_path(&target)?;
    let outcome = write_new_file(&temporary, text).and_then(|()| atomic_replace(&temporary, &target));
    match outcome {
        Ok(()) => Ok(()),
        Err(error) => Err(match std::fs::remove_file(&temporary) {
            Ok(()) => error,
            Err(cleanup) if is_absent(&cleanup) => error,
            Err(cleanup) => FsError::TempLeft { error: Box::new(error), temp: display(&temporary), cleanup: Box::new(FsError::io(cleanup, &temporary)) },
        }
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::{load_rounds, verify_rounds};
    use crate::tempdir::TempDir;
    use pm_core::round_rules::{latest_round_of_role, parse_round_filename, previous_round_of_role, PROBLEM_GAP, PROBLEM_PENDING};

    const TICKET_TEXT: &str = "---\nid: T-XXXX\ndesign: done\n---\n# T-XXXX — 라운드 공용 함수 테스트\n\n## 목표\n라운드 사이드카를 검증한다.\n\n## 설계\n- **경계 실측**: 기계 테스트 픽스처\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 픽스처 1건\n- **테스트 전략**: 정상·실패 경로\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 동작 검증\n";
    const SEED_DATE: &str = "2026-01-02";

    struct Board {
        _dir: TempDir,
        home: Home,
        tickets: PathBuf,
    }

    fn board() -> Board {
        let dir = TempDir::new();
        let root = dir.path().to_path_buf();
        let home = Home {
            root: root.clone(),
            board_root: root.join("board"),
            local_dir: root.join(".project_manager").join(".local"),
            local_conf: root.join(".project_manager").join("local.conf"),
        };
        let tickets = root.join("board").join("tickets");
        Board { _dir: dir, home, tickets }
    }

    fn seed(role: &str) -> String {
        pm_core::round_form::render_round_form(role, TICKET_TEXT, SEED_DATE, None, &[], None).ok().unwrap().text
    }

    fn reserve(board: &Board, role: &str, content: Option<&str>) -> Result<PathBuf, RoundsError> {
        let content = content.map_or_else(|| seed(role), str::to_string);
        reserve_round(&board.home, &board.tickets, "T-0001", role, &content).map_err(|_| "엔진 오류").unwrap()
    }

    fn reopen(board: &Board, role: &str, ordinal: u64) -> Result<PathBuf, RoundsError> {
        reopen_round(&board.home, &board.tickets, "T-0001", role, ordinal).map_err(|_| "엔진 오류").unwrap()
    }

    fn folder(board: &Board) -> PathBuf {
        board.tickets.join("rounds").join("T-0001")
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn loaded(board: &Board) -> Vec<pm_core::round_rules::Round> {
        load_rounds(&board.tickets, "T-0001").map_err(|_| "읽기 실패").unwrap()
    }

    fn problem_codes(board: &Board) -> Vec<String> {
        verify_rounds(&board.tickets, "T-0001").map_err(|_| "판정 실패").unwrap().into_iter().map(|problem| problem.code.to_string()).collect()
    }

    fn architect_output(marker: &str) -> String {
        let payload = format!(r#"{{"version":1,"tests":[{{"id":"AT-001","target":"tests/test_ticket_rounds.py","command":"python3 -m pytest tests/test_ticket_rounds.py -q","expected":"passed","negative":"{marker} 없이 통과하면 계약이 헐겁다"}}]}}"#);
        format!(
            "## 설계 (architect · 2026-01-03)\n\n## 경계 실측\n- {marker}\n\n## 불변식\n- 한 단계 = 한 순번\n\n## 표면 상한\n- 재개방 1건\n\n## 테스트 전략\n- 정상·실패\n\n```{}\n{payload}\n```\n\n검토 판정: 설계 통과\n",
            pm_core::review::ARCHITECT_TEST_BLOCK
        )
    }

    fn reviewer_output(finding: &str) -> String {
        let block = format!(r#"{{"version": 2, "findings": [{{"id": "{finding}", "class": "implementation-defect", "severity": "must-fix", "authority": "설계 §경계", "evidence": "probe rc=1", "recommendation": "{finding} 수정", "design_change": false}}], "confirmations": []}}"#);
        format!("## 리뷰 (code-reviewer · 2026-01-03)\n\n## must-fix\n- {finding}\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n```pm-review-v1\n{block}\n```\n")
    }

    #[test]
    fn reserve_round_creates_the_directory_and_numbers_from_one() {
        let b = board();
        let path = reserve(&b, "architect", None).unwrap();
        assert_eq!(path, folder(&b).join("01-architect.md"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), seed("architect"));
        // 잠금 판은 이미 쥔 보드 잠금 안에서 같은 일을 한다.
        let second = board_lock(&b.home, || Ok(reserve_round_locked(&b.tickets, "T-0001", "developer", "x")?)).unwrap().unwrap();
        assert_eq!(second.file_name().unwrap(), "02-developer.md");
    }

    #[test]
    fn reserve_round_numbers_across_roles_in_ticket_wide_order() {
        let b = board();
        let paths: Vec<String> = ["architect", "developer", "code-reviewer"]
            .iter()
            .map(|role| reserve(&b, role, None).unwrap().file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(paths, ["01-architect.md", "02-developer.md", "03-code-reviewer.md"]);
    }

    /// 글은 바이트 그대로(CRLF·비 ASCII). 측정 `round.reserve`: 권한 0644, 폴더 0755(umask 022 기준).
    #[test]
    fn reserve_round_writes_the_given_content_verbatim() {
        let b = board();
        let body = "## 추가 리뷰 (additional-reviewer · 2026-01-02)\n\n실제 회신 본문\n";
        let path = reserve(&b, "additional-reviewer", Some(body)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), body.as_bytes());
        let crlf = reserve(&b, "architect", Some("첫\r\n둘\n")).unwrap();
        assert_eq!(std::fs::read(&crlf).unwrap(), "첫\r\n둘\n".as_bytes());
    }

    #[test]
    fn reserve_round_refuses_to_number_past_an_unparsable_neighbour() {
        let b = board();
        std::fs::create_dir_all(folder(&b)).unwrap();
        std::fs::write(folder(&b).join("notes.md"), "손으로 둔 파일\n").unwrap();
        let error = reserve(&b, "developer", None).unwrap_err();
        assert!(error.0.contains("문법"), "{}", error.0);
    }

    /// 측정 `round.reserve.badrole`·`unsafe_id`.
    #[test]
    fn reserve_round_refuses_roles_outside_the_round_role_set() {
        let b = board();
        assert_eq!(
            reserve(&b, "pm", Some("x")).unwrap_err().0,
            "라운드 역할이 아니다: 'pm' (허용: architect, developer, code-reviewer, researcher, additional-reviewer)"
        );
        let unsafe_id = reserve_round(&b.home, &b.tickets, "../x", "developer", "x").map_err(|_| "엔진").unwrap().unwrap_err();
        assert_eq!(unsafe_id.0, "라운드 디렉터리 이름으로 쓸 수 없는 티켓 ID: '../x'");
        assert!(!b.tickets.exists());
    }

    /// 훑기가 낡아도 배타 생성이 남의 라운드를 덮지 않는다(Python 의 훑기 바꿔 끼우기 대신 생성 자리에 같은 이름을 둔다).
    #[test]
    fn reserve_round_refuses_to_overwrite_when_the_scan_was_stale() {
        let b = board();
        let existing = reserve(&b, "developer", None).unwrap();
        let before = std::fs::read(&existing).unwrap();
        let error = create_reserved(&existing, "다른 빈 양식\n").unwrap().unwrap_err();
        assert_eq!(error.0, format!("라운드 예약 충돌 — 이미 있는 파일: {} (같은 순번을 두 예약이 잡았다)", display(&existing)));
        assert_eq!(std::fs::read(&existing).unwrap(), before);
    }

    #[test]
    fn reopen_round_keeps_the_ordinal_and_replaces_the_file() {
        let b = board();
        let first = reserve(&b, "architect", None).unwrap();
        reserve(&b, "developer", None).unwrap();
        replace_round(&first, &architect_output("1차 산출")).unwrap();
        let before = names(&folder(&b));
        let reopened = reopen(&b, "architect", 1).unwrap();
        assert_eq!(reopened, first);
        assert_eq!(names(&folder(&b)), before);
        assert_eq!(std::fs::read_to_string(&reopened).unwrap(), architect_output("1차 산출"));
        replace_round(&reopened, &architect_output("이어 시킨 산출")).unwrap();
        assert_eq!(names(&folder(&b)), before);
        let text = std::fs::read_to_string(&first).unwrap();
        assert!(text.contains("이어 시킨 산출") && !text.contains("1차 산출"));
        assert_eq!(pm_core::review_contract::parse_architect_tests(&text).ok().unwrap().unwrap().len(), 1);
        assert_eq!(loaded(&b).iter().map(|r| (r.ordinal, r.role.clone())).collect::<Vec<_>>(), [(1, "architect".into()), (2, "developer".into())]);
        assert_eq!(problem_codes(&b), [PROBLEM_PENDING]);
        // 잠금 판도 같은 판정이다.
        assert_eq!(board_lock(&b.home, || Ok(reopen_round_locked(&b.tickets, "T-0001", "architect", 1)?)).unwrap().unwrap(), first);
    }

    /// 측정 `round.reopen.missing`·`round.reopen.role` 의 글.
    #[test]
    fn reopen_round_refuses_a_missing_or_mismatched_ordinal() {
        let b = board();
        assert_eq!(reopen(&b, "developer", 1).unwrap_err().0, "재개방할 라운드가 없다: T-0001 ordinal=1 (예약된 라운드: 없음)");
        reserve(&b, "architect", None).unwrap();
        reserve(&b, "developer", None).unwrap();
        let before = names(&folder(&b));
        assert_eq!(reopen(&b, "developer", 9).unwrap_err().0, "재개방할 라운드가 없다: T-0001 ordinal=9 (예약된 라운드: 01-architect.md, 02-developer.md)");
        assert_eq!(reopen(&b, "architect", 2).unwrap_err().0, "재개방 대상의 역할이 다르다: T-0001 ordinal=2 role=developer · 요청=architect (한 순번은 한 역할이다)");
        assert!(reopen(&b, "architect", 0).unwrap_err().0.starts_with("재개방할 라운드가 없다"));
        assert_eq!(names(&folder(&b)), before);
    }

    #[test]
    fn reopen_round_refuses_an_ambiguous_duplicate_ordinal() {
        let b = board();
        std::fs::create_dir_all(folder(&b)).unwrap();
        for role in ["developer", "architect"] {
            std::fs::write(folder(&b).join(format!("01-{role}.md")), format!("## 산출 ({role} · 2026-01-03)\n\n내용\n")).unwrap();
        }
        assert_eq!(reopen(&b, "developer", 1).unwrap_err().0, "재개방 대상이 모호하다 — 순번 중복: T-0001 ordinal=1 (architect, developer)");
    }

    #[test]
    fn a_deleted_round_is_restored_from_the_board_git_record() {
        let b = board();
        for role in ["architect", "developer", "code-reviewer"] {
            let path = reserve(&b, role, None).unwrap();
            replace_round(&path, &format!("## 산출 ({role} · 2026-01-03)\n\n내용\n")).unwrap();
        }
        let target = folder(&b).join("02-developer.md");
        std::fs::remove_file(&target).unwrap();
        assert_eq!(problem_codes(&b), [PROBLEM_GAP]);
        replace_round(&target, &(seed("developer") + &pm_core::review_contract::pm_review_refused_line("developer") + "\n")).unwrap();
        assert_eq!(problem_codes(&b), Vec::<String>::new());
        let rounds = loaded(&b);
        assert_eq!(rounds.iter().map(|r| r.ordinal).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!rounds[1].pending);
        assert!(latest_round_of_role(&rounds, "developer").is_none());
    }

    /// 측정 `round.temp_name`: `.<이름>.<pid>.<32자 16진>.tmp`, 같은 폴더, 라운드 이름 문법 밖. 부를 때마다 다르다.
    #[test]
    fn temporary_round_path_stays_outside_the_round_name_grammar() {
        let target = Path::new("/r/T-0001/01-developer.md");
        let temporary = temporary_round_path(target).unwrap();
        assert_eq!(temporary.parent(), target.parent());
        let name = temporary.file_name().unwrap().to_str().unwrap();
        let prefix = format!(".01-developer.md.{}.", std::process::id());
        let hex = name.strip_prefix(&prefix).and_then(|rest| rest.strip_suffix(ROUND_TEMPORARY_SUFFIX)).unwrap();
        assert!(hex.len() == 32 && hex.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()), "{name}");
        assert_eq!(parse_round_filename(name), None);
        assert_ne!(temporary_round_path(target).unwrap(), temporary);
    }

    /// 돌려받기 창(점 접두 임시 파일이 있는 동안)에도 읽기·판정·예약이 그대로다(Python 의 교체 막기 대신 그 임시 파일을 둔다).
    #[test]
    fn load_verify_and_reserve_survive_the_lockless_collect_window() {
        let b = board();
        let target = reserve(&b, "developer", None).unwrap();
        let window = temporary_round_path(&target).unwrap();
        std::fs::write(&window, "## 구현 보충 (developer · 2026-01-03)\n\n돌려받기 본문\n").unwrap();
        assert_eq!(loaded(&b).iter().map(|r| (r.ordinal, r.role.clone())).collect::<Vec<_>>(), [(1, "developer".into())]);
        assert_eq!(problem_codes(&b), [PROBLEM_PENDING]);
        assert_eq!(reserve(&b, "code-reviewer", None).unwrap().file_name().unwrap(), "02-code-reviewer.md");
    }

    /// 측정 `round.reserve.with_tmp`: 점 접두 파일(임시 파일·`.DS_Store`)은 순번으로 세지 않는다.
    #[test]
    fn stray_dot_prefixed_files_are_not_rounds_and_do_not_break_anything() {
        let b = board();
        let path = reserve(&b, "developer", None).unwrap();
        replace_round(&path, "## 구현 보충 (developer · 2026-01-03)\n\n돌려받기\n").unwrap();
        std::fs::write(folder(&b).join(".DS_Store"), b"\x00").unwrap();
        std::fs::write(folder(&b).join(".05-architect.md.1.abc.tmp"), "t").unwrap();
        assert_eq!(loaded(&b).iter().map(|r| r.role.clone()).collect::<Vec<_>>(), ["developer"]);
        assert_eq!(problem_codes(&b), Vec::<String>::new());
        assert_eq!(reserve(&b, "developer", Some("x")).unwrap().file_name().unwrap(), "02-developer.md");
    }

    #[test]
    fn latest_round_of_role_skips_rounds_without_output() {
        let b = board();
        let first = reserve(&b, "code-reviewer", None).unwrap();
        replace_round(&first, &reviewer_output("F-001")).unwrap();
        reserve(&b, "code-reviewer", None).unwrap();
        let rounds = loaded(&b);
        let latest = latest_round_of_role(&rounds, "code-reviewer").unwrap();
        assert_eq!((latest.ordinal, latest.pending), (1, false));
        let text = std::fs::read_to_string(&first).unwrap();
        assert_eq!(previous_round_of_role(&rounds, "code-reviewer"), Some((1, text.as_str())));
    }

    #[test]
    fn previous_round_of_role_ignores_other_roles_and_empty_input() {
        let b = board();
        let developer = reserve(&b, "developer", None).unwrap();
        replace_round(&developer, "## 구현 보충 (developer · 2026-01-03)\n\n산출\n").unwrap();
        let rounds = loaded(&b);
        assert_eq!(previous_round_of_role(&rounds, "code-reviewer"), None);
        assert!(latest_round_of_role(&[], "developer").is_none());
        assert_eq!(previous_round_of_role(&rounds, "developer").map(|found| found.0), Some(1));
    }

    #[test]
    fn replace_round_preserves_crlf_bytes_round_trip() {
        let b = board();
        let path = reserve(&b, "developer", None).unwrap();
        let collected = "## 구현 보충 (developer · 2026-01-03)\r\n\r\n돌려받기 본문\r\n";
        replace_round(&path, collected).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), collected.as_bytes());
        assert_eq!(loaded(&b)[0].text, collected);
        replace_round(&path, "새\r\n글").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), "새\r\n글".as_bytes());
    }

    #[test]
    fn replace_round_leaves_no_temporary_residue() {
        let b = board();
        let path = reserve(&b, "developer", None).unwrap();
        replace_round(&path, "## 구현 보충 (developer · 2026-01-03)\n\n돌려받기\n").unwrap();
        assert_eq!(names(&folder(&b)), ["01-developer.md"]);
        // 교체 단계가 실패하면(대상이 비지 않은 폴더) 임시 파일을 지우고 대상은 그대로다.
        let blocked = folder(&b).join("02-developer.md");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("keep"), "k").unwrap();
        assert!(replace_round(&blocked, "x").is_err());
        assert_eq!(names(&folder(&b)), ["01-developer.md", "02-developer.md"]);
    }

    /// 측정 `round.replace.missing_dir`: 폴더가 없으면 임시 파일 만들기의 `FileNotFoundError` 이고 아무것도 남지 않는다.
    #[test]
    fn replace_round_creates_the_file_when_it_is_missing() {
        let b = board();
        std::fs::create_dir_all(folder(&b)).unwrap();
        let target = folder(&b).join("01-developer.md");
        replace_round(&target, "## 구현 보충 (developer · 2026-01-03)\n\n돌려받기\n").unwrap();
        assert!(std::fs::read_to_string(&target).unwrap().ends_with("돌려받기\n"));
        let missing = b.tickets.join("nodir").join("01-developer.md");
        let error = replace_round(&missing, "x").unwrap_err();
        assert_eq!(error.kind, "OS 오류");
        // 오류 글의 경로는 Python repr 꼴이다(Windows 는 역사선이 둘).
        let prefix = format!("{}{}.01-developer.md.{}.", display(&b.tickets.join("nodir")), std::path::MAIN_SEPARATOR, std::process::id());
        assert!(error.detail.contains(&prefix.replace('\\', "\\\\")), "{}", error.detail);
        assert!(!b.tickets.join("nodir").exists());
    }

    /// 보드 git 이 추적하는 일반 파일이다 — 예약과 교체 모두 0644(umask 적용)이고 옛 파일 권한을 잇지 않는다(측정 `round.replace`).
    #[cfg(unix)]
    #[test]
    fn reserved_round_file_is_readable_by_the_board_git_checkout() {
        use std::os::unix::fs::PermissionsExt;
        crate::log_store::tests::rerun_under_umask_0002("round_store::tests::reserved_round_file_is_readable_by_the_board_git_checkout");
        let b = board();
        let expected = ROUND_FILE_MODE & !crate::log_store::tests::current_umask();
        let path = reserve(&b, "developer", None).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), expected);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace_round(&path, "새\r\n글").unwrap();
        assert_eq!(mode(&path), expected);
        // 읽기 전용 대상도 이름 바꾸기라 바뀐다(Linux, 측정 `round.replace.readonly`).
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        replace_round(&path, "또").unwrap();
        assert_eq!((mode(&path), std::fs::read_to_string(&path).unwrap()), (expected, "또".to_string()));
    }

    /// Windows: 읽기 전용 대상의 교체는 오류 5 이고 대상은 그대로, 임시 파일은 지운다(설계 6.4절, Python 과 같은 표지).
    #[cfg(windows)]
    #[test]
    fn replace_round_on_a_readonly_target_is_refused_on_windows() {
        let b = board();
        let path = reserve(&b, "developer", None).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone()).unwrap();
        let error = replace_round(&path, "또").unwrap_err();
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert_eq!(error.kind, "OS 오류");
        assert!(error.detail.contains(" (os error 5)"), "{}", error.detail);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), seed("developer"));
        assert_eq!(names(&folder(&b)), ["01-developer.md"]);
    }
}
