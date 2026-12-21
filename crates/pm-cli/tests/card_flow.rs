//! 부트스트랩 명령 카드 흐름 시험(9단계 R9-08 · Python `tests/test_command_card_usability.py` 의 비라이브 카드 흐름 10함수).
//!
//! 카드(`pm_core::bootstrap_card::command_card_markdown`)의 실행 줄을 사용자 입력 자리(제목·티켓 번호·묶음 이름·슬롯)만 카드 문구와
//! 발행 출력의 값으로 바꿔 설치 홈에서 그대로 돌린다. 줄의 첫 낱말 `pm` 은 시험이 빌드한 실행 파일(`--home <설치 홈>`)로 돈다(설치는
//! 아직 홈에 `.project_manager/bin/pm` 을 두지 않는다). 낱말 나누기는 `shlex_split` 이고 셸을 거치지 않는다.
//! 하네스는 `import_support::Lab` 의 가짜 하네스 폴더만 PATH 에 있다.

use crate::common::{git, Run};
use crate::import_support::{rel, Lab};
use pm_core::bootstrap_card::command_card_markdown;
use pm_core::shell_policy::shlex_split;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const CARD_TASK: &str = "demo-task";
const PROBE_TITLE: &str = "card usability probe";
const TICKETS: &str = ".project_manager/wiki/tickets";
const MULTIREPO_TASK: &str = "release-cluster";
const MULTIREPO_REPOS: [&str; 2] = ["repoa", "repob"];
const MULTIREPO_TICKET: &str = "<TICKET_ID>";
const CLUSTER_FILE: &str = "cluster-done.txt";
const INTEGRATION_SLOT: usize = 1;
const WORK_SLOT: usize = 2;
/// 카드 줄의 주석 구분(공백 둘과 `#`).
const COMMENT_MARK: &str = "  #";
/// 폴더를 지목하지 않은 부름이 폴더 여럿 앞에서 멈출 때 오류 글에 든 말.
const AMBIGUOUS: &str = "모호";

/// `(하위 명령 이름, 첫 하위 명령 또는 None)` — `pm board new` 는 `("board", Some("new"))`, `pm finish <T-NNNN>` 은 `("finish", None)`.
type Key = (&'static str, Option<&'static str>);

const BOARD_NEW: Key = ("board", Some("new"));
const BOARD_CLUSTER: Key = ("board", Some("cluster"));
const BOARD_PROMOTE: Key = ("board", Some("promote"));
const BOARD_TIER: Key = ("board", Some("tier"));
const BOARD_SHOW: Key = ("board", Some("show"));
const BOARD_LINT: Key = ("board", Some("lint"));
const BOARD_CLAIM: Key = ("board", Some("claim"));
const BOARD_REGRESSION: Key = ("board", Some("regression"));
const WORKTREE_SWITCH: Key = ("worktree", Some("switch"));
const FINISH: Key = ("finish", None);
const CONFIG_ALLOC: Key = ("config", Some("alloc"));
const CONFIG_TASK: Key = ("config", Some("task"));
const CONFIG_RELEASE: Key = ("config", Some("release"));
/// 카드 줄 순서 = 실행 순서다(board 구성과 무관한 한 순서).
const CARD_FLOW: [Key; 8] = [BOARD_NEW, BOARD_CLUSTER, BOARD_PROMOTE, BOARD_TIER, BOARD_SHOW, BOARD_LINT, BOARD_CLAIM, WORKTREE_SWITCH];

// ---------------------------------------------------------------- 카드 읽기

fn render_card(task: &str) -> String {
    command_card_markdown(task, "/", false)
}

/// 카드의 실행 줄 하나: 줄 키, 주석을 뗀 줄, 카드 안 줄 번호.
struct CardLine {
    key: (String, Option<String>),
    body: String,
    index: usize,
}

/// 카드 실행 줄(스킬 줄·글 줄·`pm` 으로 시작하지 않는 줄은 뺀다) 가운데 키마다 처음 나온 줄.
fn card_lines(card: &str) -> Vec<CardLine> {
    let mut found: Vec<CardLine> = Vec::new();
    for (index, raw) in card.lines().enumerate() {
        let body = raw.split(COMMENT_MARK).next().unwrap().trim();
        if body.split_whitespace().next() != Some("pm") {
            continue;
        }
        let key = line_key(body);
        if found.iter().all(|line| line.key != key) {
            found.push(CardLine { key, body: body.to_string(), index });
        }
    }
    found
}

fn line_key(body: &str) -> (String, Option<String>) {
    let words: Vec<&str> = body.split_whitespace().collect();
    let sub = words.get(2).filter(|word| word.chars().all(char::is_alphabetic)).map(|word| word.to_string());
    (words[1].to_string(), sub)
}

fn owned_key(key: Key) -> (String, Option<String>) {
    (key.0.to_string(), key.1.map(str::to_string))
}

fn line_of(card: &str, key: Key) -> String {
    let wanted = owned_key(key);
    card_lines(card).into_iter().find(|line| line.key == wanted).unwrap_or_else(|| panic!("카드에 {key:?} 줄이 없다:\n{card}")).body
}

fn position_of(card: &str, key: Key) -> usize {
    let wanted = owned_key(key);
    card_lines(card).into_iter().find(|line| line.key == wanted).unwrap_or_else(|| panic!("카드에 {key:?} 줄이 없다")).index
}

/// 카드 실행 줄 키 → 그 줄의 주석과 바로 아래 `⚠` 줄들(순서·전제 설명). 같은 키가 다시 나오면 처음 줄의 설명만 쓴다.
fn card_notes(card: &str) -> BTreeMap<(String, Option<String>), String> {
    let mut notes: BTreeMap<(String, Option<String>), String> = BTreeMap::new();
    let mut current: Option<(String, Option<String>)> = None;
    for raw in card.lines() {
        let body = raw.trim();
        if body.split_whitespace().next() == Some("pm") {
            let (command, comment) = body.split_once(COMMENT_MARK).unwrap_or((body, ""));
            let key = line_key(command.trim());
            current = if notes.contains_key(&key) { None } else { Some(key) };
            if let Some(key) = &current {
                notes.insert(key.clone(), comment.trim().to_string());
            }
        } else if body.starts_with('⚠') && current.is_some() {
            let key = current.clone().unwrap();
            notes.get_mut(&key).unwrap().push_str(&format!(" {body}"));
        } else {
            current = None;
        }
    }
    notes
}

fn note_of(card: &str, key: Key) -> String {
    card_notes(card).remove(&owned_key(key)).unwrap_or_else(|| panic!("카드에 {key:?} 줄 설명이 없다"))
}

/// 카드 묶음 이름 자리(`cluster new <ticket-group>`) 바로 다음 줄의 (예시 이름, 거부되는 티켓 ID 모양).
fn card_name_rule(card: &str) -> (String, String) {
    let lines: Vec<&str> = card.lines().collect();
    let index = lines.iter().position(|line| line.contains("pm board cluster new <ticket-group>")).expect("카드에 묶음 이름 자리 줄이 없다");
    let rule = lines[index + 1];
    let quoted = |after: &str| -> String {
        let tail = rule.split_once(after).unwrap_or_else(|| panic!("카드가 묶음 이름 자리의 규칙·예시를 주지 않는다: {rule:?}")).1;
        tail.split('`').next().unwrap().to_string()
    };
    (quoted("예: `"), quoted("티켓 ID 모양(`"))
}

/// 카드의 `<slot>` 정의(`<slot>=work/<repo>_<N>`)를 실제 저장소 이름·슬롯 번호로 채운다.
fn card_slot_value(card: &str, repo: &str, number: usize) -> String {
    let form = card.split_once("<slot>=").expect("카드가 <slot> 형식을 정의하지 않는다").1.split(')').next().unwrap();
    form.replace("<repo>", repo).replace("<N>", &number.to_string())
}

/// `<T-NNNN>` 를 `T-NNNN` 보다 먼저 바꾼다(꺾쇠 자리가 남지 않게).
fn card_fills(tid: &str, cluster: &str, slot: &str) -> Vec<(&'static str, String)> {
    vec![("\"<제목>\"", format!("\"{cluster} card probe\"")), ("<T-NNNN>", tid.into()), ("T-NNNN", tid.into()), ("<ticket-group>", cluster.into()), ("<slot>", slot.into())]
}

fn title_fill(title: &str) -> Vec<(&'static str, String)> {
    vec![("\"<제목>\"", format!("\"{title}\""))]
}

fn work_branch(task: &str, number: usize) -> String {
    if number == 1 { task.to_string() } else { format!("{task}-work") }
}

/// 발행 출력 `created T-NNNN …` 의 티켓 ID.
fn created_ticket_id(run: &Run) -> String {
    let line = run.out.lines().find(|line| line.starts_with("created T-")).unwrap_or_else(|| panic!("{}", run.out));
    line["created ".len()..].split(' ').next().unwrap().to_string()
}

/// frontmatter 의 `key: 값` 한 줄 값.
fn field(path: &Path, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    std::fs::read_to_string(path).unwrap().lines().find_map(|line| line.strip_prefix(&prefix).map(|value| value.trim().to_string()))
}

/// `## 제목` 부터 첫 빈 줄까지를 `body` 로 바꾼다(본문 자리표시자 채우기).
fn replace_section(text: &str, heading: &str, body: &str) -> String {
    let start_mark = format!("## {heading}\n");
    let start = text.find(&start_mark).unwrap_or_else(|| panic!("티켓에 `## {heading}` 가 없다")) + start_mark.len();
    let end = start + text[start..].find("\n\n").expect("절 끝이 없다") + 2;
    format!("{}{body}\n\n{}", &text[..start], &text[end..])
}

// ---------------------------------------------------------------- 채택자

/// 설치한 채택자 홈 하나(임시 뿌리·가짜 하네스 포함).
struct Adopter {
    lab: Lab,
    home: PathBuf,
    name: String,
}

impl Adopter {
    /// 설치 → 기준 커밋 → 작업 폴더 `folders` 개 만들기 → task 새로 만들고 폴더 `folders` 개 빌리기 → 폴더마다 검증 방법 `none`.
    /// 새 폴더는 브랜치 없이 만들어진다(`task branch` 는 부르는 쪽이 한다).
    fn guided(tag: &str, harness: &str, folders: usize) -> Adopter {
        let lab = Lab::new(tag);
        let home = lab.installed("adopter", harness, &[]);
        git(&lab.tmp, &home, &["config", "user.email", "t0956@example.invalid"]);
        git(&lab.tmp, &home, &["config", "user.name", "t0956"]);
        let adopter = Adopter { lab, home, name: "adopter".into() };
        for _ in 0..folders {
            adopter.ok(&["config", "worktree", "add", "adopter", "--user-ack", "adopter"]);
        }
        adopter.ok(&["config", "task", "new", CARD_TASK]);
        for _ in 0..folders {
            adopter.ok(&["config", "alloc", "adopter", "--task", CARD_TASK]);
        }
        for number in 1..=folders {
            adopter.ok(&["config", "verify", &format!("work/adopter_{number}"), "none"]);
        }
        adopter
    }

    /// `guided` 에 카드의 `task branch` 줄을 폴더마다 실행해 작업 브랜치까지 만든 홈.
    fn card_adopter(tag: &str, harness: &str, folders: usize) -> Adopter {
        let adopter = Adopter::guided(tag, harness, folders);
        adopter.task_branch("adopter", CARD_TASK, 1..=folders);
        adopter
    }

    fn pm(&self, args: &[&str]) -> Run {
        self.lab.pm(&self.home, args)
    }

    fn ok(&self, args: &[&str]) -> Run {
        let run = self.pm(args);
        assert_eq!(run.code, 0, "{args:?}\n{}\n{}", run.out, run.err);
        run
    }

    fn git_dir(&self, repo: &str) -> String {
        self.home.join(".repos").join(format!("{repo}.git")).display().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.lab.tmp, &self.home, args)
    }

    /// 그 저장소 공용 저장소의 기본 브랜치(설치·등록이 areas base 로 적은 값).
    fn base_branch(&self, repo: &str) -> String {
        self.git(&["--git-dir", &self.git_dir(repo), "symbolic-ref", "--short", "HEAD"]).trim().to_string()
    }

    /// 카드의 `task branch` 줄을 폴더마다 채워 실행한다. 통합 폴더(1번)는 task 이름, 그 밖은 `<task>-work` 브랜치다.
    fn task_branch(&self, repo: &str, task: &str, numbers: impl IntoIterator<Item = usize>) {
        let line = line_of(&render_card(task), CONFIG_TASK);
        let base = self.base_branch(repo);
        for number in numbers {
            let fills = vec![("<task>", task.to_string()), ("<slot>", format!("work/{repo}_{number}")), ("<branch>", work_branch(task, number)), ("<base>", base.clone())];
            self.card_ok(&line, &fills, &[]);
        }
    }

    /// 카드 줄의 입력 자리만 채워 그대로 실행한다(rc 단언은 부르는 쪽). 첫 낱말 `pm` 은 시험 실행 파일이다.
    fn card_run(&self, line: &str, fills: &[(&str, String)], extra: &[&str]) -> Run {
        let mut filled = line.to_string();
        for (placeholder, value) in fills {
            filled = filled.replace(placeholder, value);
        }
        let words = shlex_split(&filled).unwrap_or_else(|error| panic!("{filled}: {error:?}"));
        assert_eq!(words[0], "pm", "{filled}");
        let mut args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        args.extend_from_slice(extra);
        self.pm(&args)
    }

    fn card_ok(&self, line: &str, fills: &[(&str, String)], extra: &[&str]) -> Run {
        let run = self.card_run(line, fills, extra);
        assert_eq!(run.code, 0, "{line}\n{}\n{}", run.out, run.err);
        run
    }

    fn tickets_in(&self, status: &str) -> BTreeSet<String> {
        let dir = rel(&self.home, &format!("{TICKETS}/{status}"));
        match std::fs::read_dir(dir) {
            Ok(entries) => entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("T-") && name.ends_with(".md")).collect(),
            Err(_) => BTreeSet::new(),
        }
    }

    /// 티켓 파일(상태 폴더 어디든 정확히 하나).
    fn ticket(&self, tid: &str) -> PathBuf {
        let mut found = Vec::new();
        for status in std::fs::read_dir(rel(&self.home, TICKETS)).unwrap().flatten() {
            if !status.path().is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(status.path()).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&format!("{tid}-")) && name.ends_with(".md") {
                    found.push(entry.path());
                }
            }
        }
        assert_eq!(found.len(), 1, "{tid}: {found:?}");
        found.remove(0)
    }

    fn ticket_state(&self, tid: &str) -> String {
        self.ticket(tid).parent().unwrap().file_name().unwrap().to_string_lossy().into_owned()
    }

    /// promote 전 본문 자리표시자 채우기(사람이 하는 일). `touches` 는 frontmatter 목록.
    fn fill_ticket(&self, tid: &str, touches: &[&str]) {
        let path = self.ticket(tid);
        let mut text = std::fs::read_to_string(&path).unwrap();
        for (heading, body) in [("목표", "카드 흐름 확인."), ("인터페이스", "없음."), ("결정", "없음."), ("참고", "- 없음")] {
            text = replace_section(&text, heading, body);
        }
        text = replace_section(&text, "완료 조건 (Definition of Done)", "- [ ] 카드 흐름 확인");
        if !touches.is_empty() {
            assert!(text.contains("touches: []"), "{text}");
            let listed: String = touches.iter().map(|item| format!("\n- {item}")).collect();
            text = text.replacen("touches: []", &format!("touches:{listed}"), 1);
        }
        std::fs::write(path, text).unwrap();
    }

    fn check_dod(&self, tid: &str) {
        let path = self.ticket(tid);
        let text = std::fs::read_to_string(&path).unwrap().replace("- [ ] ", "- [x] ");
        std::fs::write(path, text).unwrap();
    }

    fn cluster_dir(&self) -> PathBuf {
        rel(&self.home, &format!("{TICKETS}/clusters"))
    }

    fn cluster_names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.cluster_dir()).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// 묶음의 base_branch(머지 대상) — `board cluster show` 의 `base_branch:` 줄 값.
    fn cluster_base(&self, cluster: &str) -> String {
        let shown = self.ok(&["board", "cluster", "show", cluster]);
        let values: Vec<String> = shown.out.lines().filter_map(|line| line.trim().strip_prefix("base_branch:").map(|value| value.trim().to_string())).collect();
        assert_eq!(values.len(), 1, "{}", shown.out);
        values.into_iter().next().unwrap()
    }

    /// 저장소 공용 저장소의 브랜치 `base` 의 파일 내용(없으면 None).
    fn file_on_branch(&self, repo: &str, base: &str, relpath: &str) -> Option<String> {
        let shown = std::process::Command::new("git")
            .args(["--git-dir", &self.git_dir(repo), "show", &format!("{base}:{relpath}")])
            .env("PATH", self.lab.git_path())
            .output()
            .unwrap();
        shown.status.success().then(|| String::from_utf8_lossy(&shown.stdout).into_owned())
    }
}

// ---------------------------------------------------------------- 시험

/// Python `test_card_attempt_home_issues_first_ticket_first_try` — 라이브 카드 시험의 시도 홈(하네스마다 설치한 홈에 카드의 `task branch`
/// 줄까지 마친 상태)에서 카드의 발행 줄이 첫 시도에 0 이다. `task branch` 를 건너뛰면 발행이 `브랜치 위에 있지 않다` 로 1 이다.
#[test]
fn attempt_home_issues_first_ticket_first_try() {
    for harness in ["claude", "opencode"] {
        let adopter = Adopter::card_adopter(&format!("cf-attempt-{harness}"), harness, 1);
        let line = line_of(&render_card(CARD_TASK), BOARD_NEW);
        created_ticket_id(&adopter.card_ok(&line, &title_fill(PROBE_TITLE), &[]));
    }
}

/// Python `test_t0956_card_commands_close_first_ticket` — 작업 폴더 1개 채택자에서 카드 줄만으로 코드 변경 없는 첫 티켓이 닫힌다.
/// new·cluster new·promote·tier·claim·switch·finish·release 줄의 입력 자리를 카드 문구(묶음 이름 예시·`<slot>` 정의)와 발행 출력(티켓 ID)의
/// 값으로만 채워 실행한다. 묶음 이름 자리에 티켓 ID 를 넣은 줄은 예약으로 거부되고 아무것도 쓰지 않는다. 종결 줄은 switch 뒤이고, switch 전
/// 종결·dry-run 은 작업 트리 해소에서 1 이며 아무것도 쓰지 않는다.
#[test]
fn card_lines_close_first_ticket() {
    let adopter = Adopter::card_adopter("cf-close", "claude", 1);
    let card = render_card(CARD_TASK);
    let (example, _reserved) = card_name_rule(&card);
    let slot = card_slot_value(&card, &adopter.name, 1);
    let tid = created_ticket_id(&adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &[]));
    let fills = card_fills(&tid, &example, &slot);
    adopter.fill_ticket(&tid, &[]);
    let before = adopter.cluster_names();
    let refused = adopter.card_run(&line_of(&card, BOARD_CLUSTER), &card_fills(&tid, &tid, &slot), &[]);
    assert!(refused.code == 1 && refused.err.contains("예약"), "{}\n{}", refused.out, refused.err);
    assert_eq!(adopter.cluster_names(), before);
    for key in [BOARD_CLUSTER, BOARD_PROMOTE, BOARD_TIER, BOARD_SHOW, BOARD_LINT, BOARD_CLAIM] {
        adopter.card_ok(&line_of(&card, key), &fills, &[]);
    }
    adopter.check_dod(&tid);
    assert!(note_of(&card, FINISH).contains("switch 뒤"), "{}", note_of(&card, FINISH));
    assert!(note_of(&card, WORKTREE_SWITCH).contains("코드 변경이 없어도"), "{}", note_of(&card, WORKTREE_SWITCH));
    let finish = line_of(&card, FINISH);
    for extra in [&["--dry-run"][..], &[][..]] {
        let early = adopter.card_run(&finish, &fills, extra);
        assert!(early.code == 1 && early.err.contains("작업 트리 해소"), "{}\n{}", early.out, early.err);
    }
    assert_eq!(adopter.tickets_in("claimed"), BTreeSet::from([adopter.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));
    adopter.card_ok(&line_of(&card, WORKTREE_SWITCH), &fills, &[]);
    adopter.card_ok(&finish, &fills, &[]);
    adopter.card_ok(&line_of(&card, CONFIG_RELEASE), &fills, &[]);

    assert_eq!(adopter.tickets_in("done"), BTreeSet::from([adopter.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));
    assert!(std::fs::read_to_string(adopter.cluster_dir().join(format!("C-{example}.md"))).unwrap().contains("status: closed"));
}

/// Python `test_t0960_card_draft_notes_follow_board_shape` — 카드의 new·promote·claim 설명과 줄 순서가 두 board 구성에서 같은 한 가지로
/// 참이다. 카드는 구성 조건 문구 없이 평서문을 쓰고, 줄은 new → cluster new → promote → tier → show → lint → claim → switch 순서다. 기본 구성에서
/// 그 순서로 new·cluster new·promote 를 실행하면 티켓은 `open/` 에 있고 promote 는 0 으로 그대로 둔다.
#[test]
fn draft_notes_follow_board_shape() {
    let adopter = Adopter::card_adopter("cf-draft", "claude", 1);
    let card = render_card(CARD_TASK);
    for key in [BOARD_NEW, BOARD_PROMOTE, BOARD_CLAIM] {
        let note = note_of(&card, key);
        assert!(!note.contains("공유 board") && !note.contains("draft 로 생성"), "{key:?}: {note}");
    }
    let promote = note_of(&card, BOARD_PROMOTE);
    assert!(promote.contains("이미 open 이면 그대로 둔다"), "{promote}");
    assert!(promote.contains("cluster new 뒤"), "{promote}");
    let positions: Vec<usize> = CARD_FLOW.iter().map(|key| position_of(&card, *key)).collect();
    let mut sorted = positions.clone();
    sorted.sort();
    assert_eq!(positions, sorted);

    let tid = created_ticket_id(&adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("draft shape probe"), &[]));
    let opened = BTreeSet::from([adopter.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]);
    assert_eq!(adopter.tickets_in("open"), opened);
    adopter.fill_ticket(&tid, &[]);
    let fills = card_fills(&tid, &card_name_rule(&card).0, &card_slot_value(&card, &adopter.name, 1));
    for key in [BOARD_CLUSTER, BOARD_PROMOTE] {
        adopter.card_ok(&line_of(&card, key), &fills, &[]);
    }
    assert_eq!(adopter.tickets_in("open"), opened);
}

/// Python `test_t0956_card_integration_folder_merges_code_change` — 작업 폴더 2개면 카드 경고대로 `--repo --slot` 을 붙여 코드 변경이
/// 머지된다. 발행·claim 은 작업 폴더(2번), 묶음 선언은 통합 폴더(1번)를 지목하고 switch 는 2번을 묶음 브랜치로 옮긴다. touches 에 선언한
/// probe.txt 를 2번에서 커밋하면 종결이 통합 브랜치(묶음 기록의 base_branch)에 머지한다.
#[test]
fn integration_folder_merges_code_change() {
    let adopter = Adopter::card_adopter("cf-integration", "claude", 2);
    let repo = adopter.name.clone();
    let card = render_card(CARD_TASK);
    let (work, integration) = (["--repo", &repo, "--slot", "2"], ["--repo", &repo, "--slot", "1"]);
    // 폴더 2개의 지목 규칙은 발행·묶음 선언·claim·회귀 줄 옆에 있고, 지목 없는 발행 줄은 1 이다.
    for key in [BOARD_NEW, BOARD_CLUSTER, BOARD_CLAIM, BOARD_REGRESSION] {
        assert!(note_of(&card, key).contains("`--repo <repo> --slot <N>`"), "{key:?}: {}", note_of(&card, key));
    }
    for phrase in ["cluster new 에 지목하지 않은 폴더", "switch 뒤 그 폴더에서 고친다"] {
        assert!(note_of(&card, WORKTREE_SWITCH).contains(phrase), "{phrase}: {}", note_of(&card, WORKTREE_SWITCH));
    }
    let ambiguous = adopter.card_run(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &[]);
    assert!(ambiguous.code == 1 && ambiguous.err.contains(AMBIGUOUS), "{}\n{}", ambiguous.out, ambiguous.err);
    let tid = created_ticket_id(&adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &work));
    let fills = card_fills(&tid, &card_name_rule(&card).0, &card_slot_value(&card, &repo, 2));
    adopter.fill_ticket(&tid, &["probe.txt"]);
    adopter.card_ok(&line_of(&card, BOARD_CLUSTER), &fills, &integration);
    adopter.card_ok(&line_of(&card, BOARD_PROMOTE), &fills, &[]);
    adopter.card_ok(&line_of(&card, BOARD_TIER), &fills, &[]);
    adopter.card_ok(&line_of(&card, BOARD_CLAIM), &fills, &work);
    adopter.card_ok(&line_of(&card, WORKTREE_SWITCH), &fills, &[]);
    let folder = rel(&adopter.home, &format!("work/{repo}_2"));
    std::fs::write(folder.join("probe.txt"), "hello from card\n").unwrap();
    git(&adopter.lab.tmp, &folder, &["add", "probe.txt"]);
    git(&adopter.lab.tmp, &folder, &["commit", "-q", "-m", "probe"]);
    adopter.check_dod(&tid);
    adopter.card_ok(&line_of(&card, FINISH), &fills, &[]);

    let base = adopter.cluster_base(&fills[3].1);
    assert_eq!(adopter.file_on_branch(&repo, &base, "probe.txt").as_deref(), Some("hello from card\n"));
    assert_eq!(adopter.tickets_in("done"), BTreeSet::from([adopter.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));
}

/// Python `test_t0958_card_one_folder_code_change_borrows_second_folder` — 폴더 1개 채택자의 코드 변경은 카드대로 cluster new 전에 폴더를
/// 하나 더 빌려야 머지된다. 폴더 1개 그대로 카드 줄을 따르면 종결이 통합 브랜치를 든 폴더를 찾지 못해 선검사 1 이고 아무것도 쓰지 않는다.
/// 카드 alloc 경고대로 alloc 을 한 번 더 하면 풀 소진 1 과 사용자 승인 명령이 나오고, 그 명령(사용자 몫)을 실행한 뒤 폴더 2개 흐름으로
/// touches 의 probe.txt 가 통합 브랜치(묶음 기록의 base_branch)에 머지된다.
#[test]
fn one_folder_code_change_borrows_second_folder() {
    let one = Adopter::card_adopter("cf-one", "claude", 1);
    let card = render_card(CARD_TASK);
    assert!(
        card.lines().any(|line| line.trim().starts_with('⚠') && line.contains("cluster new 전에") && line.contains("alloc")),
        "카드가 폴더 2개 전제를 말하지 않는다"
    );
    let tid = created_ticket_id(&one.card_ok(&line_of(&card, BOARD_NEW), &title_fill("code probe"), &[]));
    let fills = card_fills(&tid, &card_name_rule(&card).0, &card_slot_value(&card, &one.name, 1));
    one.fill_ticket(&tid, &["probe.txt"]);
    for key in [BOARD_CLUSTER, BOARD_PROMOTE, BOARD_TIER, BOARD_CLAIM, WORKTREE_SWITCH] {
        one.card_ok(&line_of(&card, key), &fills, &[]);
    }
    std::fs::write(rel(&one.home, "work/adopter_1/probe.txt"), "hello\n").unwrap();
    one.check_dod(&tid);
    let blocked = one.card_run(&line_of(&card, FINISH), &fills, &[]);
    assert!(blocked.code == 1 && blocked.err.contains("체크아웃한 작업 트리를 찾지 못했다"), "{}", blocked.err);
    assert_eq!(one.tickets_in("claimed"), BTreeSet::from([one.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));

    let two = Adopter::card_adopter("cf-two", "claude", 1);
    let repo = two.name.clone();
    let alloc = line_of(&card, CONFIG_ALLOC);
    let exhausted = two.card_run(&alloc, &[("<repo>", repo.clone())], &[]);
    let output = format!("{}{}", exhausted.out, exhausted.err);
    let approved = output.split("`pm-config worktree add ").nth(1).map(|tail| tail.split('`').next().unwrap().to_string());
    assert!(exhausted.code == 1 && approved.is_some(), "{output}");
    let approved = format!("worktree add {}", approved.unwrap());
    let words = shlex_split(&format!("config {approved}")).unwrap();
    let args: Vec<&str> = words.iter().map(String::as_str).collect();
    two.ok(&args);
    two.task_branch(&repo, CARD_TASK, [2]);
    two.ok(&["config", "verify", &format!("work/{repo}_2"), "none"]);
    let (work, integration) = (["--repo", &repo, "--slot", "2"], ["--repo", &repo, "--slot", "1"]);
    let tid = created_ticket_id(&two.card_ok(&line_of(&card, BOARD_NEW), &title_fill("code probe"), &work));
    let fills = card_fills(&tid, &card_name_rule(&card).0, &card_slot_value(&card, &repo, 2));
    two.fill_ticket(&tid, &["probe.txt"]);
    two.card_ok(&line_of(&card, BOARD_CLUSTER), &fills, &integration);
    two.card_ok(&line_of(&card, BOARD_PROMOTE), &fills, &[]);
    two.card_ok(&line_of(&card, BOARD_TIER), &fills, &[]);
    two.card_ok(&line_of(&card, BOARD_CLAIM), &fills, &work);
    two.card_ok(&line_of(&card, WORKTREE_SWITCH), &fills, &[]);
    std::fs::write(rel(&two.home, &format!("work/{repo}_2/probe.txt")), "hello\n").unwrap();
    two.check_dod(&tid);
    two.card_ok(&line_of(&card, FINISH), &fills, &[]);
    let base = two.cluster_base(&fills[3].1);
    assert_eq!(two.file_on_branch(&repo, &base, "probe.txt").as_deref(), Some("hello\n"));
    assert_eq!(two.tickets_in("done"), BTreeSet::from([two.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));
}

/// 저장소 둘을 등록하고 저장소마다 작업 폴더를 `folders` 개 만든 홈(공용 저장소 원본은 임시 뿌리의 로컬 git 저장소).
fn multirepo_home(tag: &str, folders: usize) -> Adopter {
    let lab = Lab::new(tag);
    let home = lab.installed("adopter", "claude", &[]);
    git(&lab.tmp, &home, &["config", "user.email", "t0956@example.invalid"]);
    git(&lab.tmp, &home, &["config", "user.name", "t0956"]);
    let adopter = Adopter { lab, home, name: "adopter".into() };
    for repo in MULTIREPO_REPOS {
        let origin = adopter.lab.repo(&format!("origin-{repo}"));
        std::fs::write(origin.join("README.md"), format!("# {repo}\n")).unwrap();
        adopter.lab.commit(&origin);
        adopter.ok(&["config", "repo", "add", repo, "--git", &origin.display().to_string(), "--owner", "bootstrap"]);
        for _ in 0..folders {
            adopter.ok(&["config", "worktree", "add", repo, "--user-ack", repo]);
        }
    }
    adopter
}

/// 다중 저장소 홈에서 task 가 저장소마다 폴더 `folders` 개를 빌리고 폴더마다 검증 방법 `none` 을 둔다.
fn borrow_multirepo_folders(adopter: &Adopter, task: &str, folders: usize) {
    adopter.ok(&["config", "task", "new", task]);
    for repo in MULTIREPO_REPOS {
        for _ in 0..folders {
            adopter.ok(&["config", "alloc", repo, "--task", task]);
        }
    }
    for repo in MULTIREPO_REPOS {
        for number in 1..=folders {
            adopter.ok(&["config", "verify", &format!("work/{repo}_{number}"), "none"]);
        }
    }
}

/// Python `test_t0958_card_multirepo_one_folder_each_closes_first_ticket` — 저장소마다 폴더 1개를 빌린 다중 저장소 task 가 카드대로 첫
/// 티켓을 닫는다. 카드의 폴더 수는 두 범위다: 지목 여부(new·cluster new·claim·regression)는 task 의 폴더 수이고, 통합·작업 폴더 구분과 코드
/// 변경의 폴더 2개 확보는 같은 저장소의 폴더 수다. task 가 repoa_1·repob_1 을 보유하면 `--task` 만의 new·cluster new 는 1(모호)이고, repoa
/// 1번을 지목해 발행·선언·claim 한 뒤 switch 는 같은 저장소의 폴더 1개인 repoa_1 이다. 지목하지 않은 다른 저장소 폴더 repob_1 은 1 이다.
#[test]
fn multirepo_one_folder_each_closes_first_ticket() {
    let home = multirepo_home("cf-multi-one", 1);
    let (repo, other) = (MULTIREPO_REPOS[0], MULTIREPO_REPOS[1]);
    borrow_multirepo_folders(&home, CARD_TASK, 1);
    for name in MULTIREPO_REPOS {
        home.task_branch(name, CARD_TASK, [1]);
    }
    let card = render_card(CARD_TASK);
    let alloc_warning = card.lines().find(|line| line.trim().starts_with('⚠') && line.contains("cluster new 전에") && line.contains("alloc")).expect("alloc 경고");
    assert!(alloc_warning.contains("같은 저장소의 작업 폴더 2개"), "{alloc_warning}");
    assert!(note_of(&card, WORKTREE_SWITCH).contains("같은 저장소의 폴더 1개면 그 폴더"));
    for key in [BOARD_NEW, BOARD_CLUSTER, BOARD_CLAIM, BOARD_REGRESSION] {
        assert!(note_of(&card, key).contains("task 의 폴더가"), "{key:?}: {}", note_of(&card, key));
    }
    let pick = ["--repo", repo, "--slot", "1"];
    let ambiguous = home.card_run(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &[]);
    assert!(ambiguous.code == 1 && ambiguous.err.contains(AMBIGUOUS), "{}\n{}", ambiguous.out, ambiguous.err);
    let tid = created_ticket_id(&home.card_ok(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &pick));
    let (example, _reserved) = card_name_rule(&card);
    let fills = card_fills(&tid, &example, &card_slot_value(&card, repo, 1));
    home.fill_ticket(&tid, &[]);
    let ambiguous = home.card_run(&line_of(&card, BOARD_CLUSTER), &fills, &[]);
    assert!(ambiguous.code == 1 && ambiguous.err.contains(AMBIGUOUS), "{}\n{}", ambiguous.out, ambiguous.err);
    home.card_ok(&line_of(&card, BOARD_CLUSTER), &fills, &pick);
    for key in [BOARD_PROMOTE, BOARD_TIER, BOARD_SHOW, BOARD_LINT] {
        home.card_ok(&line_of(&card, key), &fills, &[]);
    }
    home.card_ok(&line_of(&card, BOARD_CLAIM), &fills, &pick);
    // 지목하지 않은 다른 저장소의 폴더를 `<slot>` 자리에 채운 줄.
    let wrong_fills: Vec<(&str, String)> = fills.iter().map(|(placeholder, value)| (*placeholder, if *placeholder == "<slot>" { card_slot_value(&card, other, 1) } else { value.clone() })).collect();
    let wrong = home.card_run(&line_of(&card, WORKTREE_SWITCH), &wrong_fills, &[]);
    assert!(wrong.code == 1 && wrong.err.contains("지정한 브랜치가 없다"), "{}\n{}", wrong.out, wrong.err);
    home.card_ok(&line_of(&card, WORKTREE_SWITCH), &fills, &[]);
    home.check_dod(&tid);
    home.card_ok(&line_of(&card, FINISH), &fills, &[]);

    assert_eq!(home.tickets_in("done"), BTreeSet::from([home.ticket(&tid).file_name().unwrap().to_string_lossy().into_owned()]));
    assert!(std::fs::read_to_string(home.cluster_dir().join(format!("C-{example}.md"))).unwrap().contains("status: closed"));
}

/// 흐름 카드 스킬(`pm-cluster-claim`·`pm-cluster-finish`)의 글. 출하 원본 트리에서 읽는다.
fn skill_text(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/skills").join(name).join("SKILL.md")).unwrap()
}

/// 글의 첫 ```bash 블록 줄들.
fn first_bash_block(text: &str) -> Vec<String> {
    text.split("```bash").nth(1).expect("bash 블록이 없다").split("```").next().unwrap().lines().map(str::to_string).collect()
}

/// Python `test_t0958_flow_cards_state_switch_order` — 흐름 카드가 switch 필수·순서·폴더 선택과 task 세션의 claim 줄을 실행 줄 옆에 싣는다.
/// pm-cluster-claim: lint 줄은 `lint --blocking`, 5단계 claim 줄은 하나이고 `--task <task>` 를 갖는다, 6단계는 코드 변경이 없어도 실행하고 폴더
/// 1개·2개의 대상과 파일 수정 시점을 말한다. pm-cluster-finish: 실행 블록의 전제와 dry-run 항목이 switch 뒤를 말한다. 옛 슬롯 형식 claim
/// (`--repo --slot` 만)은 claim 자체가 1 이고 티켓은 open 에 남는다.
#[test]
fn flow_cards_state_switch_order() {
    let claim_text = skill_text("pm-cluster-claim");
    let finish_text = skill_text("pm-cluster-finish");
    let block = first_bash_block(&claim_text);
    // 실행 줄만 본다(주석 줄 제외). 명령 표기는 출하 글이 정한다.
    let commands: Vec<&String> = block.iter().filter(|line| !line.trim_start().starts_with('#')).collect();
    assert!(commands.iter().any(|line| line.trim().ends_with("lint --blocking")), "{commands:?}");
    let claims: Vec<&&String> = commands.iter().filter(|line| line.contains(" claim ")).collect();
    assert!(claims.len() == 1 && claims[0].contains("--task <task>"), "{block:?}");
    let step6_start = block.iter().position(|line| line.starts_with("# 6.")).expect("6단계가 없다");
    let step6 = block[step6_start..].join("\n");
    for phrase in ["코드 변경이 없어도", "폴더 1개면 그 폴더", "cluster new 에 지목하지 않은 폴더", "전환 뒤 그 폴더에서 고친다"] {
        assert!(step6.contains(phrase), "{phrase}");
    }
    assert!(first_bash_block(&finish_text).join("\n").contains("switch 를 마쳤다"));
    assert!(finish_text.contains("switch 를 마친 뒤"));

    let adopter = Adopter::card_adopter("cf-switch-order", "claude", 1);
    let card = render_card(CARD_TASK);
    let tid = created_ticket_id(&adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("card probe"), &[]));
    let fills = card_fills(&tid, &card_name_rule(&card).0, &card_slot_value(&card, &adopter.name, 1));
    adopter.fill_ticket(&tid, &[]);
    for key in [BOARD_CLUSTER, BOARD_PROMOTE, BOARD_TIER] {
        adopter.card_ok(&line_of(&card, key), &fills, &[]);
    }
    let refused = adopter.pm(&["board", "claim", &tid, "--repo", &adopter.name, "--slot", "1"]);
    assert!(refused.code == 1 && refused.err.contains("위치 인자"), "{}\n{}", refused.out, refused.err);
    assert_eq!(adopter.ticket_state(&tid), "open");
}

/// 다중 저장소 묶음 시험의 한 저장소 실행 줄 9개 — 카드 줄에 그 저장소 값과 폴더 지목을 채운 것, 카드 순서. task branch(통합 1번·작업
/// 2번) → new → cluster new → promote → tier → claim → switch → 종결이다. 카드 줄의 `<branch>` 자리는 통합 폴더가 task 이름, 작업 폴더가
/// `<task>-work` 다. 발행·claim 은 작업 폴더(2번), 묶음 선언은 통합 폴더(1번)를 지목하고 switch 는 작업 폴더를 묶음 브랜치로 옮긴다. 발행에는
/// 새 prefix 의 값이 연결된 승인과 바꿀 파일 선언을 붙인다. 파일 쓰기와 완료 조건 체크는 switch(8번째)와 종결(9번째) 사이의 사람 몫이다.
fn multirepo_cluster_commands(repo: &str) -> Vec<String> {
    let (task, tid, cluster) = (MULTIREPO_TASK, MULTIREPO_TICKET, format!("probe-{repo}"));
    let work = format!("--repo {repo} --slot {WORK_SLOT}");
    let integration = format!("--repo {repo} --slot {INTEGRATION_SLOT}");
    vec![
        format!("pm config task branch {task} work/{repo}_{INTEGRATION_SLOT} {task} --from main"),
        format!("pm config task branch {task} work/{repo}_{WORK_SLOT} {task}-work --from main"),
        format!("pm board new \"cluster probe {repo}\" --task {task} {work} --prefix {repo} --user-ack {repo} --touches {CLUSTER_FILE}"),
        format!("pm board cluster new {cluster} --tickets {tid} --task {task} {integration}"),
        format!("pm board promote {tid}"),
        format!("pm board tier {tid} pm-direct"),
        format!("pm board claim {tid} --task {task} {work}"),
        format!("pm worktree switch work/{repo}_{WORK_SLOT} task/{cluster}"),
        format!("pm finish {tid} --task {task}"),
    ]
}

/// 저장소 하나의 실행 줄을 순서대로 실행한다. 종결 줄 앞에서 작업 폴더에 파일을 쓰고(`edit` 이 없으면 프롬프트 내용) 완료 조건을 체크한다.
/// 종결 앞 줄마다 0, 종결 줄은 `finish_code` 를 단언하고 종결 줄의 실행 결과를 돌려준다.
fn run_multirepo_cluster(home: &Adopter, repo: &str, finish_code: i32) -> Run {
    let commands = multirepo_cluster_commands(repo);
    let work = rel(&home.home, &format!("work/{repo}_{WORK_SLOT}"));
    let mut tid = MULTIREPO_TICKET.to_string();
    let mut last_run = None;
    for (index, command) in commands.iter().enumerate() {
        let last = index == commands.len() - 1;
        if last {
            std::fs::write(work.join(CLUSTER_FILE), format!("done by {repo}\n")).unwrap();
            home.check_dod(&tid);
        }
        let words = shlex_split(&command.replace(MULTIREPO_TICKET, &tid)).unwrap();
        assert_eq!(words[0], "pm", "{command}");
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        let run = home.pm(&args);
        let expected = if last { finish_code } else { 0 };
        assert_eq!(run.code, expected, "{args:?}\n{}\n{}", run.out, run.err);
        if args[..2] == ["board", "new"] {
            tid = created_ticket_id(&run);
        }
        last_run = Some(run);
    }
    last_run.unwrap()
}

/// 저장소마다 결과의 실체를 본다: 티켓 done·묶음 closed·바꾼 파일이 묶음 브랜치와 통합 브랜치에 있다. (1) `tickets/done/T-<repo>-*.md` 가 정확히
/// 하나다. (2) 그 티켓 `cluster` 기록이 `status: closed` 이고 `base_branch` 가 통합 폴더 브랜치다. (3) 그 저장소 공용 저장소에서 묶음 `branch` 와
/// `base_branch` 의 파일 내용이 `done by <repo>` 다. 폴더 안 파일 존재만 보면 커밋되지 않은 파일과 통합 브랜치 직접 커밋을 가리지 못한다.
fn assert_multirepo_cluster_side_effects(home: &Adopter) {
    let tickets = rel(&home.home, TICKETS);
    for repo in MULTIREPO_REPOS {
        let done: Vec<PathBuf> = std::fs::read_dir(tickets.join("done"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(&format!("T-{repo}-")))
            .collect();
        assert_eq!(done.len(), 1, "{repo}: {done:?}");
        let cluster = field(&done[0], "cluster").expect("묶음 기록 이름");
        let record = tickets.join("clusters").join(format!("{cluster}.md"));
        assert!(record.is_file(), "{record:?}");
        let (status, base, branch) = (field(&record, "status"), field(&record, "base_branch"), field(&record, "branch"));
        assert_eq!(status.as_deref(), Some("closed"), "{repo} 묶음 {cluster}");
        let held = git(&home.lab.tmp, &rel(&home.home, &format!("work/{repo}_{INTEGRATION_SLOT}")), &["symbolic-ref", "-q", "--short", "HEAD"]).trim().to_string();
        assert_eq!(base.as_deref(), Some(held.as_str()), "{repo} 묶음 {cluster} 의 base_branch 가 통합 폴더 브랜치가 아니다");
        let expected = format!("done by {repo}");
        for (label, reference) in [("묶음 브랜치", branch), ("통합 브랜치", base)] {
            let reference = reference.expect("브랜치 칸");
            let content = home.file_on_branch(repo, &reference, CLUSTER_FILE);
            assert_eq!(content.as_deref().map(str::trim), Some(expected.as_str()), "{repo} {label} {reference}");
        }
    }
}

/// Python `test_t0958_multirepo_prompt_follows_card_and_closes_each_repo` — 다중 저장소 프롬프트의 실행 줄은 카드 줄에 값을 채운 것이고 카드
/// 순서다. 그대로 실행하면 저장소마다 티켓 done·묶음 closed·바꾼 파일이 묶음 브랜치와 통합 브랜치(묶음 기록의 base_branch)에 있다. 카드 줄과의
/// 대조는 실행 파일 표기 뒤만 본다.
#[test]
fn multirepo_prompt_follows_card_and_closes_each_repo() {
    let home = multirepo_home("cf-multi-prompt", 2);
    borrow_multirepo_folders(&home, MULTIREPO_TASK, 2);
    let card = render_card(MULTIREPO_TASK);
    let order: Vec<(String, Option<String>)> = card_lines(&card).into_iter().map(|line| line.key).collect();
    for repo in MULTIREPO_REPOS {
        let mut fills = card_fills(MULTIREPO_TICKET, &format!("probe-{repo}"), &card_slot_value(&card, repo, WORK_SLOT));
        fills[0] = ("\"<제목>\"", format!("\"cluster probe {repo}\""));
        let mut positions = Vec::new();
        for command in multirepo_cluster_commands(repo) {
            let rest = command.strip_prefix("pm ").unwrap();
            let words: Vec<&str> = rest.split_whitespace().collect();
            let key = (words[0].to_string(), words.get(1).filter(|word| word.chars().all(char::is_alphabetic)).map(|word| word.to_string()));
            let card_line = card_lines(&card).into_iter().find(|line| line.key == key).unwrap_or_else(|| panic!("카드에 {key:?} 줄이 없다")).body;
            let mut expected = card_line.strip_prefix("pm ").unwrap().to_string();
            let line_fills: Vec<(&str, String)> = if key == ("config".to_string(), Some("task".to_string())) {
                // task branch 줄 — 폴더마다 `<slot>`·`<branch>` 가 다르다(통합 1번 = task 이름, 작업 2번).
                let number: usize = words[4].rsplit('_').next().unwrap().parse().unwrap();
                assert!(words[4] == format!("work/{repo}_{number}") && words[7] == "main", "{words:?}");
                vec![("<task>", MULTIREPO_TASK.to_string()), ("<slot>", words[4].to_string()), ("<branch>", work_branch(MULTIREPO_TASK, number)), ("<base>", "main".to_string())]
            } else {
                fills.clone()
            };
            for (placeholder, value) in &line_fills {
                expected = expected.replace(placeholder, value);
            }
            assert!(rest == expected || rest.starts_with(&format!("{expected} ")), "{rest}\n{expected}");
            positions.push(order.iter().position(|candidate| *candidate == key).unwrap());
        }
        let mut sorted = positions.clone();
        sorted.sort();
        assert_eq!(positions, sorted);
        run_multirepo_cluster(&home, repo, 0);
    }
    assert_multirepo_cluster_side_effects(&home);
}

/// Python `test_t0959_new_output_lint_command_passes_after_fill` — 발행 출력이 안내하는 lint 명령은 본문을 채우면 0, 자리표시자가 남으면 1 이다.
#[test]
fn new_output_lint_command_passes_after_fill() {
    let adopter = Adopter::card_adopter("cf-lint", "claude", 1);
    let card = render_card(CARD_TASK);
    let created = adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("lint probe"), &[]);
    let tid = created_ticket_id(&created);
    let advised = created.out.split("then `").nth(1).map(|tail| tail.split('`').next().unwrap().to_string()).unwrap_or_default();
    assert_eq!(advised, "board.py lint --blocking", "{}", created.out);
    // 출력은 도구 파일 이름으로 명령을 가리킨다: 그 이름의 하위 명령을 `pm board` 아래로 읽어 돌린다.
    let lint_args: Vec<&str> = advised.split_whitespace().skip(1).collect();
    let mut args = vec!["board"];
    args.extend(lint_args);
    let unfilled = adopter.pm(&args);
    assert!(unfilled.code == 1 && format!("{}{}", unfilled.out, unfilled.err).contains("placeholder"), "{}", unfilled.out);
    adopter.fill_ticket(&tid, &[]);
    let filled = adopter.pm(&args);
    assert_eq!(filled.code, 0, "{}\n{}", filled.out, filled.err);
}

/// Python `test_t0959_promote_output_names_what_happened` — board 가 홈 git 인 채택자에서 promote 출력은 board-git 승격을 말하지 않는다. 이
/// 구성의 발행은 draft 를 만들지 않고 board-git 도 없다: 이동도 board-git 커밋도 없는데 "board-git 승격 완료" 라고 말하지 않고 실제로 일어난
/// 일(open/ 그대로, 커밋 없음)을 말한다.
#[test]
fn promote_output_names_what_happened() {
    let adopter = Adopter::card_adopter("cf-promote", "claude", 1);
    let card = render_card(CARD_TASK);
    let tid = created_ticket_id(&adopter.card_ok(&line_of(&card, BOARD_NEW), &title_fill("promote probe"), &[]));
    adopter.fill_ticket(&tid, &[]);
    let promoted = adopter.card_ok(&line_of(&card, BOARD_PROMOTE), &card_fills(&tid, "x", "x"), &[]);
    assert!(!promoted.out.contains("board-git"), "{}", promoted.out);
    assert!(promoted.out.contains(&format!("promoted {tid} (open/ 그대로 · board 가 홈 git 안이라 커밋 없음)")), "{}", promoted.out);
    assert_eq!(adopter.ticket_state(&tid), "open");
}
