//! `pm log add|tail|archive|material` 명령 시험(R5-02 설계 6장·표 2-1·12-2·12-3).
//!
//! Python `test_pm_log.py` 의 옮김·바꿔 옮김 시험과 다른 동작 9·11~15 의 시험, 시간대 셋의 현지 날짜, 핸드오프·완료 기록이 쓴 log
//! 항목을 읽는 왕복 시험이다. 프로세스 안 실행은 언제나 `--home <임시 홈>` 이다.

use crate::common;
use crate::logadr_support;

use logadr_support::*;
use pm_core::log_entries::split_entries;
use std::path::PathBuf;

const ENTRY_A: &str = "## [2026-06-10] ticket | T-0001 첫 작업\n본문 A\n\n";
const ENTRY_B: &str = "## [2026-06-12] handoff | PM 인계 — 한글\n본문 B\n\n";
const ENTRY_C: &str = "## [2026-06-14] lint | board lint clean\n본문 C\n";
const LOG: &str = ".project_manager/wiki/log/current.md";

/// 홈 기준 상대 경로의 이 OS 표시(`str(Path)` 꼴, Windows `\`).
fn os_rel(relative: &str) -> String {
    relative.split('/').collect::<PathBuf>().display().to_string()
}

fn slice_rel(name: &str) -> String {
    format!(".project_manager/wiki/log/archive/{name}")
}

fn home(tag: &str, log: &str) -> LHome {
    let home = LHome::new(tag);
    home.set_log(log);
    home
}

/// 기록 파일 없음 엔진 오류(다른 동작 9).
fn missing_log_error() -> String {
    format!("[엔진 오류] OS 오류: 기록 파일 없음: {}\n", os_rel(LOG))
}

// ── tail ──

/// `test_cmd_tail_prints_last_entry` — 마지막 항목만, 오른쪽 공백을 뗀다.
#[test]
fn cmd_tail_prints_last_entry() {
    let h = home("log-tail", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}  \n\n"));
    let run = h.ok(&["log", "tail"]);
    assert_eq!(run.out, format!("{}\n", ENTRY_C.trim_end()));
    assert_eq!(run.err, "");
}

/// `test_cmd_tail_no_entries`.
#[test]
fn cmd_tail_no_entries() {
    let h = home("log-tail0", "# Project Log\n\n> entry 없음\n");
    assert_eq!(h.ok(&["log", "tail"]).out, "(entry 없음)\n");
}

/// `test_cmd_tail_missing_current` 바꿔 옮김 — 엔진 오류 rc 1(다른 동작 9), 쓰기 0.
#[test]
fn cmd_tail_missing_current_is_engine_error() {
    let h = LHome::new("log-tail-miss");
    std::fs::remove_file(h.path(LOG)).unwrap();
    let before = h.tree();
    let run = h.run(&["log", "tail"]);
    assert_eq!((run.code, run.out.as_str(), run.err), (1, "", missing_log_error()));
    assert_eq!(h.tree(), before);
}

/// UTF-8 아닌 log 는 엔진 오류(Python traceback 끝 줄과 같은 글).
#[test]
fn cmd_tail_non_utf8_is_engine_error() {
    let h = LHome::new("log-tail-bad");
    h.write_bytes(LOG, b"# Project Log\n\n## [2026-01-01] x\n\xff\n");
    let run = h.run(&["log", "tail"]);
    assert_eq!(run.code, 1);
    assert_eq!(run.err, "[엔진 오류] UTF-8 오류: 'utf-8' codec can't decode byte 0xff in position 33: invalid start byte\n");
}

// ── archive ──

/// `test_cmd_archive_seals_old_keeps_recent` — 조각 머리(명령 표기 `pm log archive`, 다른 동작 15)와 남는 바이트.
#[test]
fn cmd_archive_seals_old_keeps_recent() {
    let h = home("log-ar", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--before", "2026-06-13"]);
    let slice = slice_rel("0001-2026-06-10_to_2026-06-12.md");
    assert_eq!(run.out, format!("✓ 2 entry → {} 로 옮겨 확정. current.md 1 entry 유지. (원격이 없어 커밋까지)\n", os_rel(&slice)));
    assert_eq!(
        h.read(&slice),
        format!("# Log archive 0001 (2026-06-10 ~ 2026-06-12)\n\n> `pm log archive --before 2026-06-13` 로 current.md 에서 옮겨 확정. 수정 금지.\n\n{ENTRY_A}{ENTRY_B}")
    );
    assert_eq!(h.log(), format!("{LOG_HEADER}{ENTRY_C}"));
}

/// `test_cmd_archive_preserves_crlf_bytes_in_kept_current` — 조각·남는 log 모두 CRLF 바이트 그대로.
#[test]
fn cmd_archive_preserves_crlf_bytes_in_kept_current() {
    let crlf = |text: &str| text.replace('\n', "\r\n");
    let h = home("log-ar-crlf", &crlf(&format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}")));
    h.ok(&["log", "archive", "--before", "2026-06-13"]);
    assert_eq!(std::fs::read(h.path(LOG)).unwrap(), crlf(&format!("{LOG_HEADER}{ENTRY_C}")).into_bytes());
    assert!(h.read(&slice_rel("0001-2026-06-10_to_2026-06-10.md")).ends_with(&crlf(ENTRY_A)));
}

/// `test_archive_and_append_interleave_preserves_both_writers` 바꿔 옮김 — log 잠금을 쥔 동안 archive 실행 파일은 기다리고, 그동안
/// 덧붙인 항목은 archive 가 읽은 글에 들어 사라지지 않는다.
#[test]
fn archive_and_append_interleave_preserves_both_writers() {
    let h = home("log-ar-race", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    let log = h.path(LOG);
    let appended = "## [2026-08-06] ticket | 동시 append\n본문 D\n";
    let mut child = None;
    pm_infra::log_store::log_write_lock(&log, || {
        let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &h.tmp);
        cmd.arg("--home").arg(&h.root).args(["log", "archive", "--before", "2026-06-13"]).current_dir(&h.root);
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut spawned = cmd.spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(spawned.try_wait().unwrap().is_none(), "잠금을 쥔 동안 archive 가 끝났다");
        pm_infra::log_store::append_log_locked(&log, &format!("\n{appended}")).map_err(pm_core::exit::EngineError::from)?;
        child = Some(spawned);
        Ok(())
    })
    .unwrap();
    let output = child.unwrap().wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let remaining = h.log();
    assert!(remaining.contains(ENTRY_C) && remaining.contains(appended) && !remaining.contains("본문 A"), "{remaining}");
}

/// `test_cmd_archive_cutoff_boundary_is_strict_keeps_on_date`.
#[test]
fn cmd_archive_cutoff_boundary_is_strict_keeps_on_date() {
    let boundary = "## [2026-06-13] update | cutoff 와 같은 날\n본문 경계\n";
    let h = home("log-ar-edge", &format!("{LOG_HEADER}{ENTRY_A}{boundary}"));
    h.ok(&["log", "archive", "--before", "2026-06-13"]);
    let slice = h.read(&slice_rel("0001-2026-06-10_to_2026-06-10.md"));
    assert!(slice.contains("본문 A") && !slice.contains("## [2026-06-13]"));
    assert_eq!(h.log(), format!("{LOG_HEADER}{boundary}"));
}

/// `test_cmd_archive_noop_when_nothing_old` — no-op 글과 쓰기 0(잠금 파일만).
#[test]
fn cmd_archive_noop_when_nothing_old() {
    let h = home("log-ar-noop", &format!("{LOG_HEADER}{ENTRY_B}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--before", "2026-06-01"]);
    assert_eq!(run.out, "옮길 entry 없음 (--before 2026-06-01 미만 entry 0개) — no-op.\n");
    assert!(!h.exists(".project_manager/wiki/log/archive"));
    assert_eq!(h.log(), format!("{LOG_HEADER}{ENTRY_B}{ENTRY_C}"));
}

/// `test_cmd_archive_dry_run_no_write` — 미리보기 글(경로는 이 OS 표시), 조각·log 그대로.
#[test]
fn cmd_archive_dry_run_no_write() {
    let h = home("log-ar-dry", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--before", "2026-06-13", "--dry-run"]);
    assert_eq!(
        run.out,
        format!("[dry-run] {} 로 1 entry 를 옮겨 확정, current.md 는 1 entry 유지.\n", os_rel(&slice_rel("0001-2026-06-10_to_2026-06-10.md")))
    );
    assert!(!h.exists(".project_manager/wiki/log/archive"));
    assert_eq!(h.log(), format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
}

/// `test_cmd_archive_bad_date` — 형식 오류는 rc 1 글(log 확인 전). `20261201` 꼴은 받는다(L15).
#[test]
fn cmd_archive_bad_date() {
    let h = LHome::new("log-ar-bad");
    std::fs::remove_file(h.path(LOG)).unwrap();
    let run = h.run(&["log", "archive", "--before", "2026/06/13"]);
    assert_eq!((run.code, run.err.as_str()), (1, "--before 날짜 형식 오류: '2026/06/13' (YYYY-MM-DD)\n"));
    let h = home("log-ar-compact", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--before", "20260613"]);
    assert!(h.read(&slice_rel("0001-2026-06-10_to_2026-06-10.md")).contains("`pm log archive --before 20260613`"), "{run:?}");
}

/// `test_cmd_archive_missing_current` 바꿔 옮김 — 엔진 오류 rc 1(다른 동작 9).
#[test]
fn cmd_archive_missing_current_is_engine_error() {
    let h = LHome::new("log-ar-miss");
    std::fs::remove_file(h.path(LOG)).unwrap();
    let run = h.run(&["log", "archive", "--before", "2026-06-13"]);
    assert_eq!((run.code, run.err), (1, missing_log_error()));
}

/// `test_cmd_archive_index_increments_with_existing` — 있는 조각 0000·0001(·0003) 뒤 최대 + 1.
#[test]
fn cmd_archive_index_increments_with_existing() {
    let h = home("log-ar-idx", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    for name in ["0000-legacy.md", "0001-old.md", "0003-gap.md"] {
        h.write(&slice_rel(name), "");
    }
    h.ok(&["log", "archive", "--before", "2026-06-13"]);
    assert!(h.exists(&slice_rel("0004-2026-06-10_to_2026-06-10.md")));
}

/// `test_cmd_archive_keep_last_seals_old_keeps_recent`.
#[test]
fn cmd_archive_keep_last_seals_old_keeps_recent() {
    let h = home("log-kl", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--keep-last", "1"]);
    let slice = slice_rel("0001-2026-06-10_to_2026-06-12.md");
    assert_eq!(run.out, format!("✓ 2 entry → {} 로 옮겨 확정. current.md 1 entry 유지. (원격이 없어 커밋까지)\n", os_rel(&slice)));
    assert!(h.read(&slice).contains("> `pm log archive --keep-last 1` 로 current.md 에서 옮겨 확정. 수정 금지."));
    assert_eq!(h.log(), format!("{LOG_HEADER}{ENTRY_C}"));
}

/// 조각 이름은 정렬하지 않은 첫·끝 항목 날짜다(L07, `0001-2026-12-11_to_2026-12-05`).
#[test]
fn archive_slice_name_uses_first_and_last_unsorted() {
    let late = "## [2026-12-11] create | 늦은 날짜 먼저\n\n";
    let early = "## [2026-12-05] fix | 이른 날짜\n\n";
    let h = home("log-kl-order", &format!("{LOG_HEADER}{late}{early}{ENTRY_C}"));
    h.ok(&["log", "archive", "--keep-last", "1"]);
    assert!(h.read(&slice_rel("0001-2026-12-11_to_2026-12-05.md")).starts_with("# Log archive 0001 (2026-12-11 ~ 2026-12-05)\n"));
}

/// `test_cmd_archive_keep_last_noop_when_n_ge_len`.
#[test]
fn cmd_archive_keep_last_noop_when_n_ge_len() {
    let h = home("log-kl-noop", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}"));
    for n in ["3", "99"] {
        let run = h.ok(&["log", "archive", "--keep-last", n]);
        assert_eq!(run.out, format!("옮길 entry 없음 (entry 3개 ≤ --keep-last {n}) — no-op.\n"));
    }
    assert!(!h.exists(".project_manager/wiki/log/archive"));
}

/// `test_cmd_archive_requires_exactly_one_mode` — 둘 다 없으면 rc 1 글, 둘 다면 해석 오류 2.
#[test]
fn cmd_archive_requires_exactly_one_mode() {
    let h = home("log-ar-mode", &format!("{LOG_HEADER}{ENTRY_A}"));
    let run = h.run(&["log", "archive"]);
    assert_eq!(
        (run.code, run.err.as_str()),
        (1, "archive: --before DATE 와 --keep-last N 중 정확히 하나를 지정하세요 (둘 다/둘 다 없음 불가).\n")
    );
    assert_usage_error(&h.run(&["log", "archive", "--before", "2026-06-13", "--keep-last", "2"]));
}

/// `test_cmd_archive_keep_last_lossless_preserves_all_entries`.
#[test]
fn cmd_archive_keep_last_lossless_preserves_all_entries() {
    let h = home("log-kl-loss", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}"));
    h.ok(&["log", "archive", "--keep-last", "2"]);
    let slice = h.read(&slice_rel("0001-2026-06-10_to_2026-06-10.md"));
    let remaining = h.log();
    let (preamble, kept) = split_entries(&remaining);
    let recombined: Vec<&str> = split_entries(&slice).1.iter().chain(&kept).map(|(_, entry)| *entry).collect();
    assert_eq!(recombined, [ENTRY_A, ENTRY_B, ENTRY_C]);
    assert_eq!(preamble, LOG_HEADER);
}

/// `test_cmd_archive_keep_last_index_continues_after_existing`.
#[test]
fn cmd_archive_keep_last_index_continues_after_existing() {
    let h = home("log-kl-idx", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    h.write(&slice_rel("0000-legacy.md"), "");
    h.write(&slice_rel("0001-old.md"), "");
    h.ok(&["log", "archive", "--keep-last", "1"]);
    assert!(h.exists(&slice_rel("0002-2026-06-10_to_2026-06-10.md")));
}

/// `test_cmd_archive_keep_last_dry_run_no_write`.
#[test]
fn cmd_archive_keep_last_dry_run_no_write() {
    let h = home("log-kl-dry", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}"));
    let run = h.ok(&["log", "archive", "--keep-last", "1", "--dry-run"]);
    assert!(run.out.starts_with("[dry-run] "), "{run:?}");
    assert!(!h.exists(".project_manager/wiki/log/archive"));
}

/// 다른 동작 11 — 틀린 항목 날짜와 `--before` 는 날짜를 적은 엔진 오류, 쓰기 0. `--keep-last` 는 날짜를 읽지 않아 된다.
#[test]
fn archive_invalid_entry_date_is_engine_error() {
    let bad = "## [2026-13-45] fix | 틀린 날짜\n\n";
    let h = home("log-ar-baddate", &format!("{LOG_HEADER}{bad}{ENTRY_C}"));
    let before = h.log();
    let run = h.run(&["log", "archive", "--before", "2026-06-13"]);
    assert_eq!((run.code, run.err.as_str()), (1, "[엔진 오류] 값 오류: log 항목 날짜를 읽을 수 없음: '2026-13-45'\n"));
    assert_eq!(h.log(), before);
    assert!(!h.exists(".project_manager/wiki/log/archive"));
    h.ok(&["log", "archive", "--keep-last", "1"]);
    assert!(h.exists(&slice_rel("0001-2026-13-45_to_2026-13-45.md")));
}

/// 보관 폴더 자리가 파일이면 멈추고 바뀐 것이 없다.
#[test]
fn archive_dir_is_a_file_changes_nothing() {
    let h = home("log-ar-file", &format!("{LOG_HEADER}{ENTRY_A}{ENTRY_C}"));
    h.write(".project_manager/wiki/log/archive", "파일");
    let before = h.log();
    let run = h.run(&["log", "archive", "--before", "2026-06-13"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("멈춤: 이 PC 에 쓸 수 없다: "), "{run:?}");
    assert_eq!(h.log(), before);
}

/// 인자 오류(하위 명령 없음, 모르는 하위 명령, 남는 인자, 없앤 하위 명령)는 clap 해석 오류 2.
#[test]
fn log_usage_errors_are_clap_errors() {
    let h = LHome::new("log-usage");
    for args in [&["log"][..], &["log", "migrate"], &["log", "tail", "x"], &["log", "checkpoint", "--task", "t1"], &["log", "snapshot"], &["log", "ctx-guidance", "--level", "warn"]] {
        assert_usage_error(&h.run(args));
    }
}

// ── add ──

/// 항목이 log 끝에 더해지고 그 커밋이 원격에 있다. 이 PC 의 log 에 쓰던 글이 있으면 그 글 뒤에 붙고 함께 올라간다.
#[test]
fn add_appends_an_entry_and_pushes_it() {
    let h = LHome::new("log-add");
    h.with_remote();
    h.set_log(&format!("{LOG_HEADER}쓰던 글\n"));
    let run = h.ok(&["log", "add", "fix", "쿠폰 만료 오류", "만료일을 하루 늦게 읽었다.", "--task", "main"]);
    assert_eq!((run.out.as_str(), run.err.as_str()), ("✓ log 에 적었다: 2026-12-11 fix\n", ""));
    let entry = "\n## [2026-12-11] fix | (task:main) — 쿠폰 만료 오류\n\n만료일을 하루 늦게 읽었다.\n";
    assert_eq!(h.on_remote(LOG), format!("{LOG_HEADER}쓰던 글\n{entry}"));
    assert_eq!(h.on_remote(LOG), h.log());
}

/// `-` 는 표준 입력을 읽고 CRLF 를 LF 로 맞춘다. 글을 주지 않으면 표준 입력에 글이 있어도 읽지 않고 멈춘다.
#[test]
fn add_on_a_home_without_a_remote_does_not_say_pushed() {
    let h = LHome::new("log-add-local");
    let run = h.ok(&["log", "add", "fix", "제목", "글"]);
    assert_eq!(run.out, "✓ log 에 적었다: 2026-12-11 fix (원격이 없어 커밋까지)\n");
}

#[test]
fn add_reads_stdin_only_when_asked() {
    let h = LHome::new("log-add-stdin");
    let run = h.run_bin(&["log", "add", "decide", "제목", "-"], &[], Some("\r\n첫 줄\r\n둘째 `$x`\r\n\r\n".as_bytes()));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(h.log().ends_with("decide | 제목\n\n첫 줄\n둘째 `$x`\n"), "{}", h.log());
    let before = h.log();
    let run = h.run_bin(&["log", "add", "decide", "제목"], &[], Some("읽히면 안 되는 글".as_bytes()));
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("멈춤: "), "{run:?}");
    assert_eq!(h.log(), before);
}

/// 빈 글, UTF-8 이 아닌 표준 입력, 항목 머리가 든 글, 두 줄 제목은 멈추고 log 가 그대로다. 종류가 한 낱말이 아니면 인자 오류다.
#[test]
fn add_refusals_change_nothing() {
    let h = LHome::new("log-add-refuse");
    let before = h.tree();
    for (args, stdin) in [
        (&["log", "add", "fix", "제목", " \n "][..], &b""[..]),
        (&["log", "add", "fix", "제목", "-"], b"\xff\xfe"),
        (&["log", "add", "fix", "제목", "글\n## [2026-12-11] fix | 끼어든 머리\n"], b""),
        (&["log", "add", "fix", "첫 줄\n둘째 줄", "글"], b""),
    ] {
        let run = h.run_bin(args, &[], Some(stdin));
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}: {run:?}");
        assert!(run.err.starts_with("멈춤: "), "{args:?}: {run:?}");
        assert_eq!(h.tree(), before, "{args:?}");
    }
    for kind in ["Fix", "고침", "fix it", ""] {
        assert_usage_error(&h.run(&["log", "add", kind, "제목", "글"]));
    }
}

/// 원격에 닿지 못하면 종료 1 이고 log 가 그대로다. 원격이 앞서 있으면 받은 항목 뒤에 더한다.
#[test]
fn add_with_an_unreachable_or_advanced_remote() {
    let h = LHome::new("log-add-net");
    h.with_remote();
    let before = h.documents();
    let bare = h.tmp.0.join("remote.git");
    let away = h.tmp.0.join("remote-away.git");
    std::fs::rename(&bare, &away).unwrap();
    let run = h.run(&["log", "add", "fix", "제목", "글"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{run:?}");
    assert_eq!(h.documents(), before);
    std::fs::rename(&away, &bare).unwrap();
    h.other_clone_writes(LOG, &format!("{LOG_HEADER}\n## [2026-12-10] fix | 먼저\n\n다른 PC\n"));
    h.ok(&["log", "add", "fix", "나중", "이 PC"]);
    let (first, second) = (h.log().find("| 먼저").unwrap(), h.log().find("| 나중").unwrap());
    assert!(first < second);
    assert_eq!(h.on_remote(LOG), h.log());
}

// ── material ──

fn done_ticket(home: &LHome, id: &str, completed: &str) {
    home.write(
        &format!(".project_manager/board/tickets/done/{id}-t.md"),
        &format!("---\nid: {id}\ntitle: 제목 {id}\nstatus: done\ncompleted_at: '{completed}'\n---\n# {id}\n\n## 목표\n새 명령 신설.\n\n## 결정\n- 기본값\n\n## 완료 조건 (Definition of Done)\n- [ ] 출하\n"),
    );
}

/// 앞 판의 커밋 뒤에 끝난 티켓만 내고 아무것도 바꾸지 않는다. 코드 저장소나 커밋을 찾지 못하면 까닭을 낸다.
#[test]
fn material_lists_tickets_finished_after_the_commit() {
    let h = LHome::new("log-material");
    done_ticket(&h, "T-0007", "2099-01-01T00:00:00+00:00");
    done_ticket(&h, "T-0008", "2000-01-01T00:00:00+00:00");
    let refused = |conf: &str, since: &str, text: &str| {
        h.write(".project_manager/local.conf", conf);
        let run = h.run(&["log", "material", "--since", since]);
        assert!(run.code == 1 && run.out.is_empty() && run.err.starts_with(&format!("오류: log material 실패: {text}")), "{conf}: {}", run.err);
    };
    refused("", "HEAD", "코드 체크아웃을 해소하지 못했습니다 — ");
    refused("upstream.path=nope\n", "HEAD", "코드 체크아웃이 로컬 디렉터리가 아닙니다: nope — ");
    refused(&format!("upstream.path={}\n", h.root.display()), "no-such-rev", "rev 를 해소하지 못했습니다: no-such-rev (체크아웃 ");
    let before = h.documents();
    let run = h.ok(&["log", "material", "--since", "HEAD"]);
    assert!(run.out.starts_with("## T-0007 — 제목 T-0007\n- 완료: 2099-01-01T00:00:00+00:00\n") && !run.out.contains("T-0008"), "{}", run.out);
    assert_eq!(h.documents(), before);
    std::fs::remove_file(h.path(".project_manager/board/tickets/done/T-0007-t.md")).unwrap();
    assert_eq!(h.ok(&["log", "material", "--since", "HEAD"]).out, "HEAD 뒤에 끝난 티켓이 없다\n");
}

/// `upstream.path` 가 `.git` 이 없는 작업 폴더면 위 폴더(PM 홈)의 커밋 시각을 쓰지 않고 멈춘다.
#[test]
fn material_refuses_a_slot_without_git() {
    let lab = crate::session_support::SessionLab::new("log-material-slot");
    let conf = lab.home.join(".project_manager/local.conf");
    std::fs::write(&conf, format!("upstream.path={}\n", lab.slot().display())).unwrap();
    std::fs::remove_file(lab.slot().join(".git")).unwrap();
    let run = lab.pm(None, &["log", "material", "--since", "HEAD"]).run.unwrap();
    assert!(run.code == 1 && run.err.starts_with("[엔진 오류] "), "{}", run.err);
}
