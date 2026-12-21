//! `pm handoff` 명령 시험(설계 18.2절의 pm-cli 몫과 19.1절의 새 시험).
//!
//! 시험 홈은 `tests/slot_home` 의 홈 B(board 가 따로 git 저장소이고 원격이 있다) 위에 홈 뿌리를 git 저장소로 만들고 board 를
//! submodule 로 둔다. 저장소 `code` 를 등록하고 task `t1` 이 슬롯 `work/code_1`(브랜치 `t1`)을 빌린다. log·pm_state 는 설계 측정
//! 홈의 처음 바이트(`handoff_measured`)이고, board 에 `t1` 이 claim 한 티켓 둘(T-0002·T-0004)이 있다.
//!
//! 출력·파일 바이트를 보는 시험은 프로세스 안 `pm_cli::main_with` 에 고정 시계(2026-12-11T02:30:00Z, 현지 +09:00)를 넣어 돌린다.
//! 시간대 시험(`local_date_follows_tz`)만 실행 파일을 `TZ` 를 바꿔 띄운다. Python 을 띄우지 않는다.

use crate::common;
use crate::handoff_measured;
use crate::slot_home;

use common::{engine_env, Run};
use handoff_measured::*;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use slot_home::{Layout, SlotHome};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const TASK: &str = "t1";
const SLOT: &str = "work/code_1";
const LOG: &str = ".project_manager/wiki/log/current.md";
const DASHBOARD: &str = ".project_manager/wiki/log/dashboard.md";
const STATE: &str = ".project_manager/.local/tasks/t1/pm_state.md";
const LEASES: &str = ".project_manager/.local/worktree-leases.json";
const RAW: &str = ".project_manager/.local/raw_outputs.json";
const PLAYBOOK: &str = include_str!("../../../templates/codex/.project_manager/wiki/pm_playbook.md");
const HOME_GITIGNORE: &str = ".project_manager/.local/\nwork/\n.repos/\n.project_manager/wiki/log/dashboard.md\n";
/// 측정 시각 2026-12-11T02:30:00Z.
const MEASURED_AT: UtcInstant = UtcInstant { secs: 1_796_956_200, micros: 0 };
/// 서울(+09:00).
const SEOUL: i32 = 9 * 3600;

/// 고정 시계.
struct Fixed {
    at: UtcInstant,
    offset: i32,
}

impl Clock for Fixed {
    fn now(&self) -> UtcInstant {
        self.at
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, pm_core::exit::EngineError> {
        Ok(self.offset)
    }
}

const CLOCK: Fixed = Fixed { at: MEASURED_AT, offset: SEOUL };

/// 여러 곳에서 같은 버퍼에 쓰는 출력.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn real_git(real: RealGit<'_>) -> Box<dyn GitRunner + '_> {
    Box::new(real)
}

/// 기록 파일(log·대시보드·pm_state·대여 기록) 글과 `.local` 의 잠금 파일 이름.
type Snapshot = (Vec<Option<String>>, Vec<String>);

struct H {
    s: SlotHome,
}

impl H {
    /// 측정 홈과 같은 꼴의 홈(커밋까지 한 상태).
    fn new(tag: &str) -> H {
        let s = SlotHome::new(tag, Layout::B);
        s.registered("code");
        s.task(TASK);
        s.ok(&["config", "worktree", "add", "code", "--task", TASK, "--user-ack", "code"]);
        s.ok(&["config", "task", "branch", TASK, "code_1", TASK, "--from", "main"]);
        let h = H { s };
        h.write(LOG, INITIAL_LOG);
        h.write(STATE, INITIAL_STATE);
        h.write(".project_manager/wiki/pm_playbook.md", PLAYBOOK);
        h.write(".gitignore", HOME_GITIGNORE);
        // `repo add` 가 bare 에 보호 훅 폴더를 이으므로(R7-06) 슬롯의 검증 기록 자리는 그 꼴의 뿌리(이 홈)다. 뿌리에 홈 표지가 있어야
        // 기록 자리가 무효가 아니다(설치된 홈에는 늘 있다).
        h.write(".project_manager/install.json", "{}");
        for (id, owner) in [("T-0002", "u/t1"), ("T-0004", "u/t1"), ("T-0003", "u/other")] {
            h.write(
                &format!(".project_manager/board/tickets/claimed/{id}-x.md"),
                &format!("---\nid: {id}\ntitle: x\nstatus: claimed\nclaimed_by: {owner}\n---\n\n본문\n"),
            );
        }
        let board = h.s.board();
        h.s.git(&board, &["add", "-A"]);
        h.s.git(&board, &["commit", "-q", "-m", "claims"]);
        h.s.git(&board, &["push", "-q"]);
        let root = h.root().to_path_buf();
        let remote = h.s.git(&board, &["remote", "get-url", "origin"]);
        h.s.git(&root, &["init", "-q"]);
        h.s.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        h.s.git(&root, &["submodule", "add", "-q", remote.trim(), ".project_manager/board"]);
        h.s.git(&root, &["add", "-A"]);
        h.s.git(&root, &["commit", "-q", "-m", "home"]);
        h
    }

    fn root(&self) -> &Path {
        &self.s.home
    }

    /// 홈 아래 `relative`(`/` 로 나눈 상대 경로) — 마디마다 붙여 엔진이 만드는 경로와 같은 글이 된다(Windows 구분자 `\`).
    fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').fold(self.root().to_path_buf(), |path, part| path.join(part))
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }

    fn slot(&self) -> PathBuf {
        self.path(SLOT)
    }

    fn commit(&self) {
        let root = self.root().to_path_buf();
        self.s.git(&root, &["add", "-A"]);
        self.s.git(&root, &["commit", "-q", "--allow-empty", "-m", "c"]);
    }

    /// log 만 커밋한다(추적 안 하는 파일은 그대로 둔다).
    fn commit_log(&self) {
        let root = self.root().to_path_buf();
        self.s.git(&root, &["add", LOG]);
        self.s.git(&root, &["commit", "-q", "-m", "log"]);
    }

    fn snapshot(&self) -> Snapshot {
        let bytes = [LOG, DASHBOARD, STATE, LEASES]
            .iter()
            .map(|relative| std::fs::read(self.path(relative)).ok().map(|bytes| String::from_utf8(bytes).unwrap()))
            .collect();
        let mut locks: Vec<String> = std::fs::read_dir(self.path(".project_manager/.local"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".lock"))
            .collect();
        locks.sort();
        (bytes, locks)
    }

    /// 대여 기록의 한 행을 고친다 — `list` 는 `leases`·`tasks`, `key`·`name` 은 그 행을 찾는 칸과 값.
    fn edit_row(&self, list: &str, key: &str, name: &str, edit: impl FnOnce(&mut Vec<(String, JValue)>)) {
        let mut records = loads(&self.read(LEASES)).unwrap();
        let JValue::Obj(top) = &mut records else { panic!("대여 기록은 객체") };
        let (_, JValue::Arr(rows)) = top.iter_mut().find(|(k, _)| k == list).expect("목록") else { panic!("목록은 배열") };
        let row = rows.iter_mut().find(|row| row.get(key).and_then(JValue::as_str) == Some(name)).expect("행");
        let JValue::Obj(fields) = row else { panic!("행은 객체") };
        edit(fields);
        std::fs::write(self.path(LEASES), format!("{}\n", dumps(&records, JsonLayout::Indent2))).unwrap();
    }

    fn set_field(fields: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
        match fields.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => fields.push((key.to_string(), value)),
        }
    }

    /// 기록 파일과 잠금 파일 목록이 `before` 와 같다(다르면 다른 자리만 보인다).
    fn assert_unchanged(&self, before: &Snapshot) {
        let after = self.snapshot();
        for (index, name) in [LOG, DASHBOARD, STATE, LEASES].iter().enumerate() {
            assert!(after.0[index] == before.0[index], "{name} 이 바뀌었다:\n{:?}\n→\n{:?}", before.0[index], after.0[index]);
        }
        assert_eq!(after.1, before.1, "잠금 파일 목록");
    }

    /// 실제 실행이 raw 기록 잠금을 잡은 뒤 멈춘 경우 — 기록 파일은 그대로이고 잠금 파일은 raw 기록 잠금 하나만 더해진다.
    fn assert_unchanged_but_raw_lock(&self, before: &Snapshot) {
        let mut expected = before.clone();
        expected.1.push("raw_outputs.json.lock".into());
        expected.1.sort();
        self.assert_unchanged(&expected);
    }

    /// task 행의 session 칸을 연다(부트스트랩이 세션을 연 상태).
    fn open_session(&self, session: &str) {
        self.edit_row("tasks", "name", TASK, |fields| {
            H::set_field(fields, "session", JValue::Str(session.into()));
            fields.retain(|(key, _)| key != "closed_session");
        });
    }

    /// 슬롯 행 고치기.
    fn edit_slot(&self, slot: &str, edit: impl FnOnce(&mut Vec<(String, JValue)>)) {
        self.edit_row("leases", "slot", slot, edit);
    }

    /// 둘째 슬롯 `work/code_2`(브랜치 main, 상태 기록 있음)를 같은 task 로 빌린다.
    fn second_slot(&self) -> PathBuf {
        self.s.ok(&["config", "worktree", "add", "code", "--task", TASK, "--user-ack", "code"]);
        self.s.slot("work/code_2")
    }

    /// 슬롯 저장소에 빈 커밋 하나(head 전진 = 바뀐 슬롯).
    fn advance(&self, tree: &Path) {
        self.s.git(tree, &["commit", "-q", "--allow-empty", "-m", "advance"]);
    }

    /// 슬롯 저장소에 파일들을 커밋한다.
    fn commit_files(&self, tree: &Path, files: &[&str]) {
        for file in files {
            let path = tree.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x\n").unwrap();
        }
        self.s.git(tree, &["add", "-A"]);
        self.s.git(tree, &["commit", "-q", "-m", "files"]);
    }

    fn head8(&self, tree: &Path) -> String {
        self.s.git(tree, &["rev-parse", "HEAD"])[..8].to_string()
    }

    /// 가짜 검증 명령(종료 코드 `rc`)을 만들고 저장소 `code` 의 검증 값으로 둔다. 명령 글을 돌려준다.
    fn verify_command(&self, rc: i32) -> String {
        let folder = self.s.tmp.0.join("fake");
        std::fs::create_dir_all(&folder).unwrap();
        #[cfg(unix)]
        let path = {
            let path = folder.join(format!("exit{rc}"));
            common::fake_exec::write_executable(&path, &format!("#!/bin/sh\nexit {rc}\n"));
            path
        };
        #[cfg(windows)]
        let path = {
            let path = folder.join(format!("exit{rc}.cmd"));
            std::fs::write(&path, format!("@echo off\r\nexit /b {rc}\r\n")).unwrap();
            path
        };
        let command = path.to_str().unwrap().to_string();
        self.set_verify("code", &command);
        command
    }

    /// `pm config verify <target> "command: <명령>"`.
    fn set_verify(&self, target: &str, command: &str) {
        self.s.ok(&["config", "verify", target, &format!("command: {command}")]);
    }

    /// raw 출력 기록 — 미마감 `unfinished` 개(rec00…)와 마감 `finished` 개(rec100…).
    fn raw_records(&self, unfinished: usize, finished: usize) -> PathBuf {
        let row = |index: usize, done: bool| {
            let mut fields = vec![
                ("id".to_string(), JValue::Str(format!("rec{index:02}"))),
                ("surface".to_string(), JValue::Str("delegate".into())),
                ("harness".to_string(), JValue::Str("codex".into())),
                ("model".to_string(), JValue::Str("gpt-x".into())),
                ("role".to_string(), JValue::Str("developer".into())),
                ("attempt".to_string(), JValue::Str("primary".into())),
                ("started_at".to_string(), JValue::Str(format!("2026-08-0{}T01:02:03.000000+00:00", index % 8 + 1))),
                ("raw_path".to_string(), JValue::Str(format!("/tmp/raw/pm_delegate_codex_{index}.txt"))),
            ];
            if done {
                fields.push(("finished_at".to_string(), JValue::Str("2026-08-08T01:03:03.000000+00:00".into())));
                fields.push(("rc".to_string(), JValue::Int(0)));
            }
            JValue::Obj(fields)
        };
        let rows: Vec<JValue> = (0..unfinished).map(|i| row(i, false)).chain((0..finished).map(|i| row(100 + i, true))).collect();
        let records = JValue::Obj(vec![("version".into(), JValue::Int(1)), ("records".into(), JValue::Arr(rows))]);
        self.write(RAW, &dumps(&records, JsonLayout::OneLine));
        self.path(RAW)
    }

    fn env(&self, extra: &[(&str, &str)]) -> Env {
        let mut pairs: Vec<(String, OsString)> =
            engine_env(&self.s.tmp).iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_os_string())).collect();
        pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), OsString::from(v))));
        Env::from_pairs(pairs)
    }

    /// 프로세스 안에서 `pm --home <홈> handoff <args…>`(고정 시계, 홈 뿌리 cwd).
    fn run(&self, args: &[&str]) -> Run {
        self.run_in(self.root(), args, &[], &CLOCK, true)
    }

    fn run_in(&self, cwd: &Path, args: &[&str], extra: &[(&str, &str)], clock: &dyn Clock, with_home: bool) -> Run {
        let (stdout, stderr) = (Shared::default(), Shared::default());
        let sink = |shared: &Shared| Sink { writer: Box::new(shared.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&stdout), sink(&stderr));
        let mut argv: Vec<OsString> = vec!["pm".into()];
        if with_home {
            argv.extend(["--home".into(), self.root().as_os_str().to_os_string()]);
        }
        argv.push("handoff".into());
        argv.extend(args.iter().map(OsString::from));
        let env = self.env(extra);
        let code = pm_cli::main_with(argv, cwd, &env, &out, pm_cli::Input::closed(), clock, &real_git);
        out.flush();
        // `ExitCode` 는 값을 내주지 않는다 — 디버그 글(`ExitCode(unix_exit_status(1))` 따위)의 숫자만 읽는다.
        let code = format!("{code:?}").chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
        Run { code, out: stdout.text(), err: stderr.text() }
    }

    /// 실제 실행 한 번(종료 코드 0 이어야 한다).
    fn ok(&self, args: &[&str]) -> Run {
        let run = self.run(args);
        assert_eq!(run.code, 0, "pm handoff {args:?}\n{}{}", run.out, run.err);
        run
    }

    /// 측정 바이트(Linux 에서 잰 Python 출력)의 경로 줄을 이 OS 의 경로 글로 — Python 은 그 자리를 `str(Path)` 로 적어 Windows 는
    /// `{홈}\.project_manager\.local\raw_outputs.json` 꼴이다. Unix 는 글이 그대로다.
    fn measured(&self, text: &str) -> String {
        [RAW, DASHBOARD].iter().fold(text.to_string(), |text, relative| {
            text.replace(&format!("{{홈}}/{relative}"), &self.placeholders(&self.path(relative).display().to_string()))
        })
    }

    /// 홈 경로를 `{홈}` 으로, 슬롯 HEAD 를 `{HEAD}` 로.
    fn placeholders(&self, text: &str) -> String {
        let head = self.s.git(&self.slot(), &["rev-parse", "HEAD"]);
        text.replace(&self.root().display().to_string(), "{홈}").replace(head.trim(), "{HEAD}")
    }
}

const REAL: [&str; 4] = ["--task", "t1", "--user-ack", "t1"];
const DRY: [&str; 3] = ["--task", "t1", "--dry-run"];

// ── 측정 바이트 (설계 표 19-1) ──

/// I1·I8: c01 출력 바이트, 홈 파일 바이트·잠금 파일 목록 그대로.
#[test]
fn dry_run_writes_nothing_and_matches_measured_bytes() {
    let h = H::new("ho-c01");
    let before = h.snapshot();
    let run = h.run(&DRY);
    assert_eq!((run.code, run.err.as_str()), (0, ""));
    assert_eq!(h.placeholders(&run.out), h.measured(C01_STDOUT));
    h.assert_unchanged(&before);
}

/// I8: c02 출력 바이트(명령 표기 D15), log·대시보드·pm_state 바이트, `recorded_at` 의 현지 오프셋, 잠금 파일 둘 생김.
#[test]
fn real_run_matches_measured_bytes() {
    let h = H::new("ho-c02");
    let (_, locks_before) = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
    assert_eq!(h.placeholders(&run.out), h.measured(C02_STDOUT));
    assert_eq!(h.read(LOG), C02_LOG);
    assert_eq!(h.read(DASHBOARD), C02_DASHBOARD);
    assert_eq!(h.read(STATE), C02_STATE);
    assert!(h.read(LEASES).contains("\"recorded_at\": \"2026-12-11T11:30:00+09:00\""), "{}", h.read(LEASES));
    let (_, locks_after) = h.snapshot();
    let added: Vec<&String> = locks_after.iter().filter(|name| !locks_before.contains(name)).collect();
    assert_eq!(added.len(), 2, "{locks_before:?} → {locks_after:?}");
}

/// c03: 커밋하지 않고 다시 실행하면 log 변경으로 막힌다(종료 코드 1, 쓰기 0, 측정 표준 오류 그대로).
#[test]
fn rerun_without_commit_is_blocked() {
    let h = H::new("ho-c03");
    h.ok(&REAL);
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    h.assert_unchanged(&before);
    assert!(h.placeholders(&run.out).ends_with("  남은 미커밋 변경 1건 (판정 트리 3개):\n  ▷ {홈} — 1건:\n    .project_manager/wiki/log/current.md\n"));
    assert_eq!(
        run.err,
        "\n[중단] 핸드오프 시작 시점에 남은 미커밋 변경 1건 — 핸드오프 불가. 세션 산출물을 먼저 커밋하라(티켓 산출은 티켓별 커밋이 관례). \
의도적으로 두고 나간다면 `--ack-dirty \"<사유>\"` 로 사유를 남겨라. log/current.md·pm_state.md 어떤 것도 건드리지 않는다.\n"
    );
}

/// I5(c04): 커밋 뒤 같은 차수 다시 실행은 log·대시보드·pm_state 바이트가 같다.
#[test]
fn same_number_rerun_keeps_bytes() {
    let h = H::new("ho-c04");
    h.ok(&REAL);
    h.commit();
    let files = |h: &H| (h.read(LOG), h.read(DASHBOARD), h.read(STATE));
    let first = files(&h);
    let run = h.ok(&REAL);
    assert!(run.out.contains("[모드] 같은 차수(1) 재실행 — entry 갱신·윈도 shift 생략"));
    assert_eq!(files(&h), first);
}

/// 2~5차 순환 — 구간은 최근 셋(3·4·5차)과 "이전 차" 줄, log 항목 다섯, 대시보드 5차.
#[test]
fn five_cycles_window_and_entries() {
    let h = H::new("ho-five");
    h.ok(&REAL);
    for number in 2..=5 {
        h.commit();
        h.open_session(&format!("sess-{number}"));
        let run = h.ok(&REAL);
        assert!(run.out.contains(&format!("[완료] PM {number}차 핸드오프 자동화 완료.")), "{}", run.out);
    }
    let state = h.read(STATE);
    assert!([3, 4, 5].iter().all(|n| state.contains(&format!("  - **{n}차** (2026-12-11 · task t1 세션 핸드오프)"))), "{state}");
    assert!(!state.contains("**2차**") && state.contains("이전 차 (PM 1차~2차)"), "{state}");
    let log = h.read(LOG);
    assert_eq!((1..=5).filter(|n| log.contains(&format!("handoff | PM {n}차 (task:t1)"))).count(), 5);
    assert!(h.read(DASHBOARD).contains("- 차수: PM 5차 (2026-12-11)"));
}

/// 오늘의 UTC 날짜에 `hours` 를 더한 날짜(YYYY-MM-DD).
fn shifted_date(hours: i64) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + hours * 3600;
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// 실행 파일을 `TZ=XXX-14`(UTC+14)·`XXX+11`(UTC-11)로 띄우면 log 머리·대시보드·pm_state·프롬프트 꼬리가 같은 현지 날짜다.
#[test]
fn local_date_follows_tz() {
    for (tz, hours) in [("XXX-14", 14), ("XXX+11", -11)] {
        let h = H::new("ho-tz");
        let before = shifted_date(hours);
        let args: Vec<&str> = std::iter::once("handoff").chain(REAL).collect();
        let run = h.s.pm_env(&args, &[("TZ", tz)]);
        let after = shifted_date(hours);
        assert_eq!(run.code, 0, "{tz}\n{}{}", run.out, run.err);
        let date = if run.out.contains(&format!("[참고] 날짜: {before},")) { before } else { after };
        assert!(run.out.contains(&format!("[참고] 날짜: {date}, 세션 요약:")), "{tz}: {}", run.out);
        assert!(h.read(LOG).contains(&format!("## [{date}] handoff | PM 1차 (task:t1)")), "{tz}");
        assert!(h.read(DASHBOARD).contains(&format!("- 차수: PM 1차 ({date})")), "{tz}");
        assert!(h.read(STATE).contains(&format!("  - **1차** ({date} · task t1 세션 핸드오프)")), "{tz}");
    }
}

/// D1(K1 안 B): 대여 행은 있고 폴더가 없는 슬롯은 판정 트리에서 빠지고 폴더 없음 줄이 나온다(PM 홈을 대신 보지 않는다).
#[test]
fn missing_slot_folder_is_reported_not_substituted() {
    let h = H::new("ho-gone");
    std::fs::rename(h.slot(), h.s.tmp.0.join("moved")).unwrap();
    let run = h.ok(&REAL);
    let slot = h.slot().display().to_string();
    assert!(
        run.out.contains(&format!(
            "  · 슬롯 'work/code_1' 의 폴더가 없다 ({slot}) — 커밋 안 한 변경을 볼 작업 트리가 없다.\n  ✓ clean — 미커밋/untracked 없음 (판정 트리 2개).\n"
        )),
        "{}",
        run.out
    );
    assert!(run.err.is_empty(), "PM 홈을 대신 쓴다는 경고가 없다: {}", run.err);
}

/// I2(D3·D4): 플레이북이 없거나 raw 기록이 깨지면 첫 쓰기 전 엔진 오류다.
#[test]
fn playbook_missing_and_raw_corrupt_stop_before_writes() {
    let h = H::new("ho-play");
    std::fs::remove_file(h.path(".project_manager/wiki/pm_playbook.md")).unwrap();
    h.commit();
    h.open_session("s");
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("FileNotFoundError") && run.err.contains("pm_playbook.md"), "{}", run.err);
    h.assert_unchanged(&before);
    assert!(!run.out.contains("[세션]"));

    let h = H::new("ho-rawbad");
    h.write(RAW, "{not json");
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    h.assert_unchanged_but_raw_lock(&before);
    assert!(!run.out.contains("미마감 raw 없음") && !run.out.contains("[세션]"));
}

/// I2(D6·D7): pm_state 가 없으면 실제 실행도 `[중단]` 1, log 가 없으면 엔진 오류 — 둘 다 쓰기 0.
#[test]
fn pm_state_missing_and_log_missing_stop_before_writes() {
    let h = H::new("ho-nostate");
    std::fs::remove_file(h.path(STATE)).unwrap();
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.contains(&format!("[중단] task pm_state가 없다: {}", h.path(STATE).display())), "{}", run.err);
    h.assert_unchanged(&before);

    let h = H::new("ho-nolog");
    std::fs::remove_file(h.path(LOG)).unwrap();
    h.commit();
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    // 홈 기준 경로는 `str(Path)` 꼴이라 이 OS 의 구분자로 적힌다(Python `_rel_to_repo` 와 같다).
    let missing = format!("FileNotFoundError: 기록 파일 없음: {}", LOG.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(run.err.contains(&missing), "{}", run.err);
    h.assert_unchanged(&before);
}

/// I1(D14): raw 기록이 있어도 미리보기는 잠금 파일을 만들지 않는다.
#[test]
fn dry_run_with_raw_records_creates_no_lock() {
    let h = H::new("ho-rawlock");
    h.raw_records(2, 1);
    let before = h.snapshot();
    let all = |h: &H| std::fs::read_dir(h.path(".project_manager/.local")).unwrap().count();
    let entries = all(&h);
    let run = h.run(&DRY);
    assert_eq!(run.code, 0);
    assert!(run.out.contains("⚠ 미마감 raw 2건"));
    h.assert_unchanged(&before);
    assert_eq!(all(&h), entries, "미리보기가 `.local` 에 파일을 더했다");
}

fn assert_clap_usage(run: &Run) {
    assert_eq!(run.code, 2, "{}{}", run.out, run.err);
    assert!(run.out.is_empty());
    assert!(run.err.starts_with("error: ") && run.err.trim_end().ends_with("For more information, try '--help'."), "{}", run.err);
}

#[test]
fn unknown_argument_is_usage_error() {
    let h = H::new("ho-unknown");
    let before = h.snapshot();
    let run = h.run(&["--task", "t1", "--repo", "code"]);
    assert_clap_usage(&run);
    h.assert_unchanged(&before);
}

#[test]
fn invalid_task_name_is_clap_usage_error() {
    let h = H::new("ho-badname");
    let run = h.run(&["--task", "../evil", "--user-ack", "../evil"]);
    assert_clap_usage(&run);
    assert!(run.err.contains("--task 이름 '../evil' 이(가) 부적합 — "), "{}", run.err);
}

/// e35: codex 세션 환경이면 트리거와 손으로 할 일의 스킬 표기가 `$` 다.
#[test]
fn codex_env_uses_dollar_notation() {
    let h = H::new("ho-codex");
    let run = h.run_in(h.root(), &DRY, &[("CODEX_THREAD_ID", "th-1")], &CLOCK, true);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("```\n$pm-bootstrap --task t1\n```"), "{}", run.out);
    assert!(run.out.contains("board/git/log 대량 재열거 금지($pm-bootstrap 라이브)."));
    assert!(!run.out.contains("/pm-bootstrap --task"));
}

// ── test_handoff_bootstrap_verify ──

/// 바꿔 옮김: red 기록이어도 막지 않고 검증 줄에 red 를 적는다. 고친 뒤 같은 차수 재실행은 줄 하나를 그 시점 상태로 바꾼다.
#[test]
fn handoff_red_record_does_not_block_and_rerun_replaces_the_line() {
    let h = H::new("ho-red");
    let fail = h.verify_command(3);
    h.advance(&h.slot());
    assert_eq!(h.s.pm(&["board", "regression", "run", "--task", TASK]).code, 1);
    let red = format!("`{fail}` (출처: 저장소) red (rc=3) @ {}", h.head8(&h.slot()));
    h.commit();
    let run = h.ok(&REAL);
    assert!(run.out.contains(&format!("  · work/code_1 검증: {red}\n")), "{}", run.out);
    assert!(h.read(LOG).contains(&format!("\n- 검증: work/code_1 {red}\n")));

    let pass = h.verify_command(0);
    h.advance(&h.slot());
    assert_eq!(h.s.pm(&["board", "regression", "run", "--task", TASK]).code, 0);
    h.commit();
    let run = h.ok(&REAL);
    assert!(run.out.contains("같은 차수"));
    let green = format!("- 검증: work/code_1 `{pass}` (출처: 저장소) green @ {}", h.head8(&h.slot()));
    let lines: Vec<&str> = h.read(LOG).lines().filter(|line| line.starts_with("- 검증: work/code_1")).map(str::to_owned).collect::<Vec<_>>().leak().iter().map(String::as_str).collect();
    assert_eq!(lines, [green.as_str()]);
}

/// 바꿔 옮김(K1 안 B): 정하지 않음 슬롯과 폴더 없는 바뀐 슬롯도 막지 않는다 — 폴더 없는 슬롯은 폴더 없음 줄과 그 검증 상태.
#[test]
fn handoff_unset_slot_and_missing_folder_do_not_block() {
    let h = H::new("ho-unset");
    let second = h.second_slot();
    h.s.ok(&["config", "task", "branch", TASK, "code_2", "t1-b", "--from", "main"]);
    let pass = h.verify_command(0);
    h.s.ok(&["config", "verify", "code", "none"]);
    h.set_verify("work/code_2", &pass);
    h.advance(&h.slot());
    h.advance(&second);
    let regression = h.s.pm(&["board", "regression", "run", "--task", TASK, "--repo", "code", "--slot", "2"]);
    assert_eq!(regression.code, 0, "{}{}", regression.out, regression.err);
    std::fs::rename(&second, h.s.tmp.0.join("moved")).unwrap();
    h.commit();
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · work/code_1 검증: 없음 (출처: 저장소)\n"), "{}", run.out);
    assert!(run.out.contains("  · 슬롯 'work/code_2' 의 폴더가 없다"), "{}", run.out);
    let tree = h.path("work/code_2").display().to_string();
    assert!(run.out.contains(&format!("  · work/code_2 검증: `{pass}` (출처: 슬롯) stale({tree} 의 HEAD 해소 실패)\n")), "{}", run.out);
}

#[test]
fn handoff_dry_run_previews_the_same_line_without_writing() {
    let h = H::new("ho-vdry");
    h.s.ok(&["config", "verify", "code", "none"]);
    h.advance(&h.slot());
    h.commit();
    let before = h.snapshot();
    let run = h.run(&DRY);
    assert!(run.out.contains("  - 검증: work/code_1 없음 (출처: 저장소)\n"), "{}", run.out);
    h.assert_unchanged(&before);
}

/// 대여 행 `"verify": "user"` — `[1/7]` 에서 `[중단]` 1, log·대시보드 그대로.
#[test]
fn handoff_stored_notation_error_stops_before_the_first_write() {
    let h = H::new("ho-vbad");
    h.edit_slot(SLOT, |fields| H::set_field(fields, "verify", JValue::Str("user".into())));
    h.advance(&h.slot());
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("[중단] work/code_1 의 슬롯 값 'user'"), "{}", run.err);
    assert!(run.err.contains("log/current.md·pm_state.md 어떤 것도 건드리지 않는다"));
    h.assert_unchanged(&before);
}

// ── test_handoff_trigger ──

#[test]
fn interactive_main_unresolved_identity_is_rc1() {
    let h = H::new("ho-unres");
    h.s.task("t2");
    let before = h.snapshot();
    let run = h.run(&["--user-ack", "t1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] 핸드오프 대상 task 미해소 (정체성 미해소) — "), "{}", run.err);
    h.assert_unchanged(&before);
}

#[test]
fn interactive_run_prompt_goes_to_stdout_not_log() {
    let h = H::new("ho-prompt");
    let run = h.ok(&REAL);
    assert!(run.out.contains("=== 인계 프롬프트 (PM 1차 → 다음 PM 세션) ==="));
    assert!(!h.read(LOG).contains("=== 인계 프롬프트"));
}

// ── test_pm_handoff ──

#[test]
fn run_task_mode_emits_task_trigger() {
    let h = H::new("ho-trig");
    assert!(h.run(&DRY).out.contains("/pm-bootstrap --task t1"));
}

/// 등록 task 를 내놓는 두 정체성 층(현재 폴더의 대여 행, 단일 활성 task)이 핸드오프 대상이 된다.
#[test]
fn registered_identity_sources_enter_task_mode() {
    let h = H::new("ho-ident");
    let run = h.run(&["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("[pm_handoff] 정체성 자동 해소: task=t1 (단일 활성 task; pm_log 공유 체인)\n"), "{}", run.out);
    h.s.task("t2");
    let run = h.run_in(&h.slot(), &["--dry-run"], &[], &CLOCK, true);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("[pm_handoff] 정체성 자동 해소: task=t1 (cwd→lease; pm_log 공유 체인)\n"), "{}", run.out);
}

/// 부적합 이름 열 개는 해석 오류 2 이고 아무것도 쓰지 않는다.
#[test]
fn main_task_traversal_rejected() {
    let h = H::new("ho-trav");
    let before = h.snapshot();
    for bad in ["../evil", "a/b", "..", ".hidden", "  ", "x\\y", "my task", "a\tb", "foo)bar", "foo(bar"] {
        let run = h.run(&["--task", bad, "--user-ack", bad]);
        assert_clap_usage(&run);
        assert!(run.err.contains("--task 이름 "), "{bad:?}: {}", run.err);
    }
    h.assert_unchanged(&before);
}

/// 등록 저장소의 슬롯 꼴 이름(`code_1`)은 해석 오류, 등록 안 된 저장소 꼴(`retail_2`)은 엔진까지 간다(미등록 task 로 1).
#[test]
fn main_task_reserved_slot_name_rejected() {
    let h = H::new("ho-reserved");
    assert_clap_usage(&h.run(&["--task", "code_1", "--user-ack", "code_1"]));
    let run = h.run(&["--task", "retail_2", "--user-ack", "retail_2"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("[중단] 미등록 task 'retail_2'"), "{}", run.err);
}

#[test]
fn run_task_writes_task_tag_and_dashboard_key() {
    let h = H::new("ho-tag");
    let out = h.run(&DRY).out;
    assert!(out.contains("PM 1차 (task:t1) → 다음 PM 세션") && !out.contains("PM 1차 (t1)"));
    assert!(out.contains("## t1") && !out.contains("## task:t1"));
}

#[test]
fn run_unregistered_task_fails_without_side_effects() {
    let h = H::new("ho-unreg");
    let before = h.snapshot();
    let run = h.run(&["--task", "nope", "--user-ack", "nope"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("미등록 task"));
    h.assert_unchanged(&before);
    assert!(!h.path(".project_manager/.local/tasks/nope").exists());
}

/// 바꿔 옮김(표기 `pm config task reopen`).
#[test]
fn run_archived_task_fails_with_reopen_before_any_writes() {
    let h = H::new("ho-arch");
    std::fs::create_dir_all(h.path(".project_manager/.local/tasks/_ended/t2-20260827")).unwrap();
    let before = h.snapshot();
    let run = h.run(&["--task", "t2", "--user-ack", "t2"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("`pm config task reopen t2`") && run.err.contains("t2-20260827"), "{}", run.err);
    h.assert_unchanged(&before);
}

/// 커밋 안 한 변경이 있는 보유 슬롯(강제 핸드오프)의 검증 줄 — 실행하지 않는다.
#[test]
fn task_regression_runs_in_held_workspace() {
    let h = H::new("ho-held");
    std::fs::write(h.slot().join("wip.txt"), "x\n").unwrap();
    let run = h.ok(&["--task", "t1", "--user-ack", "t1", "--force-handoff"]);
    assert!(run.out.contains("  · work/code_1 검증: 정하지 않음\n"));
    assert!(h.read(LOG).contains("- 검증: work/code_1 정하지 않음\n"));
}

#[test]
fn task_regression_runs_each_changed_slot() {
    let h = H::new("ho-each");
    let second = h.second_slot();
    std::fs::write(h.slot().join("wip.txt"), "x\n").unwrap();
    h.advance(&second);
    let run = h.ok(&["--task", "t1", "--user-ack", "t1", "--force-handoff"]);
    assert!(run.out.contains("  · work/code_1 검증: 정하지 않음\n  · work/code_2 검증: 정하지 않음\n"), "{}", run.out);
    assert!(h.read(LOG).contains("- 검증: work/code_1 정하지 않음; work/code_2 정하지 않음\n"));
}

#[test]
fn task_regression_skips_unchanged_slots() {
    let h = H::new("ho-skip");
    let run = h.ok(&REAL);
    assert!(run.out.contains("변경 흔적 없음") && run.out.contains("변경 슬롯 없음") && !run.out.contains(" 검증: "));
    assert!(h.read(LOG).contains("- 검증: 바뀐 슬롯 없음\n"));
}

#[test]
fn task_regression_mixed_only_changed_runs() {
    let h = H::new("ho-mixed");
    h.second_slot();
    h.advance(&h.slot());
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · work/code_2 — 변경 흔적 없음(head match·clean)·검증 기록 생략.\n"), "{}", run.out);
    assert!(run.out.contains("  · work/code_1 검증:") && !run.out.contains("  · work/code_2 검증:"));
}

/// 상태 기록이 없는 슬롯은 바뀐 슬롯으로 본다.
#[test]
fn task_regression_unrecorded_slot_conservatively_included() {
    let h = H::new("ho-unrec");
    h.edit_slot(SLOT, |fields| fields.retain(|(key, _)| key != "git"));
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · work/code_1 검증:"), "{}", run.out);
}

/// 보유 슬롯 0개 — 대여 행을 다른 task 소유로 바꾼다.
fn without_held_slot(tag: &str) -> H {
    let h = H::new(tag);
    h.edit_slot(SLOT, |fields| H::set_field(fields, "session", JValue::Str("other".into())));
    h
}

#[test]
fn task_regression_zero_held_slots_skips() {
    let h = without_held_slot("ho-zero");
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · task 't1' 보유 슬롯 0개 — 검증 기록·출하 변경 대상 없음(skip).\n"));
    assert!(!run.out.contains("alloc <repo> --task <task>"));
    assert!(h.read(LOG).contains("- 검증: 보유 슬롯 없음\n"));
}

/// 실제 엄격 읽기가 깨진 대여 기록 JSON 을 미등록·0슬롯으로 낮추지 않고 모든 쓰기 전에 멈춘다.
#[test]
fn corrupt_real_record_blocks_handoff_without_records() {
    let h = H::new("ho-corrupt");
    std::fs::write(h.path(LEASES), "{\"tasks\": [").unwrap();
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] 대여 기록: 대여 기록 형식 오류: "), "{}", run.err);
    h.assert_unchanged(&before);
}

/// 바꿔 옮김: 형식이 틀린 대여 행(슬롯 칸이 수)은 보유 슬롯 해소의 엔진 오류이고 쓰기 0.
#[test]
fn task_slots_resolution_exception_fails_before_persistent_records() {
    let h = H::new("ho-badrow");
    h.edit_slot(SLOT, |fields| H::set_field(fields, "repo", JValue::Int(7)));
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    h.assert_unchanged(&before);
    assert!(!run.out.contains("[세션]"));
}

/// 바꿔 옮김(K1 안 B): 폴더 없는 바뀐 슬롯도 막지 않는다 — 실행이 없어 거짓 green 이 없다.
#[test]
fn task_regression_stale_slot_fails_loud_not_repo_green() {
    let h = H::new("ho-stale");
    h.advance(&h.slot());
    std::fs::rename(h.slot(), h.s.tmp.0.join("moved")).unwrap();
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · work/code_1 검증: 정하지 않음\n"), "{}", run.out);
    assert!(run.out.contains("  ▷ work/code_1 출하 변경:\n  · 슬롯 폴더 없음 — 출하 변경을 판정하지 않는다.\n"), "{}", run.out);
    assert!(!run.err.contains("[중단]") && !run.out.contains(" green"));
}

/// 출하 변경 줄은 바뀐 슬롯마다 — 둘째 슬롯만 출하 경로를 커밋했다.
#[test]
fn task_shipping_surface_per_changed_slot() {
    let h = H::new("ho-shipeach");
    let second = h.second_slot();
    h.commit_files(&h.slot(), &["notes/a.md"]);
    h.commit_files(&second, &[".project_manager/tools/board.py"]);
    let run = h.ok(&REAL);
    let a = run.out.find("▷ work/code_1 출하 변경:").expect("첫 슬롯");
    let b = run.out.find("▷ work/code_2 출하 변경:").expect("둘째 슬롯");
    assert!(run.out[a..b].contains("출하 변경 없음"), "{}", run.out);
    assert!(run.out[b..].contains("미검증 출하 변경 1파일"), "{}", run.out);
}

/// 보유 슬롯 전부의 상태 다시 기록(detached 슬롯 줄은 K5).
#[test]
fn task_resnap_records_all_held_slots() {
    let h = H::new("ho-resnap");
    let second = h.second_slot();
    h.advance(&h.slot());
    h.advance(&second);
    let run = h.ok(&REAL);
    assert!(run.out.contains("  ✓ git 상태 다시 기록: work/code_1 → branch=`t1`"), "{}", run.out);
    // 둘째 슬롯은 detached 로 만들어진다 — 브랜치 칸은 Python 과 같은 `None`(K5).
    assert!(run.out.contains("  ✓ git 상태 다시 기록: work/code_2 → branch=`None`"), "{}", run.out);
    assert!(run.out.contains("[상태 다시 기록] task 보유 슬롯"));
}

#[test]
fn task_resnap_zero_held_slots_skips() {
    let h = without_held_slot("ho-resnap0");
    let before = h.read(LEASES);
    let run = h.ok(&REAL);
    assert!(run.out.contains("  · task 't1' 보유 슬롯 0개 — 상태 다시 기록 대상 없음(무해 skip).\n"));
    let after = h.read(LEASES);
    assert_eq!(slot_git(&after, SLOT), slot_git(&before, SLOT));
}

#[test]
fn task_resnap_dry_run_previews_all_slots() {
    let h = H::new("ho-resnapdry");
    let second = h.second_slot();
    h.advance(&second);
    let before = h.read(LEASES);
    let run = h.run(&DRY);
    assert!(run.out.contains("  [dry-run] git 상태 다시 기록 예고: work/code_1 (실행 생략).\n  [dry-run] git 상태 다시 기록 예고: work/code_2 (실행 생략).\n"));
    assert_eq!(h.read(LEASES), before);
}

/// 대여 기록 한 슬롯 행의 `git` 칸.
fn slot_git(leases: &str, slot: &str) -> Option<JValue> {
    let records = loads(leases).unwrap();
    let JValue::Arr(rows) = records.get("leases").unwrap() else { panic!() };
    rows.iter().find(|row| row.get("slot").and_then(JValue::as_str) == Some(slot)).and_then(|row| row.get("git").cloned())
}

/// 실제 git 슬롯 둘 — 바뀐 슬롯(둘째)만 검증 줄, 상태 다시 기록은 둘 다 live HEAD, `base` 칸 없음.
#[test]
fn task_handoff_real_git_changed_slot_regressed_all_resnapped() {
    let h = H::new("ho-realgit");
    let second = h.second_slot();
    h.advance(&second);
    let run = h.ok(&REAL);
    assert!(run.out.contains("· work/code_2 검증:") && !run.out.contains("· work/code_1 검증:"), "{}", run.out);
    let leases = h.read(LEASES);
    for (slot, tree) in [(SLOT, h.slot()), ("work/code_2", second)] {
        let git = slot_git(&leases, slot).unwrap();
        assert_eq!(git.get("head").and_then(JValue::as_str), Some(h.s.git(&tree, &["rev-parse", "HEAD"]).trim()));
        assert!(git.get("base").is_none(), "{slot}: {leases}");
    }
}

/// 홈 저장소에 원격과 upstream 을 두고 `ahead` 개 커밋을 앞서게 한다.
fn with_upstream(tag: &str, ahead: usize) -> H {
    let h = H::new(tag);
    let remote = h.s.tmp.0.join("home-remote.git");
    let root = h.root().to_path_buf();
    h.s.git(&h.s.tmp.0, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    h.s.git(&root, &["remote", "add", "origin", remote.to_str().unwrap()]);
    h.s.git(&root, &["push", "-q", "-u", "origin", "main"]);
    for _ in 0..ahead {
        h.commit();
    }
    h
}

#[test]
fn handoff_warns_on_unpushed_ahead_commits() {
    let h = with_upstream("ho-ahead", 2);
    let out = h.ok(&REAL).out;
    let line = out.lines().find(|line| line.contains("미push commit")).unwrap();
    assert_eq!(line, "  ⚠ 미push commit 2개 (기준 @{upstream}) — 아래 [7/7] push 단계에서 올려라(미push 기록은 다음 세션에 안 보인다).");
}

#[test]
fn handoff_reports_clean_when_nothing_to_push() {
    let h = with_upstream("ho-ahead0", 0);
    let out = h.ok(&REAL).out;
    assert!(out.contains("  미push commit 없음 (기준 @{upstream}).\n") && !out.contains("⚠ 미push commit"), "{out}");
}

#[test]
fn handoff_raw_sweep_caps_listing_but_keeps_count() {
    let h = H::new("ho-rawcap");
    let limit = pm_core::handoff_text::UNFINISHED_RAW_DISPLAY_LIMIT;
    h.raw_records(limit + 2, 0);
    let out = h.ok(&REAL).out;
    assert!(out.contains(&format!("⚠ 미마감 raw {}건", limit + 2)));
    assert_eq!(out.lines().filter(|line| line.trim().starts_with("- 2026-")).count(), limit);
    assert!(out.contains("    … 외 2건\n"));
}

#[test]
fn handoff_reports_clean_raw_records() {
    let h = H::new("ho-rawclean");
    let record = h.raw_records(0, 2);
    let out = h.ok(&REAL).out;
    assert!(out.contains("  미마감 raw 없음.\n") && !out.contains("⚠ 미마감 raw"));
    assert!(out.contains(&format!("  이 기록 파일 기준: {}\n", record.display())));
}

#[test]
fn handoff_raw_sweep_reports_missing_records() {
    let h = H::new("ho-rawnone");
    assert!(h.ok(&REAL).out.contains("  raw 출력 기록 없음 — 미마감 raw 0건.\n"));
}

/// 바꿔 옮김(표기 `pm delegate raw --unfinished`): 미마감 건수와 최근 기록 식별자, 마감분은 세지 않는다.
#[test]
fn handoff_surfaces_unfinished_raw_records() {
    let h = H::new("ho-rawopen");
    let record = h.raw_records(2, 3);
    let out = h.ok(&REAL).out;
    assert!(out.contains(&format!("  이 기록 파일 기준: {}\n", record.display())));
    assert!(out.contains("  ⚠ 미마감 raw 2건 — 비정상 종료 잔존. 전체 조회: `pm delegate raw --unfinished`\n"), "{out}");
    assert!(out.contains("    - 2026-08-01T01:02:03.000000+00:00 · delegate · codex · role=developer · id=rec00\n"), "{out}");
    assert!(out.contains("id=rec01") && !out.contains("id=rec100") && !out.contains("pm_delegate.py"));
}

/// 바꿔 옮김: 깨진 raw 기록은 "미마감 0건" 으로 바꾸지 않고 쓰기 전 엔진 오류.
#[test]
fn handoff_raw_sweep_propagates_corrupt_record_read_failure() {
    let h = H::new("ho-rawcorrupt");
    h.write(RAW, "{not json");
    let before = h.snapshot();
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("Error"), "{}", run.err);
    assert!(!run.out.contains("미마감 raw 없음"));
    h.assert_unchanged_but_raw_lock(&before);
}

/// 바꿔 옮김(표기 `pm domain capture`).
#[test]
fn run_checklist_includes_domain_capture_reminder() {
    let h = H::new("ho-domain");
    let out = h.run(&DRY).out;
    let line = out.lines().find(|line| line.contains("domain capture")).unwrap();
    assert!(line.trim_start().starts_with("[ ]") && line.contains("`pm domain capture --tickets \"T-0001,T-0002\"`"), "{line}");
    assert!(!out.contains("<이 세션 done") && !out.contains("domain.py"));
}

// ── test_pm_handoff_dirty_check ──

/// PM 홈에 추적 안 하는 파일 둘.
fn home_dirty(h: &H) {
    h.write("a.txt", "x\n");
    h.write("b.txt", "x\n");
}

#[test]
fn dirty_block_touches_no_file() {
    let h = H::new("ho-dblock");
    home_dirty(&h);
    let before = h.snapshot();
    assert_eq!(h.run(&REAL).code, 1);
    h.assert_unchanged(&before);
    assert!(!h.path(DASHBOARD).exists());
}

#[test]
fn dirty_rerun_after_block_is_still_first_entry() {
    let h = H::new("ho-drerun");
    home_dirty(&h);
    assert_eq!(h.run(&REAL).code, 1);
    h.commit();
    h.ok(&REAL);
    assert_eq!(h.read(LOG).matches("handoff | PM 1차").count(), 1);
}

#[test]
fn dirty_block_does_not_close_task_session() {
    let h = H::new("ho-dopen");
    h.open_session("sess-1");
    home_dirty(&h);
    let before = h.read(LEASES);
    let run = h.run(&REAL);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("핸드오프 시작 시점에 남은 미커밋 변경"));
    assert_eq!(h.read(LEASES), before);
}

#[test]
fn task_force_handoff_keeps_held_slot_and_records_note() {
    let h = H::new("ho-force");
    std::fs::write(h.slot().join("half.txt"), "x\n").unwrap();
    h.ok(&["--task", "t1", "--user-ack", "t1", "--force-handoff"]);
    assert!(h.read(LOG).contains("커밋 안 한 변경 있음, 슬롯 유지: work/code_1"));
    let leases = h.read(LEASES);
    assert!(leases.contains("\"slot\": \"work/code_1\"") && leases.contains("\"state\": \"leased\""));
    let head = h.s.git(&h.slot(), &["rev-parse", "HEAD"]);
    assert_eq!(slot_git(&leases, SLOT).unwrap().get("head").and_then(JValue::as_str), Some(head.trim()), "상태 다시 기록: {leases}");
}

#[test]
fn ack_dirty_passes_and_stamps_reason() {
    let h = H::new("ho-ack");
    home_dirty(&h);
    let run = h.ok(&["--task", "t1", "--user-ack", "t1", "--ack-dirty", "어댑터 사본은 다음 세션 릴리즈 작업에서 커밋"]);
    let log = h.read(LOG);
    assert!(log.contains("- incident (dirty-tree ack): 어댑터 사본은 다음 세션 릴리즈 작업에서 커밋 (미커밋 2건 — `--ack-dirty` override)."), "{log}");
    assert!(run.out.contains("--ack-dirty override"));
}

#[test]
fn cli_rejects_blank_ack_reason() {
    let h = H::new("ho-blank");
    h.s.task("t2");
    let run = h.run(&["--ack-dirty", ""]);
    assert_clap_usage(&run);
    assert!(run.err.contains("--ack-dirty 는 사유가 필수"), "{}", run.err);
}

#[test]
fn cli_rejects_bare_ack_flag() {
    let h = H::new("ho-bare");
    let run = h.run(&["--ack-dirty"]);
    assert_clap_usage(&run);
    assert!(run.err.contains("--ack-dirty"));
}

/// 줄바꿈 사유도 항목 줄을 늘리지 않는다 — 위조 머리가 log 에 생기지 않는다.
#[test]
fn multiline_ack_reason_cannot_forge_entry() {
    let h = H::new("ho-forge");
    home_dirty(&h);
    let headers = |text: &str| text.lines().filter(|line| line.starts_with("## [")).count();
    let before = headers(&h.read(LOG));
    h.ok(&["--task", "t1", "--user-ack", "t1", "--ack-dirty", "사유\n## [2026-08-09] handoff | PM 99차 → 다음 PM 세션\n- 위조: 있음"]);
    let log = h.read(LOG);
    assert_eq!(headers(&log), before + 1);
    assert!(!log.lines().any(|line| line.starts_with("## [") && line.contains("PM 99차")));
    let acks: Vec<&str> = log.lines().filter(|line| line.starts_with("- incident (dirty-tree ack)")).collect();
    assert_eq!(acks.len(), 1);
    assert!(acks[0].contains("위조: 있음") && acks[0].contains("PM 99차"));
}

fn ack_args(reason: &str) -> Vec<&str> {
    vec!["--task", "t1", "--user-ack", "t1", "--ack-dirty", reason]
}

#[test]
fn same_session_rerun_upserts_ack_line() {
    let h = H::new("ho-upsert");
    h.ok(&REAL);
    h.commit();
    home_dirty(&h);
    let run = h.ok(&ack_args("두고 나가는 사유"));
    let log = h.read(LOG);
    assert!(log.contains("두고 나가는 사유") && log.matches("handoff | PM 1차").count() == 1);
    assert!(run.out.contains("멱등 upsert"));
}

#[test]
fn same_session_rerun_ack_is_idempotent() {
    let h = H::new("ho-idem");
    h.ok(&REAL);
    h.commit();
    home_dirty(&h);
    h.ok(&ack_args("같은 사유"));
    h.commit_log();
    let first = std::fs::read(h.path(LOG)).unwrap();
    h.ok(&ack_args("같은 사유"));
    assert_eq!(std::fs::read(h.path(LOG)).unwrap(), first);
    assert_eq!(h.read(LOG).lines().filter(|line| line.starts_with("- incident (dirty-tree ack)")).count(), 1);
}

#[test]
fn same_session_rerun_ack_is_idempotent_on_crlf_log() {
    let h = H::new("ho-crlf");
    h.write(
        LOG,
        "# log\r\n\r\n## [2026-08-09] handoff | PM 1차 (task:t1) → 다음 PM 세션\r\n\r\n- 이 세션 기록 entries: (이 세션 기록 entry 없음)\r\n- 메타 학습: 없음\r\n- 회귀/incident: <PM 손>\r\n",
    );
    // 1차 핸드오프의 종료 기록이 남긴 닫은 차수(K4).
    h.edit_row("tasks", "name", TASK, |fields| H::set_field(fields, "closed_session", JValue::Int(1)));
    h.commit();
    home_dirty(&h);
    h.ok(&ack_args("같은 사유"));
    h.commit_log();
    let first = std::fs::read(h.path(LOG)).unwrap();
    h.ok(&ack_args("같은 사유"));
    assert_eq!(std::fs::read(h.path(LOG)).unwrap(), first);
    let text = String::from_utf8(first).unwrap();
    assert!(text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'), "{text:?}");
    assert_eq!(text.matches("handoff | PM 1차").count(), 1);
    let acks: Vec<&str> = text.split("\r\n").filter(|line| line.starts_with("- incident (dirty-tree ack)")).collect();
    assert!(acks.len() == 1 && acks[0].contains("같은 사유"));
}

#[test]
fn dry_run_preview_shows_ack_line_in_skeleton() {
    let h = H::new("ho-ackdry");
    home_dirty(&h);
    let run = h.run(&["--task", "t1", "--dry-run", "--ack-dirty", "릴리즈 작업에서 커밋"]);
    assert_eq!(run.code, 0);
    assert!(run.out.contains("  - incident (dirty-tree ack): 릴리즈 작업에서 커밋 (미커밋 2건 — `--ack-dirty` override).\n"), "{}", run.out);
}

// ── test_pm_handoff_shipping ──

/// 바꿔 옮김(표기 `pm board live-test record`): 출하 경로 하나와 비출하 하나를 커밋한 슬롯.
#[test]
fn run_surfaces_shipping_change_nonblocking() {
    let h = H::new("ho-ship");
    h.commit_files(&h.slot(), &[".project_manager/tools/pm_handoff.py", "tests/test_x.py"]);
    let out = h.ok(&REAL).out;
    assert!(out.contains("  ⚠ 미검증 출하 변경 1파일 — 릴리즈 전 라이브 시험 필요: `pm board live-test record`.\n"), "{out}");
}

/// 기준 ref 를 못 찾으면(원격 없음) 분류 불명 줄.
#[test]
fn run_surfaces_ambiguous_nonblocking() {
    let h = H::new("ho-amb");
    h.s.git(&h.slot(), &["remote", "remove", "origin"]);
    h.advance(&h.slot());
    let out = h.ok(&REAL).out;
    assert!(out.contains("분류 불명") && out.contains("라이브 시험"), "{out}");
}

#[test]
fn run_reports_no_shipping_change() {
    let h = H::new("ho-noship");
    h.commit_files(&h.slot(), &[".project_manager/wiki/raw/spikes/s.md", "tests/test_x.py"]);
    let out = h.ok(&REAL).out;
    assert!(out.contains("출하 변경 없음") && !out.contains("미검증 출하 변경"), "{out}");
}

#[test]
fn run_dry_run_skips_shipping_surface() {
    let h = H::new("ho-shipdry");
    h.commit_files(&h.slot(), &[".project_manager/tools/pm_handoff.py"]);
    let out = h.run(&DRY).out;
    assert!(out.contains("  [dry-run] 출하 변경 surface skip (미리보기).\n") && !out.contains("미검증 출하 변경"));
}

// ── test_pm_handoff_user_ack ──

/// 명령 쪽은 확인 값을 검사하지 않고 엔진에 넘긴다(엔진이 1 로 막는다, 해석 오류 2 가 아니다).
#[test]
fn cli_passes_missing_user_ack_to_engine_without_validating() {
    let h = H::new("ho-noack");
    let run = h.run(&["--task", "t1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] pm_handoff task 't1': 세션 핸드오프에는 사용자 명시 승인이 필요하다.\n"), "{}", run.err);
}

#[test]
fn cli_passes_mismatched_user_ack_to_engine_without_validating() {
    let h = H::new("ho-otherack");
    let run = h.run(&["--task", "t1", "--user-ack", "other"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("제공된 값 'other'은 대상값 't1'에 연결되지 않았다."), "{}", run.err);
}

/// F-007·D19: 읽기 전용(0444) pm_state 도 교체하고 0 으로 끝나며 권한 0444 를 지킨다. Python 판은 log·대시보드를 쓴 뒤
/// PermissionError traceback 과 1 이다(다른 동작 D19, 동작은 Rust 판 그대로, PM 판단 2).
#[cfg(unix)]
#[test]
fn readonly_pm_state_is_replaced_keeping_mode() {
    use std::os::unix::fs::PermissionsExt;
    let h = H::new("ho-rostate");
    std::fs::set_permissions(h.path(STATE), std::fs::Permissions::from_mode(0o444)).unwrap();
    let run = h.ok(&REAL);
    assert!(run.err.is_empty(), "{}", run.err);
    assert_eq!(h.read(STATE), C02_STATE);
    assert_eq!(std::fs::metadata(h.path(STATE)).unwrap().permissions().mode() & 0o7777, 0o444);
    assert_eq!(h.read(LOG), C02_LOG);
}

/// 실제 실행 파일로 `bootstrap --task t1`(세션 기록을 먼저 남긴다 — 진입 훅이 하는 일).
fn bootstrap_task(h: &H, session: &str) -> Run {
    let home = pm_infra::paths::home_at(h.root(), None, None).unwrap();
    pm_infra::task_store::record_task_session_claim(&home, TASK, session).unwrap();
    h.s.pm(&["bootstrap", "--task", TASK])
}

/// Python `test_task_cycle_e2e.py::test_task_cycle_create_incorporate_work_handoff_resume` — 한 task 의 진입·성장·작업·인계·재개를
/// 한 흐름으로: 슬롯 둘을 쥔 task 의 진입은 둘을 전수 검증하고 기록과 실제가 맞다, 한 슬롯에서 커밋한 뒤 인계는 바뀐 슬롯만 검증하고
/// 바뀌지 않은 슬롯은 건너뛴 까닭을 말하며 두 슬롯의 git 상태를 다시 기록하고 task 기록을 닫는다, 다음 진입은 닫힌 기록의 재개이고
/// 기록과 실제가 맞으며(어긋남 오탐 없음) 강제 인계 안내가 없다.
#[test]
fn task_cycle_enter_grow_work_handoff_resume() {
    let h = H::new("ho-cycle");
    // 고정 장치의 claim 티켓은 본문이 짧아 막는 lint 로 진입이 1 이 된다 — 이 흐름은 표준 절을 채운 board 로 본다.
    let board = h.s.board();
    for (id, owner) in [("T-0002", "u/t1"), ("T-0004", "u/t1"), ("T-0003", "u/other")] {
        h.write(
            &format!(".project_manager/board/tickets/claimed/{id}-x.md"),
            &format!("---\nid: {id}\ntitle: x\nstatus: claimed\nclaimed_by: {owner}\n---\n\n# {id} — x\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n"),
        );
    }
    h.s.git(&board, &["commit", "-qam", "filled"]);
    h.s.git(&board, &["push", "-q"]);
    h.commit();
    let second = h.second_slot();
    let enter = bootstrap_task(&h, "s-e2e");
    assert_eq!(enter.code, 0, "{}{}", enter.out, enter.err);
    assert!(enter.out.contains("보유 2 — 전수 검증") && enter.out.contains("work/code_1") && enter.out.contains("work/code_2"), "{}", enter.out);
    assert!(enter.out.contains("기록↔live ✓") && !enter.out.contains("diverged"), "{}", enter.out);
    h.commit_files(&h.slot(), &["work.txt"]);
    let head_after = h.s.git(&h.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    let handoff = h.ok(&REAL);
    assert!(handoff.out.contains("  · work/code_1 검증:") && !handoff.out.contains("  · work/code_2 검증:"), "{}", handoff.out);
    assert!(handoff.out.contains("work/code_2 — 변경 흔적 없음"), "{}", handoff.out);
    assert!(handoff.out.contains(&format!("--task {TASK}")), "{}", handoff.out);
    let leases = loads(&h.read(LEASES)).unwrap();
    let rows = leases.get("leases").and_then(|value| match value { JValue::Arr(items) => Some(items), _ => None }).unwrap();
    let head_of = |slot: &str| -> Option<String> {
        let row = rows.iter().find(|row| row.get("slot").and_then(JValue::as_str) == Some(slot))?;
        row.get("git")?.get("head").and_then(JValue::as_str).map(str::to_string)
    };
    assert_eq!(head_of(SLOT).as_deref(), Some(head_after.as_str()));
    assert_eq!(head_of("work/code_2"), Some(h.s.git(&second, &["rev-parse", "HEAD"]).trim().to_string()));
    let task_row = leases.get("tasks").and_then(|value| match value { JValue::Arr(items) => Some(items), _ => None }).unwrap().iter().find(|row| row.get("name").and_then(JValue::as_str) == Some(TASK)).unwrap();
    // 열림은 `session` 에서 나온다(빈 값 = 닫힘) — 닫히지 않으면 다음 진입이 거절된다.
    assert!(task_row.get("session").and_then(JValue::as_str).unwrap_or("").is_empty(), "{task_row:?}");
    h.commit();
    let resume = bootstrap_task(&h, "s-e2e");
    assert_eq!(resume.code, 0, "{}{}", resume.out, resume.err);
    assert!(resume.out.contains("보유 2 — 전수 검증") && resume.out.contains("기록↔live ✓"), "{}", resume.out);
    assert!(resume.out.contains("재개(resume)") && !resume.out.contains("diverged") && !resume.out.contains("[강제 인계]"), "{}", resume.out);
}
