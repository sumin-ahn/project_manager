//! `pm board show` 의 리뷰 finding 요약 — 실행 파일을 실제로 돌린다.
//!
//! 판정·확인 블록이 든 라운드의 요약 줄과, 요약에서 블록 JSON 깊이 상한(128)을 넘은 입력의 결과(본문과 라운드 목록을 낸
//! 뒤 엔진 오류, rc 1)를 본다. 깊이 128 은 지금처럼 읽는다.

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);
const TICKET_ID: &str = "T-0001";
const SUMMARY_HEADING: &str = "-- 리뷰 finding 요약 --";
/// 깊이 129(객체 1 + 배열 128)와 128 을 만드는 배열 수.
const TOO_DEEP_ARRAYS: usize = 128;
const DEEPEST_READABLE_ARRAYS: usize = 127;
const ENGINE_ERROR_EXIT: i32 = 1;

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("show-review-{tag}-{}-{n}", std::process::id()));
        if p.exists() {
            std::fs::remove_dir_all(&p).unwrap();
        }
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // 시험이 끝난 임시 폴더 정리 — 지우지 못해도 다음 실행이 같은 이름을 만들기 전에 지운다.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

/// `pm --home <홈> board show T-0001` — 사용자 git 설정·세션 환경을 끊는다.
fn show(home: &Path) -> Run {
    let output = common::pm_command(home)
        .arg("--home")
        .arg(home)
        .args(["board", "show", TICKET_ID])
        .current_dir(home)
        .env_remove("PM_SESSION_NAME")
        .env_remove("CLAUDE_SESSION_NAME")
        .env("GIT_CONFIG_GLOBAL", home.join("no-gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"))
        .output()
        .unwrap();
    Run {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

const TICKET_HEAD: &str = "---\nid: T-0001\ntitle: t\nstatus: open\nclaimed_by: null\ndepends_on: []\ntags: []\n---\n\n# T-0001 — t\n\n## 목표\nx\n";

/// board git 없는 옛 배치(`wiki/tickets`)의 홈. 티켓 본문 끝에 `ticket_tail` 을, 라운드 폴더에 `rounds` 를 둔다.
fn home_with(tmp: &Tmp, ticket_tail: &str, rounds: &[(&str, &str)]) -> PathBuf {
    let home = tmp.0.join("home");
    let tickets = home.join(".project_manager/wiki/tickets");
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(tickets.join(status)).unwrap();
    }
    std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
    common::write_engine_pin(&home);
    std::fs::write(tickets.join("open").join(format!("{TICKET_ID}-t.md")), format!("{TICKET_HEAD}{ticket_tail}")).unwrap();
    let folder = tickets.join("rounds").join(TICKET_ID);
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in rounds {
        std::fs::write(folder.join(name), text).unwrap();
    }
    home
}

fn fence(kind: &str, payload: &str) -> String {
    format!("```{kind}\n{payload}\n```\n")
}

fn finding(id: &str, severity: &str) -> String {
    format!(
        "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"{severity}\",\"authority\":\"a\",\"evidence\":\"e\",\"recommendation\":\"r\",\"design_change\":false}}"
    )
}

/// 겹침 깊이가 `1 + arrays` 인 블록 글(앞 칸은 `fields`).
fn nested(fields: &str, arrays: usize) -> String {
    format!("{{{fields}\"x\":{}{}}}", "[".repeat(arrays), "]".repeat(arrays))
}

const REVIEW_FIELDS: &str = "\"version\":2,\"findings\":[],\"confirmations\":[],";
const DISPOSITION_FIELDS: &str = "\"version\":1,\"reviewer_ordinal\":1,\"dispositions\":[],";

/// 판정 블록(accepted·rejected·미판정)과 확인 행·심각도 없는 판 1 finding 이 요약 줄로 나온다. 요약은 라운드 목록 뒤,
/// 돌려받지 않은 라운드 줄 앞이다.
#[test]
fn summary_lines_follow_the_round_list() {
    let tmp = Tmp::new("lines");
    let first = format!(
        "## 리뷰 (code-reviewer · 2026-01-02)\n\n판정: 반려\n\n{}",
        fence("pm-review-v1", &format!("{{\"version\":2,\"findings\":[{},{},{}],\"confirmations\":[]}}", finding("F-001", "must-fix"), finding("F-002", "should-fix"), finding("F-003", "suggestion")))
    );
    let second = format!(
        "## 리뷰 (code-reviewer · 2026-01-04)\n\n{}",
        fence("pm-review-v1", "{\"version\":2,\"findings\":[],\"confirmations\":[{\"id\":\"F-001\",\"status\":\"resolved\",\"evidence\":\"확인\"}]}")
    );
    let additional = format!(
        "## 추가 리뷰 (additional-reviewer · 2026-01-05)\n\n{}",
        fence("pm-review-v1", "{\"version\":1,\"findings\":[{\"id\":\"X-001\",\"class\":\"spec-violation\",\"authority\":\"a\",\"evidence\":\"e\",\"recommendation\":\"r\",\"design_change\":false}],\"confirmations\":[]}")
    );
    let disposition = fence(
        "pm-review-disposition-v1",
        "{\"version\":1,\"reviewer_ordinal\":1,\"dispositions\":[{\"id\":\"F-001\",\"decision\":\"accepted\",\"reason\":\"x\",\"scope\":\"s\",\"prerequisite\":\"\"},{\"id\":\"F-002\",\"decision\":\"rejected\",\"reason\":\"x\",\"scope\":\"\",\"prerequisite\":\"\"}]}",
    );
    let home = home_with(
        &tmp,
        &format!("\n{disposition}"),
        &[("01-code-reviewer.md", &first), ("02-code-reviewer.md", &second), ("03-additional-reviewer.md", &additional)],
    );
    let run = show(&home);
    assert_eq!(run.code, 0, "{}", run.err);
    let summary = format!(
        "{SUMMARY_HEADING}\n  code-reviewer[1] F-001 severity=must-fix class=implementation-defect PM=accepted\n  code-reviewer[1] F-002 severity=should-fix class=implementation-defect PM=rejected\n  code-reviewer[1] F-003 severity=suggestion class=implementation-defect PM=미판정\n  code-reviewer[2] F-001 확인=resolved\n  additional-reviewer[3] X-001 severity=미기재 class=spec-violation PM=미판정\n\n"
    );
    assert!(run.out.ends_with(&summary), "{}", run.out);
    assert!(run.out.contains("-- 라운드 3건 --\n"));
    assert!(run.out.find("--- 03-additional-reviewer ---") < run.out.find(SUMMARY_HEADING));
}

/// `show` 가 본문과 라운드 목록을 낸 뒤 엔진 오류로 끝났는지(요약 줄 없음).
fn assert_depth_engine_error(run: &Run, kind: &str) {
    assert_eq!(run.code, ENGINE_ERROR_EXIT, "{}\n{}", run.out, run.err);
    let line = format!("[엔진 오류] RecursionError: {kind} JSON 파싱 실패: JSON 겹침 깊이가 128 을 넘는다");
    assert!(run.err.contains(&line), "{}", run.err);
    assert!(run.out.contains("## 목표\nx\n"), "본문이 먼저 나온다: {}", run.out);
    assert!(run.out.contains("-- 라운드 1건 --\n\n--- 01-code-reviewer ---\n"), "라운드 목록이 먼저 나온다: {}", run.out);
    assert!(!run.out.contains(SUMMARY_HEADING), "{}", run.out);
}

/// 헤더가 어긋난 리뷰 라운드(대기 판정이 블록을 읽지 않는다)의 깊이 129 블록은 요약에서 엔진 오류다.
#[test]
fn deep_block_in_a_header_mismatched_review_round_is_an_engine_error() {
    let tmp = Tmp::new("deep-round");
    let round = format!("리뷰 산문(헤더 없음)\n\n{}", fence("pm-review-v1", &nested(REVIEW_FIELDS, TOO_DEEP_ARRAYS)));
    let home = home_with(&tmp, "", &[("01-code-reviewer.md", &round)]);
    assert_depth_engine_error(&show(&home), "pm-review-v1");
}

/// 명세의 판정 블록이 깊이 129 면 요약에서 엔진 오류다.
#[test]
fn deep_disposition_block_in_the_ticket_is_an_engine_error() {
    let tmp = Tmp::new("deep-ticket");
    let round = format!(
        "## 리뷰 (code-reviewer · 2026-01-02)\n\n{}",
        fence("pm-review-v1", &format!("{{\"version\":2,\"findings\":[{}],\"confirmations\":[]}}", finding("F-001", "must-fix")))
    );
    let home = home_with(
        &tmp,
        &format!("\n{}", fence("pm-review-disposition-v1", &nested(DISPOSITION_FIELDS, TOO_DEEP_ARRAYS))),
        &[("01-code-reviewer.md", &round)],
    );
    assert_depth_engine_error(&show(&home), "pm-review-disposition-v1");
}

/// 깊이 128 은 읽는다 — 스키마 손상으로 그 라운드 한 줄만 경고이고 rc 0 이다.
#[test]
fn depth_128_is_read_and_folded_into_a_warning_line() {
    let tmp = Tmp::new("depth-128");
    let round = format!("리뷰 산문(헤더 없음)\n\n{}", fence("pm-review-v1", &nested(REVIEW_FIELDS, DEEPEST_READABLE_ARRAYS)));
    let home = home_with(&tmp, "", &[("01-code-reviewer.md", &round)]);
    let run = show(&home);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(
        run.out.ends_with(&format!(
            "{SUMMARY_HEADING}\n  code-reviewer[1] ⚠ 요약 불가: pm-review-v1 schema 불일치(missing=[], extra=['x'])\n\n"
        )),
        "{}",
        run.out
    );
}
