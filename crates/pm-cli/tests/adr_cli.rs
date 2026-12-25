//! `pm adr new|contradiction-lint` 명령 시험(R5-02 설계 7장·9.4절·10장 다른 동작 1~7·23·24·28·30).
//!
//! Python `test_pm_adr.py` 의 CLI 시험 넷과 `test_contradiction_lint.py` 의 CLI·발행 연결 시험, 여러 파일을 고치는 발행의 단계별 도중
//! 실패 뒤 상태(남는 파일·종료 코드·글)다. 사례 바이트는 설계 측정(`cases_adr.py` 의 ADR1·ADR2·README_FULL)과 같다.

use crate::logadr_support;
use crate::session_support::{self, SessionLab, PM_SESSION};

use logadr_support::*;

const DEC: &str = ".project_manager/wiki/decisions";
const ADR1: &str = "---\ntitle: 첫 결정\ncreated: 2026-12-01\nupdated: 2026-12-01\nauthor: synth@example.com/t1\ntype: decision\nstatus: accepted\nscope: internal-process\nrelated: []\ntags: [a]\n---\n\n# ADR-0001 — 첫 결정\n\n본문 [[ADR-0002]] 참조.\n";
const ADR2: &str = "---\ntitle: 둘째 결정\ncreated: 2026-12-02\nupdated: 2026-12-02\nauthor: synth@example.com/t1\ntype: decision\nstatus: accepted\nscope: internal-process\nrelated: [ADR-0001]\ntags: []\n---\n\n# ADR-0002 — 둘째 결정\n\n[[ADR-0001]] 을 확장.\n";
const README_FULL: &str = "---\ntitle: Architecture Decision Records\ntype: index\n---\n\n# Decisions (ADR)\n\n## Accepted (live · 완전 권위)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | 2026-12-01 | a |\n| [0002](0002-second.md) | 둘째 결정 | 2026-12-02 |  |\n\n## Superseded (대체됨)\n\n| # | Title | superseded_by | 무엇이 바뀌었나 |\n|---|---|---|---|\n\n## Amended (유효 · 후속이 일부 개정)\n\n| # | Title | amended_by | 무엇이 바뀌었나 |\n|---|---|---|---|\n\n## 새 ADR 추가 절차\n\n1. x\n";
const T: [&str; 6] = ["--title", "새 결정", "--summary", "하나로 합친다", "--slug", "new-one"];

fn dec(name: &str) -> String {
    format!("{DEC}/{name}")
}

/// 측정 홈 꼴: ADR 둘·README_FULL·log 머리.
fn home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.write(&dec("0001-first.md"), ADR1);
    h.write(&dec("0002-second.md"), ADR2);
    h.write(&dec("README.md"), README_FULL);
    h
}

fn ref_docs(h: &LHome) {
    h.write(".project_manager/wiki/raw/note.md", "# 메모\n\n이것은 [[ADR-0001]] 과 [[adr-1]] 그리고 [[ADR-001|별칭]].\n");
    h.write(".project_manager/wiki/specs/s.md", "# 스펙\n\n[[ADR-0002]] 만.\n");
}

fn new_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["adr", "new"];
    args.extend(T);
    args.extend(extra);
    args
}

/// 측정 A05 의 모순 안내(표준 출력, 명령 표기는 `pm adr contradiction-lint`).
const A05_ADVISORY: &str = "[모순 lint] ADR-0003 가 개정한 결정(ADR-0001)을 참조하는 문서 2개 — 새 결정과 모순되는 남은 서술이 있는지 대조하라(판정=사람·차단 아님):\n  · .project_manager/wiki/decisions/0002-second.md  (참조: ADR-0001)\n  · .project_manager/wiki/raw/note.md  (참조: ADR-0001)\n  탐지 = LLM(기본 dry·미호출). 위 문서를 새 결정과 대조해 남은 모순을 확인하라.\n  프롬프트 재생성: pm adr contradiction-lint --new-adr ADR-0003 --amends ADR-0001 --show-prompt\n";

// ── new: 입구 거절 ──

/// `test_cli_rejects_bad_slug_before_side_effects` — rc 2 `[중단]` 한 줄, 쓰기 0.
#[test]
fn cli_rejects_bad_slug_before_side_effects() {
    let h = home("adr-slug");
    let before = h.tree();
    for slug in ["../evil", "Bad", " ", ""] {
        let run = h.run(&["adr", "new", "--title", "T", "--summary", "s", "--slug", slug]);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{slug:?}");
        assert!(run.err.starts_with("[중단] slug ") && run.err.ends_with('\n') && run.err.lines().count() == 1, "{run:?}");
        assert_eq!(h.tree(), before);
    }
}

/// 다른 동작 28 — 끝 줄바꿈 하나가 붙은 slug 는 실행 파일에서도 rc 2 `[중단]` 이고 쓰기 0 이다. Python 은 `$` 가 끝 줄바꿈 앞에서
/// 맞아 이름에 줄바꿈이 든 ADR 파일과 README 행, log 항목을 쓴다.
#[test]
fn binary_rejects_trailing_newline_slug_before_writes() {
    let h = home("adr-slug-lf");
    let before = h.tree();
    let run = h.run_bin(&["adr", "new", "--title", "새", "--summary", "s", "--slug", "abc\n", "--author", "u"], &[], None);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{run:?}");
    assert!(run.err.starts_with("[중단] slug 'abc\n' 형식 어긋남 — "), "{run:?}");
    assert_eq!(h.tree(), before);
}

/// `test_cli_rejects_bad_amends_id_rc2` — 형식 틀린 개정 대상 ID 는 rc 2 한 줄, 쓰기 0.
#[test]
fn cli_rejects_bad_amends_id_rc2() {
    let h = home("adr-id");
    let before = h.tree();
    let run = h.run(&new_args(&["--amends", "ADR-oops"]));
    assert_eq!(run.code, 2);
    assert_eq!(run.err, "[중단] 개정대상 ID 형식 오류 — ADR id 형식 어긋남: 'ADR-oops' (기대 'ADR-NNNN' 또는 정수) (`ADR-NNNN` 또는 숫자만 허용)\n");
    for flag in ["--supersedes", "--refines"] {
        assert_eq!(h.run(&new_args(&[flag, "1,x"])).code, 2, "{flag}");
    }
    assert_eq!(h.tree(), before);
}

/// `test_cli_author_defaults_to_identity_resolution` — `--author` 가 비면 `<git 메일>/<세션>`, 명시값이 이기고, 둘 다 없으면 빈 글.
#[test]
fn cli_author_defaults_to_identity_resolution() {
    let h = home("adr-author");
    h.tmp.set_git_email("alice@example.com");
    h.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "state": "leased", "session": "pm_1"}]}"#);
    h.ok(&["adr", "new", "--title", "T1", "--summary", "s", "--slug", "auto-author"]);
    assert!(h.read(&dec("0003-auto-author.md")).contains("\nauthor: alice@example.com/pm_1\n"));
    assert!(h.read(&dec("README.md")).contains("| [0003](0003-auto-author.md) | T1 | 2026-12-11 |  |"));
    assert!(h.log().contains("## [2026-12-11] decide | [[ADR-0003]] — T1\n"));
    h.ok(&["adr", "new", "--title", "T2", "--summary", "s", "--slug", "explicit-author", "--author", "bob/pm_2"]);
    assert!(h.read(&dec("0004-explicit-author.md")).contains("\nauthor: bob/pm_2\n"));
    let bare = home("adr-author-none");
    bare.ok(&["adr", "new", "--title", "T3", "--summary", "s", "--slug", "no-author"]);
    assert!(bare.read(&dec("0003-no-author.md")).contains("\nauthor: ''\n"));
}

// ── new: 성공 출력과 바이트 ──

/// `test_cli_main_dry_run` — 미리보기 글(측정 A10 꼴, 절대 경로), 쓰기 0. 개정이면 안내가 붙는다.
#[test]
fn cli_main_dry_run() {
    let h = home("adr-dry");
    ref_docs(&h);
    let before = h.tree();
    let run = h.ok(&new_args(&["--author", "u", "--amends", "ADR-0001", "--dry-run"]));
    let adr_path = h.path(&dec("0003-new-one.md"));
    let expected_head = format!("[dry-run] 발행 예정: ADR-0003 → {}\n\n── 신규 ADR 파일 ──\n---\ntitle: 새 결정\ncreated: 2026-12-11\n", adr_path.display());
    assert!(run.out.starts_with(&expected_head), "{}", run.out);
    assert!(run.out.contains("\namends: [ADR-0001]\nrelated: [ADR-0001]\n"));
    assert!(run.out.ends_with(&format!(
        "\n> 하나로 합친다\n\n## Context\n\n## Decision\n\n## Consequences\n\n## References\n\n── back-ref 기록: 0001-first.md ──\n\n── log decide entry ──\n## [2026-12-11] decide | [[ADR-0003]] — 새 결정\n\n하나로 합친다\n\n{A05_ADVISORY}"
    )), "{}", run.out);
    assert_eq!(run.err, "");
    assert_eq!(h.tree(), before);
}

/// 측정 A05 — 발행 글, 대상 back-ref·README 이동·log 덧붙이기 바이트. 요약이 세 곳에 든다.
#[test]
fn amends_writes_four_files_like_python() {
    let h = home("adr-a05");
    ref_docs(&h);
    let run = h.ok(&new_args(&["--author", "u@example.com/t1", "--amends", "ADR-0001"]));
    assert_eq!(
        run.out,
        format!(
            "ADR-0003 발행: {DEC}/0003-new-one.md (원격이 없어 커밋까지)\n  채울 절          Context, Decision, Consequences, References. 채운 뒤 `pm session submit '<제목>'`\n  개정한 결정      ADR-0001\n{A05_ADVISORY}"
        )
    );
    assert_eq!(run.err, "");
    assert!(h.read(&dec("0003-new-one.md")).contains("\n# ADR-0003 — 새 결정\n\n> 하나로 합친다\n\n## Context\n"));
    assert_eq!(h.read(&dec("0001-first.md")), ADR1.replace("status: accepted\n", "status: amended\namended_by: [ADR-0003]\n"));
    let readme = h.read(&dec("README.md"));
    assert!(readme.contains("| [0002](0002-second.md) | 둘째 결정 | 2026-12-02 |  |\n| [0003](0003-new-one.md) | 새 결정 | 2026-12-11 |  |\n\n## Superseded"), "{readme}");
    assert!(readme.contains("|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | [[ADR-0003]] | 하나로 합친다 |\n\n## 새 ADR"), "{readme}");
    assert_eq!(h.log(), format!("{LOG_HEADER}\n## [2026-12-11] decide | [[ADR-0003]] — 새 결정\n\n하나로 합친다\n"));
}

/// ADR·log 날짜는 현지 날짜(서울·UTC+14 는 12-11, UTC−11 은 12-10).
#[test]
fn adr_date_is_local_date_for_three_offsets() {
    for (offset, date) in [(SEOUL, "2026-12-11"), (KIRITIMATI, "2026-12-11"), (PAGO_PAGO, "2026-12-10")] {
        let h = home("adr-tz");
        let run = h.run_with(&h.root, &new_args(&["--author", "u"]), &Fixed { at: MEASURED_AT, offset });
        assert_eq!(run.code, 0, "{run:?}");
        assert!(h.read(&dec("0003-new-one.md")).contains(&format!("\ncreated: {date}\nupdated: {date}\n")));
        assert!(h.log().contains(&format!("## [{date}] decide | [[ADR-0003]]")));
    }
}

/// `test_pm_adr_plain_new_no_trigger`·`test_pm_adr_refines_no_trigger` — 개정이 아니면 모순 안내가 없다.
#[test]
fn pm_adr_plain_and_refines_no_trigger() {
    let h = home("adr-plain");
    ref_docs(&h);
    for extra in [&["--dry-run"][..], &["--refines", "ADR-0001", "--dry-run"]] {
        let run = h.ok(&new_args(extra));
        assert!(!run.out.contains("[모순 lint]") && run.err.is_empty(), "{extra:?}: {run:?}");
    }
}

/// `test_pm_adr_amends_triggers_advisory` — supersedes 도 안내(측정 A06), rc 0.
#[test]
fn pm_adr_amends_triggers_advisory() {
    let h = home("adr-sup");
    ref_docs(&h);
    let run = h.ok(&new_args(&["--author", "u", "--supersedes", "2"]));
    assert!(run.out.contains("\n[모순 lint] ADR-0003 가 개정한 결정(ADR-0002)을 참조하는 문서 2개"), "{}", run.out);
    assert!(run.out.ends_with("  프롬프트 재생성: pm adr contradiction-lint --new-adr ADR-0003 --amends ADR-0002 --show-prompt\n"), "{}", run.out);
    assert_eq!(h.read(&dec("0002-second.md")), ADR2.replace("status: accepted\n", "status: superseded\nsuperseded_by: [ADR-0003]\n"));
}

/// 다른 동작 2 — ADR 행 없는 Accepted 표에는 자리 표시 행을 바꿔 넣는다(출하 README 꼴).
#[test]
fn empty_accepted_table_replaces_placeholder_row() {
    let h = LHome::new("adr-fresh");
    let readme = "## Accepted (live · 완전 권위)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| — | *(아직 없음 — 첫 ADR 발행 시 이 표에 행 추가)* | | |\n\n## Amended (유효)\n";
    h.write(&dec("README.md"), readme);
    let run = h.ok(&["adr", "new", "--title", "새 결정", "--summary", "s", "--slug", "new-one", "--author", "u"]);
    assert_eq!(run.err, "");
    assert_eq!(
        h.read(&dec("README.md")),
        readme.replace("| — | *(아직 없음 — 첫 ADR 발행 시 이 표에 행 추가)* | | |", "| [0001](0001-new-one.md) | 새 결정 | 2026-12-11 |  |")
    );
}

// ── new: 쓰기 전 막는 조건(다른 동작 1·4) — 트리 바이트 그대로 ──

fn assert_blocked(h: &LHome, args: &[&str], error: &str) {
    let before = h.tree();
    let run = h.run(args);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", error), "{args:?}");
    assert_eq!(h.tree(), before, "{args:?}");
}

/// 없는 개정 대상(측정 A09·A34).
#[test]
fn missing_target_blocks_before_writes() {
    let h = home("adr-a09");
    assert_blocked(
        &h,
        &new_args(&["--author", "u", "--amends", "ADR-0099"]),
        "[엔진 오류] OS 오류: amends 대상 ADR-0099 파일을 decisions/ 에서 못 찾음 — 발행 중단\n",
    );
    assert_blocked(
        &h,
        &new_args(&["--author", "u", "--supersedes", "3"]),
        "[엔진 오류] OS 오류: supersedes 대상 ADR-0003 파일을 decisions/ 에서 못 찾음 — 발행 중단\n",
    );
}

/// README 없음(측정 A20·A25), 대상 절 없음(A21·A27, 절 추가 안내), 대상 머리말 없음·닫히지 않음(A22·A32), Accepted 에 행 없음(A43).
#[test]
fn readme_and_target_defects_block_before_writes() {
    let h = home("adr-a20");
    std::fs::remove_file(h.path(&dec("README.md"))).unwrap();
    let readme = h.path(&dec("README.md"));
    assert_blocked(&h, &new_args(&["--author", "u"]), &format!("[엔진 오류] OS 오류: README({}) 부재 — 발행 중단\n", readme.display()));

    let h = home("adr-a21");
    h.write(&dec("README.md"), README_FULL.split("## Amended").next().unwrap());
    assert_blocked(
        &h,
        &new_args(&["--author", "u", "--amends", "1"]),
        "[엔진 오류] 값 오류: README 에 Amended 섹션을 못 찾음 — 대상 ADR-0001 이동 불가, 발행 중단. README 에 `## Amended` 절과 표(머리 줄·구분 줄)를 더한 뒤 다시 실행하라.\n",
    );

    let h = home("adr-a22");
    h.write(&dec("0001-first.md"), "# 머리말 없음\n");
    assert_blocked(&h, &new_args(&["--author", "u", "--amends", "1"]), "[엔진 오류] 값 오류: ADR-0001 frontmatter 파싱 실패 — 발행 중단\n");
    h.write(&dec("0001-first.md"), "---\ntitle: x\nstatus: accepted\n");
    assert_blocked(&h, &new_args(&["--author", "u", "--amends", "1"]), "[엔진 오류] 값 오류: ADR-0001 frontmatter 파싱 실패 — 발행 중단\n");

    let h = home("adr-a43");
    h.write(&dec("README.md"), &README_FULL.replace("| [0001](0001-first.md) | 첫 결정 | 2026-12-01 | a |\n| [0002](0002-second.md) | 둘째 결정 | 2026-12-02 |  |\n", ""));
    assert_blocked(
        &h,
        &new_args(&["--author", "u", "--supersedes", "1"]),
        "[엔진 오류] 값 오류: README Accepted 표에서 ADR-0001 행을 못 찾음 — 발행 중단\n",
    );
}

/// 다른 동작 4 — 모순 범위 파일이 UTF-8 이 아니면 쓰기 전에 엔진 오류(`test_pm_adr_trigger_failure_propagates` 바꿔 옮김).
#[test]
fn pm_adr_trigger_failure_propagates() {
    let h = home("adr-c08");
    h.write_bytes(".project_manager/wiki/raw/bad.md", b"\xff [[ADR-0001]]\n");
    let before = h.tree();
    let run = h.run(&new_args(&["--author", "u", "--amends", "1"]));
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] UTF-8 오류: "), "{run:?}");
    assert_eq!(h.tree(), before);
}

/// UTF-8 아닌 대상 ADR 은 엔진 오류(빈 값으로 읽지 않는다), 쓰기 0.
#[test]
fn non_utf8_target_blocks_before_writes() {
    let h = home("adr-bad-target");
    h.write_bytes(&dec("0001-first.md"), b"---\ntitle: \xff\nstatus: accepted\n---\n");
    let before = h.tree();
    let run = h.run(&new_args(&["--author", "u", "--amends", "1"]));
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] UTF-8 오류: "), "{run:?}");
    assert_eq!(h.tree(), before);
}

// ── new: 발행하지 않는 까닭 ──

/// 요약이 없거나 표의 칸을 깨면 2 이고 아무것도 쓰지 않는다.
#[test]
fn the_summary_is_required_and_fits_a_table_cell() {
    let h = home("adr-summary");
    let before = h.tree();
    assert_usage_error(&h.run(&["adr", "new", "--title", "T", "--slug", "s"]));
    for bad in ["", " ", "a | b", "첫 줄\n둘째"] {
        let run = h.run(&["adr", "new", "--title", "T", "--slug", "s", "--summary", bad]);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{bad:?}");
        assert!(run.err.starts_with("[중단] 요약"), "{run:?}");
    }
    assert_eq!(h.tree(), before);
}

/// 확정하지 않은 조사와 어긋난 개정 관계는 함께 나오고 번호가 늘지 않는다. 확정한 조사와 조사가 아닌 값은 막지 않는다.
#[test]
fn unsealed_spikes_and_broken_lifecycle_stop_together() {
    let h = home("adr-reasons");
    h.write(".project_manager/wiki/raw/spikes/open-2026-12-01.md", "---\nstatus: draft\n---\n");
    h.write(".project_manager/wiki/raw/spikes/done-2026-12-01.md", "---\nstatus: sealed (2026-12-02)\n---\n");
    let args = new_args(&["--author", "u", "--related", "open-2026-12-01,done-2026-12-01,T-0001,ADR-0002"]);
    let run = h.run(&args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(run.err, "멈춤: open-2026-12-01 은 확정한 조사가 아니다. 사용자가 확인하면: `pm spike seal open-2026-12-01 --user-ack open-2026-12-01`\n");
    h.write(&dec("0002-second.md"), &ADR2.replace("related: [ADR-0001]", "amends: [ADR-0001]"));
    let run = h.run(&args);
    assert!(run.err.starts_with("멈춤: ") && run.err.contains("open-2026-12-01") && run.err.contains("ADR-0001: ADR-0002 이 amends"), "{run:?}");
    assert!(!h.exists(&dec("0003-new-one.md")));
    h.write(&dec("0002-second.md"), ADR2);
    h.ok(&new_args(&["--author", "u", "--related", "done-2026-12-01,T-0001"]));
    assert!(h.exists(&dec("0003-new-one.md")));
}

/// 세션은 미션 범위의 결정에 사용자의 확인을 받는다. 만든 문서에는 그 세션의 표시가 남는다. 터미널에서는 묻지 않는다.
#[test]
fn a_session_needs_the_user_for_a_mission_decision() {
    let lab = SessionLab::new("adr-session");
    session_support::write(&lab.home.join(dec("README.md")), README_FULL);
    lab.open_pm();
    let new = |slug: &str, ack: &str| format!("pm adr new --title '만료 기준' --summary '30일로 한다' --slug {slug} --scope mission{ack}");
    let refused = lab.shell(PM_SESSION, &new("expiry", "")).exits(1);
    assert!(refused.contains("\"만료 기준\" 을 미션 범위의 결정으로 발행할까? 요약: 30일로 한다. 그러라고 하면 같은 명령에 `--user-ack expiry` 를 붙인다"), "{refused}");
    lab.shell(PM_SESSION, &new("expiry", " --user-ack other")).exits(1);
    let file = ".project_manager/wiki/decisions/0001-expiry.md";
    assert!(!lab.home.join(file).exists());
    let shown = lab.shell(PM_SESSION, &new("expiry", " --user-ack expiry")).ok();
    assert!(shown.starts_with("ADR-0001 발행: ") && shown.contains(file), "{shown}");
    let pm = lab.row("pm").id;
    assert!(lab.records().home_editing.contains(&(file.to_string(), pm)), "{:?}", lab.records().home_editing);
    lab.pm(None, &["adr", "new", "--title", "둘째", "--summary", "s", "--slug", "second", "--scope", "mission"]).ok();
}

// ── new: 올리지 못함과 원격이 앞섬 ──

/// 원격에 닿지 못하거나 decisions 폴더에 쓸 수 없으면 종료 1 이고 ADR, README, log 가 그대로다.
#[test]
fn unpushed_adr_changes_nothing() {
    let h = home("adr-net");
    h.commit("docs");
    h.with_remote();
    let before = h.documents();
    let bare = h.tmp.0.join("remote.git");
    std::fs::rename(&bare, h.tmp.0.join("away.git")).unwrap();
    let run = h.run(&new_args(&["--author", "u", "--amends", "1"]));
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{run:?}");
    assert_eq!(h.documents(), before);
    std::fs::rename(h.tmp.0.join("away.git"), &bare).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let decisions = h.path(DEC);
        std::fs::set_permissions(&decisions, std::fs::Permissions::from_mode(0o555)).unwrap();
        // 권한을 무시하는 계정(root)은 이 갈래를 만들 수 없다.
        let refused = std::fs::write(decisions.join("probe"), "").is_err();
        let run = refused.then(|| h.run(&new_args(&["--author", "u", "--amends", "1"])));
        std::fs::set_permissions(&decisions, std::fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(run) = run {
            assert_eq!(run.code, 1);
            assert!(run.err.starts_with("멈춤: 이 PC 에 쓸 수 없다: "), "{run:?}");
            assert_eq!(h.documents(), before);
        }
    }
}

/// 다른 PC 가 같은 번호를 먼저 올렸으면 받은 뒤 다음 번호로 매긴다. 색인과 log 에 두 ADR 이 모두 있다.
#[test]
fn the_number_follows_the_remote() {
    let h = home("adr-race");
    h.commit("docs");
    h.with_remote();
    h.other_clone_writes(&dec("0003-theirs.md"), &ADR2.replace("둘째", "남의"));
    let run = h.ok(&new_args(&["--author", "u"]));
    assert!(run.out.starts_with(&format!("ADR-0004 발행: {DEC}/0004-new-one.md, PM 홈에 올림\n")), "{run:?}");
    assert!(h.exists(&dec("0003-theirs.md")));
    assert_eq!(h.on_remote(&dec("0004-new-one.md")), h.read(&dec("0004-new-one.md")));
    assert_eq!(h.on_remote(&dec("README.md")), h.read(&dec("README.md")));
    assert_eq!(h.on_remote(".project_manager/wiki/log/current.md"), h.log());
}

/// 읽기 전용 README 도 바뀐다(git 이 꺼낸 파일처럼 권한은 실행 비트만 이어진다). 링크인 대상 ADR 은 고치지 않고 멈춘다(링크가 가리키는 홈 밖 파일을 쓰지 않는다).
#[cfg(unix)]
#[test]
fn readonly_readme_is_replaced_and_a_symlinked_target_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let h = home("adr-23");
    let readme = h.path(&dec("README.md"));
    std::fs::set_permissions(&readme, std::fs::Permissions::from_mode(0o444)).unwrap();
    let run = h.ok(&new_args(&["--author", "u"]));
    assert!(run.out.starts_with("ADR-0003 발행: "), "{}", run.out);
    assert!(h.read(&dec("README.md")).contains("| [0003](0003-new-one.md) |"));
    let outside = h.tmp.0.join("outside").join("0001-real.md");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::write(&outside, ADR1).unwrap();
    let target = h.path(&dec("0001-first.md"));
    std::fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&outside, &target).unwrap();
    let before = h.documents();
    let run = h.run(&new_args(&["--author", "u", "--amends", "ADR-0001"]));
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("멈춤: 엔진이 고치는 파일이 링크다: .project_manager/wiki/decisions/0001-first.md."), "{run:?}");
    assert_eq!(h.documents(), before);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), ADR1);
}

/// 다른 동작 30 — 모순 범위는 쓰기 전에 모으므로 이 실행이 쓰는 새 ADR·README·log 는 범위에 들지 않는다. 제목에 개정 대상
/// wikilink 를 넣고 다른 참조 문서가 없으면 "참조하는 문서가 없음" 안내다(Python 은 쓴 뒤 모아 세 문서를 안내한다). 같은 홈에서
/// 뒤에 돌린 `contradiction-lint` 는 그 세 문서를 센다.
#[test]
fn advisory_scope_excludes_files_written_by_this_run() {
    let h = home("adr-30");
    h.write(&dec("0002-second.md"), &ADR2.replace("[[ADR-0001]] 을 확장.", "본문."));
    let run = h.ok(&["adr", "new", "--title", "[[ADR-0001]] 개정", "--summary", "s", "--slug", "x", "--author", "u", "--amends", "ADR-0001"]);
    assert!(run.out.ends_with("\n[모순 lint] ADR-0003 개정 대상(ADR-0001)을 참조하는 문서가 없음 — 남은 모순 스코프 없음.\n"), "{}", run.out);
    let after = h.ok(&["adr", "contradiction-lint", "--new-adr", "ADR-0003", "--amends", "ADR-0001"]);
    assert!(after.out.starts_with("[모순 lint] ADR-0003 가 개정한 결정(ADR-0001)을 참조하는 문서 3개 — "), "{}", after.out);
    for path in [".project_manager/wiki/decisions/0003-x.md", ".project_manager/wiki/decisions/README.md", ".project_manager/wiki/log/current.md"] {
        assert!(after.out.contains(&format!("  · {path}  (참조: ADR-0001)\n")), "{path} {}", after.out);
    }
}

/// 다른 동작 24 — 같은 이름의 새 ADR 파일이 이미 있으면 덮어쓰지 않는다. 번호는 `[0-9]*.md` 최대+1 이라 폴더 이름도 센다.
#[test]
fn existing_numbered_entry_is_never_overwritten() {
    let h = home("adr-24");
    std::fs::create_dir_all(h.path(&dec("0003-new-one.md"))).unwrap();
    h.ok(&new_args(&["--author", "u"]));
    assert!(h.path(&dec("0003-new-one.md")).is_dir());
    assert!(h.exists(&dec("0004-new-one.md")));
}

// ── contradiction-lint ──

/// `test_cli_no_targets_is_noop`.
#[test]
fn cli_no_targets_is_noop() {
    let h = LHome::new("cl-noop");
    let run = h.ok(&["adr", "contradiction-lint", "--new-adr", "ADR-0062"]);
    assert_eq!(run.out, "[모순 lint] 개정 대상(--amends/--supersedes) 없음 — 신규 plain 발행은 참조 스코프가 없어 no-op(개정만 남은 모순을 만든다).\n");
}

/// `test_cli_dry_reports_scope` — 범위 줄·재생성 줄(`pm` 표기)·프롬프트(제목 읽음), 표준 출력.
#[test]
fn cli_dry_reports_scope() {
    let h = home("cl-scope");
    ref_docs(&h);
    let run = h.ok(&["adr", "contradiction-lint", "--new-adr", "2", "--amends", "1", "--show-prompt"]);
    let (advisory, prompt) = run.out.split_once("\n\n── LLM 탐지 프롬프트 ──\n").expect("프롬프트 머리");
    assert_eq!(
        advisory,
        "[모순 lint] ADR-0002 가 개정한 결정(ADR-0001)을 참조하는 문서 2개 — 새 결정과 모순되는 남은 서술이 있는지 대조하라(판정=사람·차단 아님):\n  · .project_manager/wiki/decisions/0002-second.md  (참조: ADR-0001)\n  · .project_manager/wiki/raw/note.md  (참조: ADR-0001)\n  탐지 = LLM(기본 dry·미호출). 위 문서를 새 결정과 대조해 남은 모순을 확인하라.\n  프롬프트 재생성: pm adr contradiction-lint --new-adr ADR-0002 --amends ADR-0001 --show-prompt"
    );
    assert!(prompt.contains("둘째 결정") && prompt.contains("NO_CONTRADICTIONS"), "{prompt}");
    assert_eq!(run.err, "");
}

/// 범위 없음 — 없음 글, 프롬프트 없음.
#[test]
fn cli_empty_scope_has_no_prompt() {
    let h = home("cl-empty");
    let run = h.ok(&["adr", "contradiction-lint", "--new-adr", "ADR-0002", "--amends", "ADR-0050", "--show-prompt"]);
    assert_eq!(run.out, "[모순 lint] ADR-0002 개정 대상(ADR-0050)을 참조하는 문서가 없음 — 남은 모순 스코프 없음.\n");
}

/// 다른 동작 5 — 틀린 ID 는 rc 2(`--new-adr`·`--amends` 모두), 쓰기 0.
#[test]
fn bad_ids_are_rejected() {
    let h = home("cl-ids");
    let run = h.run(&["adr", "contradiction-lint", "--new-adr", "2", "--amends", "qq,ADR-x,0001"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.err, "[중단] 개정대상 ID 형식 오류 — ADR id 형식 어긋남: 'qq' (기대 'ADR-NNNN' 또는 정수) (`ADR-NNNN` 또는 숫자만 허용)\n");
    assert_eq!(h.run(&["adr", "contradiction-lint", "--new-adr", "zz", "--amends", "1"]).code, 2);
    // 소문자 접두는 받는다(`adr-1`).
    assert_eq!(h.run(&["adr", "contradiction-lint", "--new-adr", "adr-2", "--amends", "adr-1"]).code, 0);
}

/// 다른 동작 6 — `--new-adr` 파일이 없으면 엔진 오류.
#[test]
fn missing_new_adr_is_engine_error() {
    let h = home("cl-c04");
    ref_docs(&h);
    let run = h.run(&["adr", "contradiction-lint", "--new-adr", "ADR-0099", "--supersedes", "ADR-0001", "--show-prompt"]);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", "[엔진 오류] OS 오류: 새 ADR ADR-0099 파일을 decisions/ 에서 못 찾음\n"));
}

/// 다른 동작 7 — 범위 파일이 UTF-8 이 아니면 엔진 오류(건너뛰지 않는다).
#[test]
fn non_utf8_scope_file_is_engine_error() {
    let h = home("cl-c08");
    h.write_bytes(".project_manager/wiki/raw/bad.md", b"\xff [[ADR-0001]]\n");
    let run = h.run(&["adr", "contradiction-lint", "--new-adr", "ADR-0002", "--amends", "1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] UTF-8 오류: "), "{run:?}");
}

/// 인자 오류는 clap 2(하위 명령 없음, 필수 인자 없음, 고정 값 밖).
#[test]
fn adr_usage_errors_are_clap_errors() {
    let h = LHome::new("adr-usage");
    for args in [&["adr"][..], &["adr", "new", "--slug", "a", "--summary", "s"], &["adr", "new", "--title", "t", "--slug", "s"], &["adr", "new", "--title", "t", "--summary", "s", "--slug", "s", "--scope", "other"], &["adr", "contradiction-lint"]] {
        assert_usage_error(&h.run(args));
    }
}
