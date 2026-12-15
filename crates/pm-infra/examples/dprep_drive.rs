//! Rust 판 위임 사본 구동기 (Python 쪽은 `tools/twoway/dprep_drive.py`, 단계 목록과 줄 꼴이 같다. R4-08 설계 9.4절).
//!
//! 사용: dprep_drive --home <홈 뿌리> --bundle <묶음 이름> --out <결과 파일>
//!
//! 홈은 `dprep_drive.make_home` 이 만든 꼴이다(PM 홈 git, board git, 코드 bare 와 슬롯 `work/code_1`). 단계마다 JSON 한 줄(`{"step",
//! "value"}` 또는 `{"step", "raise", "text"}`, `"stdout"`·`"stderr"` 줄 목록, 단계 뒤 상태 `"state"`)을 결과 파일에 쓴다. 키는 정렬하고
//! 구분자는 Python `json.dumps` 기본 꼴이다. 위임 거절 밖의 오류는 표준 오류에 적고 종료 1 이다.

use pm_core::delegate_rounds::{TicketAbandonResult, TicketCollectResult};
use pm_core::exit::{EngineError, PmError};
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_collect::{collect_cluster_copy, collect_ticket_copy};
use pm_infra::delegate_copy_store::{CopyCwd, CopyError};
use pm_infra::delegate_prepare::{abandon_ticket_copy, prepare_cluster_copy, prepare_ticket_copy, AbandonRequest, PrepareRequest};
use pm_infra::delegate_records::ticket_copy_records;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

const COPY_ROOT: &str = ".project_manager/.local/delegate-ticket-copies";
const DRAFT: &str = "T-0006";
const EXCLUDE: &str = "# pm_delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n";
const NO_TESTS_CONTRACT: &str = "```pm-architect-tests-v1\n{\"version\":1,\"tests\":[],\"no_tests_reason\":\"문서만 바꾼다\"}\n```\n";
const REVIEW_PASS: &str = "\n\n## must-fix\n- 없음\n\n## 판정\n판정: 통과 · finding 0건\n\n```pm-review-v1\n{\"version\":3,\"findings\":[],\"confirmations\":[]}\n```\n";

/// 대여 기록 — 슬롯 행 하나와 task 하나(verify 칸은 값이 있을 때만, Python `lease_text` 와 같은 바이트).
fn lease_text(verify: Option<&str>) -> String {
    let cell = verify.map(|value| format!(", \"verify\": \"{value}\"")).unwrap_or_default();
    format!("{{\"leases\": [{{\"slot\": \"work/code_1\", \"repo\": \"code\", \"session\": \"t1\", \"state\": \"leased\", \"role\": \"work\"{cell}}}], \"tasks\": [{{\"name\": \"t1\"}}]}}")
}

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    fn take_lines(&self) -> JValue {
        let text = String::from_utf8(std::mem::take(&mut *self.0.borrow_mut())).expect("엔진 글은 UTF-8");
        JValue::Arr(text.lines().map(|line| JValue::Str(line.to_string())).collect())
    }
}

fn sink(buffer: &Buffer) -> Sink {
    Sink { writer: Box::new(buffer.clone()), terminal: false, encoding: Encoding::Utf8 }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// Python `sort_keys=True` — 겹친 객체까지 키 정렬.
fn sorted(value: JValue) -> JValue {
    match value {
        JValue::Obj(pairs) => {
            let map: BTreeMap<String, JValue> = pairs.into_iter().map(|(key, item)| (key, sorted(item))).collect();
            JValue::Obj(map.into_iter().collect())
        }
        JValue::Arr(items) => JValue::Arr(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(cwd).args(args).stdin(Stdio::null()).output().expect("git");
    String::from_utf8(output.stdout).expect("git 출력은 UTF-8")
}

fn lines(text: &str) -> JValue {
    JValue::Arr(text.lines().map(s).collect())
}

/// 파일 트리를 Python `sorted(rglob("*"))` 차례(경로 문자열 차례)로 모은다.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries {
            let path = entry.expect("폴더 항목").path();
            if std::fs::symlink_metadata(&path).expect("항목 정보").is_dir() {
                stack.push(path.clone());
            }
            found.push(path);
        }
    }
    found.sort();
    found
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).expect("트리 안").to_string_lossy().replace('\\', "/")
}

#[cfg(unix)]
fn mode_text(path: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    format!("0o{:o}", std::fs::symlink_metadata(path).expect("항목 정보").permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_text(_path: &Path) -> String {
    String::new()
}

struct Drive<'a> {
    root: PathBuf,
    slot: PathBuf,
    board: PathBuf,
    env: &'a Env,
    git: &'a RealGit<'a>,
    lines: Vec<String>,
    plans: BTreeMap<String, PathBuf>,
}

impl Drive<'_> {
    fn state(&self) -> JValue {
        let rounds_dir = self.board.join("tickets/rounds");
        let rounds = walk(&rounds_dir)
            .into_iter()
            .filter(|path| path.extension().is_some_and(|extension| extension == "md") && path.is_file())
            .map(|path| JValue::Arr(vec![s(&relative(&path, &rounds_dir)), s(&std::fs::read_to_string(&path).expect("라운드 본문"))]))
            .collect();
        let record = self.root.join(".project_manager/.local/delegate-rounds.jsonl");
        let records = std::fs::read_to_string(&record)
            .map(|text| text.lines().map(|line| loads(line).expect("기록 행")).collect())
            .unwrap_or_default();
        let copy_root = self.slot.join(COPY_ROOT);
        let copies = walk(&copy_root)
            .into_iter()
            .map(|path| {
                let kind = if std::fs::symlink_metadata(&path).expect("항목 정보").is_dir() { "dir" } else { "file" };
                JValue::Arr(vec![s(&relative(&path, &copy_root)), s(kind), s(&mode_text(&path))])
            })
            .collect();
        obj(vec![
            ("board_log", lines(&run_git(&self.board, &["log", "--format=%s"]))),
            ("copies", JValue::Arr(copies)),
            ("records", JValue::Arr(records)),
            ("rounds", JValue::Arr(rounds)),
            ("slot_log", lines(&run_git(&self.slot, &["log", "--format=%s"]))),
            ("slot_status", s(&run_git(&self.slot, &["status", "--porcelain", "--untracked-files=all"]))),
        ])
    }

    /// 단계 하나 — 값 또는 위임 거절. 그 밖의 오류는 구동기를 끝낸다.
    fn step(&mut self, name: &str, body: impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError>) -> Result<(), PmError> {
        let (stdout, stderr) = (Buffer::default(), Buffer::default());
        let printer = Out::new(sink(&stdout), sink(&stderr));
        let ctx = Ctx { home: home_at(&self.root, None, None)?, cwd: &self.root, env: self.env, git: self.git, out: &printer, clock: &SystemClock };
        let cwd = CopyCwd::resolve(&ctx, &self.slot)?;
        let mut row = vec![("step", s(name))];
        match body(&ctx, &cwd, &mut self.plans) {
            Ok(value) => row.push(("value", value)),
            Err(CopyError::Delegate(error)) => {
                row.push(("raise", s("DelegateError")));
                row.push(("text", s(error.message())));
            }
            Err(CopyError::Pm(error)) => return Err(error),
        }
        printer.flush();
        row.push(("stdout", stdout.take_lines()));
        row.push(("stderr", stderr.take_lines()));
        row.push(("state", self.state()));
        self.lines.push(dumps(&sorted(obj(row)), JsonLayout::OneLine));
        Ok(())
    }

    fn fill(&self, key: &str, text: &str) {
        let path = &self.plans[key];
        let mut bytes = std::fs::read(path).expect("사본");
        bytes.extend_from_slice(text.as_bytes());
        std::fs::write(path, bytes).expect("사본 쓰기");
    }

    fn set_lease(&self, verify: Option<&str>) {
        std::fs::write(self.root.join(".project_manager/.local/worktree-leases.json"), lease_text(verify)).expect("대여 기록");
    }

    fn put_no_tests_contract(&self, key: &str) {
        let text = std::fs::read_to_string(&self.plans[key]).expect("사본");
        let start = text.find("```pm-architect-tests-v1").expect("계약 빈 양식");
        let end = text[start + 3..].find("```\n").expect("계약 끝") + start + 3 + 4;
        std::fs::write(&self.plans[key], format!("{}{NO_TESTS_CONTRACT}{}", &text[..start], &text[end..])).expect("계약 쓰기");
    }

    fn developer_output(&self, key: &str) {
        let text = std::fs::read_to_string(&self.plans[key]).expect("사본") + "\n## 산출\n- developer 실측\n";
        std::fs::write(&self.plans[key], text.replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0 · fixture green")).expect("산출 쓰기");
    }

    fn review_output(&self, key: &str) {
        let text = std::fs::read_to_string(&self.plans[key]).expect("사본");
        let header = text.split('\n').next().unwrap_or_default();
        std::fs::write(&self.plans[key], format!("{header}{REVIEW_PASS}")).expect("리뷰 산출 쓰기");
    }
}

fn plan_value(plan: &pm_core::delegate_rounds::TicketCopyPlan) -> JValue {
    obj(vec![
        ("copy", s(&display(&plan.path))),
        ("next_finding_id", s(&plan.next_finding_id)),
        ("ordinal", JValue::Int(i128::from(plan.ordinal))),
        ("run_dir", s(&display(&plan.run_dir))),
    ])
}

fn collect_value(result: TicketCollectResult) -> JValue {
    obj(vec![("changed", JValue::Bool(result.changed)), ("sync_ready", JValue::Bool(result.sync_ready))])
}

fn abandon_value(result: TicketAbandonResult) -> JValue {
    obj(vec![
        ("board_removed", JValue::Bool(result.board_removed)),
        ("changed", JValue::Bool(result.changed)),
        ("converged", JValue::Bool(result.converged)),
        ("run_dir_removed", JValue::Bool(result.run_dir_removed)),
        ("sync_ready", JValue::Bool(result.sync_ready)),
    ])
}

fn prepare(key: &'static str, ticket: &'static str, role: &'static str, reopen: Option<u64>) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, plans| {
        let plan = prepare_ticket_copy(ctx, ticket, &PrepareRequest { role, cwd, owner_pid: None, reopen_ordinal: reopen })?;
        plans.insert(key.to_string(), plan.path.clone());
        Ok(plan_value(&plan))
    }
}

fn prepare_cluster(key: &'static str, tickets: &'static [&'static str], role: &'static str) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, plans| {
        let members: Vec<String> = tickets.iter().map(|ticket| ticket.to_string()).collect();
        let plan = prepare_cluster_copy(ctx, "C-gen", Some(&members), &PrepareRequest { role, cwd, owner_pid: None, reopen_ordinal: None })?;
        let mut values = Vec::new();
        for item in &plan.rounds {
            plans.insert(format!("{key}:{}", item.ticket), item.path.clone());
            values.push(obj(vec![
                ("copy", s(&display(&item.path))),
                ("next_finding_id", s(&item.next_finding_id)),
                ("ordinal", JValue::Int(i128::from(item.ordinal))),
                ("ticket", s(&item.ticket)),
            ]));
        }
        plans.insert(key.to_string(), plan.run_dir.clone());
        Ok(JValue::Arr(values))
    }
}

fn collect(key: &'static str) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, plans| collect_ticket_copy(ctx, &plans[key], cwd).map(collect_value)
}

fn collect_path(path: PathBuf) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, _plans| collect_ticket_copy(ctx, &path, cwd).map(collect_value)
}

fn collect_run(key: &'static str) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, plans| {
        let outcomes = collect_cluster_copy(ctx, &plans[key], cwd)?;
        Ok(JValue::Arr(
            outcomes
                .into_iter()
                .map(|item| {
                    let (changed, refusal) = match &item.result {
                        Ok(result) => (JValue::Bool(result.changed), JValue::Null),
                        Err(error) => (JValue::Null, s(error.message())),
                    };
                    obj(vec![("copy", s(&display(&item.copy))), ("refusal", refusal), ("ticket", s(&item.ticket)), ("changed", changed)])
                })
                .collect(),
        ))
    }
}

fn abandon(key: &'static str, assume_dead: bool, superseded_by: Option<u64>, discard: Option<&'static str>) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, cwd, plans| {
        abandon_ticket_copy(ctx, &AbandonRequest { copy: &plans[key], cwd, assume_dead, superseded_by, discard_reason: discard }).map(abandon_value)
    }
}

fn copies(root: PathBuf, ticket: Option<&'static str>, uncollected: bool) -> impl FnOnce(&Ctx, &CopyCwd, &mut BTreeMap<String, PathBuf>) -> Result<JValue, CopyError> {
    move |ctx, _cwd, _plans| {
        let rows = ticket_copy_records(&root, ctx.out, ticket, uncollected).map_err(|error| CopyError::Pm(PmError::Engine(EngineError::from(error))))?;
        Ok(JValue::Arr(rows))
    }
}

fn run(root: &Path, bundle: &str) -> Result<Vec<String>, PmError> {
    let env = Env::capture();
    let git = RealGit::new(&env)?;
    let slot = root.join("work/code_1");
    let board = root.join(".project_manager/board");
    let mut drive = Drive { root: root.to_path_buf(), slot: slot.clone(), board: board.clone(), env: &env, git: &git, lines: Vec::new(), plans: BTreeMap::new() };
    match bundle {
        "M08 준비" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            drive.step("순서 밖 architect", prepare("x", "T-0001", "architect", None))?;
            drive.step("blocked 거절", prepare("x", "T-0003", "architect", None))?;
            drive.step("discarded 거절", prepare("x", "T-0005", "architect", None))?;
            drive.step("없는 티켓", prepare("x", "T-0099", "architect", None))?;
            drive.step("다시 열기 없는 순번", prepare("x", "T-0001", "architect", Some(5)))?;
            drive.step("다시 열기 다른 역할", prepare("x", "T-0001", "developer", Some(1)))?;
            drive.step("다시 열기", prepare("r1", "T-0001", "architect", Some(1)))?;
            drive.step("draft architect", prepare("d1", DRAFT, "architect", None))?;
            drive.step("draft developer 거절", prepare("x", DRAFT, "developer", None))?;
            drive.step("지원하지 않는 역할", prepare("x", "T-0002", "researcher", None))?;
            let exclude = root.join(".repos/code.git/info/exclude");
            std::fs::write(&exclude, "").expect("exclude 비우기");
            drive.step("bare 규칙 없음", prepare("x", "T-0002", "architect", None))?;
            std::fs::write(&exclude, EXCLUDE).expect("exclude 되살리기");
            let record = board.join("tickets/clusters/C-gen.md");
            let moved = record.with_file_name("C-gen.moved");
            std::fs::rename(&record, &moved).expect("기록 옮기기");
            drive.step("묶음 기록 없음", prepare("x", "T-0002", "architect", None))?;
            std::fs::rename(&moved, &record).expect("기록 되살리기");
            drive.step("묶음 준비", prepare_cluster("c1", &["T-0002"], "architect"))?;
            let ignore = slot.join(".project_manager/.gitignore");
            std::fs::write(&ignore, "!.local/\n").expect("슬롯 ignore");
            drive.step("슬롯 .gitignore 부정", prepare("x", "T-0002", "developer", None))?;
            std::fs::remove_file(&ignore).expect("슬롯 ignore 지우기");
            drive.step("developer 준비", prepare("v1", "T-0001", "developer", None))?;
            drive.step("code-reviewer 준비", prepare("w1", "T-0001", "code-reviewer", None))?;
        }
        "M09 빈 양식 돌려받기" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            drive.step("빈 양식 돌려받기", collect("a1"))?;
            let path = drive.plans["a1"].clone();
            let text = std::fs::read(&path).expect("사본");
            let crlf: Vec<u8> = text.iter().flat_map(|byte| if *byte == b'\n' { vec![b'\r', b'\n'] } else { vec![*byte] }).collect();
            std::fs::write(&path, crlf).expect("CRLF 쓰기");
            drive.step("CRLF 빈 양식", collect("a1"))?;
            drive.step("developer 준비", prepare("v1", "T-0001", "developer", None))?;
            drive.step("developer 빈 양식 돌려받기", collect("v1"))?;
            drive.step("architect 다시 열기", prepare("r1", "T-0001", "architect", Some(1)))?;
            drive.step("다시 연 라운드 돌려받기", collect("r1"))?;
        }
        "M10 채운 양식 돌려받기" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            drive.fill("a1", "\n설계 산출.\n");
            drive.step("architect 돌려받기", collect("a1"))?;
            drive.step("developer 준비", prepare("v1", "T-0001", "developer", None))?;
            drive.fill("v1", "\n구현 보고.\n");
            std::fs::write(slot.join("x.py"), "x = 2\n").expect("슬롯 파일");
            drive.step("developer 돌려받기", collect("v1"))?;
            drive.step("리뷰 준비", prepare_cluster("rv", &["T-0001"], "code-reviewer"))?;
            drive.step("묶음 준비", prepare_cluster("c1", &["T-0002"], "architect"))?;
            drive.fill("c1:T-0002", "\n설계 둘.\n");
            drive.step("묶음 돌려받기", collect_run("c1"))?;
            drive.review_output("rv:T-0001");
            std::fs::write(slot.join("x.py"), "x = 5\n").expect("슬롯 파일");
            drive.step("리뷰 슬롯 변경 거절", collect("rv:T-0001"))?;
            std::fs::write(slot.join("x.py"), "x = 2\n").expect("슬롯 파일");
            drive.step("리뷰 돌려받기", collect("rv:T-0001"))?;
            drive.set_lease(Some("command: true"));
            drive.step("명령 검증 계약 없음 developer 준비", prepare("x", "T-0002", "developer", None))?;
        }
        "M11 조회" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            drive.fill("a1", "\n설계.\n");
            drive.step("돌려받기", collect("a1"))?;
            drive.step("둘째 준비", prepare("a2", "T-0002", "architect", None))?;
            drive.step("놓기", abandon("a2", true, None, None))?;
            drive.step("다시 준비", prepare("a3", "T-0002", "architect", None))?;
            drive.step("조회 전체", copies(root.to_path_buf(), None, false))?;
            drive.step("조회 돌려받지 않음", copies(root.to_path_buf(), None, true))?;
            drive.step("조회 티켓", copies(root.to_path_buf(), Some("T-0001"), false))?;
        }
        "놓기" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            drive.step("증거 없음", abandon("a1", false, None, None))?;
            drive.step("종료 확인 놓기", abandon("a1", true, None, None))?;
            drive.step("다시 실행", abandon("a1", true, None, None))?;
            drive.step("다시 준비", prepare("a2", "T-0001", "architect", None))?;
            drive.fill("a2", "\n산출.\n");
            drive.step("산출 있음", abandon("a2", true, None, None))?;
            drive.step("선언 둘", abandon("a2", true, Some(2), Some("사유")))?;
            drive.step("여러 줄 사유", abandon("a2", true, None, Some("a\nb")))?;
            drive.step("없는 대체 순번", abandon("a2", true, Some(4), None))?;
            drive.step("폐기", abandon("a2", true, None, Some("잘못된 방향")))?;
            drive.step("놓은 사본 돌려받기", collect("a2"))?;
            drive.step("둘째 준비", prepare("b1", "T-0002", "architect", None))?;
            drive.fill("b1", "\n설계.\n");
            drive.step("돌려받기", collect("b1"))?;
            drive.step("돌려받은 사본 놓기", abandon("b1", true, None, None))?;
            drive.step("developer 준비", prepare("d1", "T-0001", "developer", None))?;
            drive.step("code-reviewer 준비", prepare("r1", "T-0001", "code-reviewer", None))?;
            drive.step("중간 순번 놓기", abandon("d1", true, None, None))?;
            drive.review_output("r1");
            drive.step("대체 순번 놓기", abandon("r1", true, Some(1), None))?;
            drive.step("셋째 준비", prepare("e1", "T-0002", "developer", None))?;
            std::fs::remove_dir_all(drive.plans["e1"].parent().expect("티켓 자리")).expect("자리 지우기");
            std::fs::remove_file(board.join("tickets/rounds/T-0002/02-developer.md")).expect("board 라운드 지우기");
            drive.step("자산 둘 다 없음", abandon("e1", true, None, None))?;
            drive.step("자산 둘 다 없음 폐기", abandon("e1", true, None, Some("커밋 전 사고")))?;
        }
        "거절과 지우기" => {
            drive.step("architect 준비", prepare("a1", "T-0001", "architect", None))?;
            let stranger = slot.join("stranger.md");
            std::fs::write(&stranger, "x\n").expect("낯선 파일");
            drive.step("준비 안 한 경로", collect_path(stranger.clone()))?;
            std::fs::remove_file(&stranger).expect("낯선 파일 지우기");
            drive.fill("a1", "\n설계.\n");
            let board_round = board.join("tickets/rounds/T-0001/01-architect.md");
            let kept = std::fs::read(&board_round).expect("board 라운드");
            std::fs::remove_file(&board_round).expect("board 라운드 지우기");
            drive.step("board 라운드 없음", collect("a1"))?;
            std::fs::write(&board_round, kept).expect("board 라운드 되살리기");
            let other = drive.plans["a1"].parent().and_then(Path::parent).expect("run-dir").join("T-0002/01-architect.md");
            drive.step("다른 티켓 자리", collect_path(other))?;
            drive.step("되살린 뒤 돌려받기", collect("a1"))?;
            drive.step("developer 준비", prepare("v1", "T-0001", "developer", None))?;
            drive.developer_output("v1");
            drive.set_lease(None);
            drive.step("검증 정하지 않음 멈춤", collect("v1"))?;
            drive.set_lease(Some("command: true"));
            drive.step("명령 검증 architect 준비", prepare("a2", "T-0002", "architect", None))?;
            drive.put_no_tests_contract("a2");
            drive.step("시험 없음 사유 계약 돌려받기", collect("a2"))?;
            drive.step("명령 검증 developer 준비", prepare("v2", "T-0002", "developer", None))?;
            drive.developer_output("v2");
            read_only_dir(&drive.plans["v2"].parent().expect("티켓 자리").join("rounds"));
            drive.step("명령 검증 developer 돌려받기(읽기 전용 run-dir 지우기)", collect("v2"))?;
        }
        other => panic!("모르는 묶음: {other}"),
    }
    Ok(drive.lines)
}

/// 폴더를 읽기 전용(0500)으로. Windows 에서는 바꾸지 않는다(대조의 권한 칸도 빈 글이다).
fn read_only_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o500)).expect("읽기 전용");
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn option_value(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap_or_else(|| panic!("{name} 가 없다"));
    args[at + 1].clone()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(option_value(&args, "--home")).canonicalize().expect("홈 뿌리");
    let root = PathBuf::from(display(&root).trim_start_matches(r"\\?\"));
    let bundle = option_value(&args, "--bundle");
    let out_file = PathBuf::from(option_value(&args, "--out"));
    match run(&root, &bundle) {
        Ok(lines) => std::fs::write(out_file, lines.iter().map(|line| format!("{line}\n")).collect::<String>()).expect("결과 파일"),
        Err(PmError::Engine(error)) => {
            for line in error.lines() {
                eprintln!("{line}");
            }
            std::process::exit(1);
        }
        Err(PmError::Reject(message)) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
