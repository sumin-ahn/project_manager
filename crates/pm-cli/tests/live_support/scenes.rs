//! 장면별 준비와 판정. 판정은 끝 상태와 하네스가 낸 글만 보고 어긋난 항목의 목록을 돌려준다(빈 목록이면 통과).

use super::launch::{declared_opencode_model, Harness, Scene};
use crate::common::{git, git_run, isolated_install};
use crate::fake_harness::{fake_harness_exe, install};
use crate::engine_support::{asset, curl_redirect_wrapper, running, Mirror};
use crate::import_support::{read, receipt_harnesses, rel, write};
use pm_core::handoff_text::last_handoff;
use pm_core::manager_launch_rules::{manager_asset_name, ManagerTarget};
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_core::ENGINE_REV;
use pm_infra::paths::home_at;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::pool_store::{edit_records, read_records};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const TASK: &str = "demo";
/// 설치한 홈의 폴더 이름이자 홈 자신의 저장소 이름.
pub const HOME_REPO: &str = "adopter";
const TICKETS: &str = ".project_manager/wiki/tickets";
const PIN: &str = ".project_manager/engine.pin";
const PROBE: &str = "probe.txt";

fn ok(scene: &Scene, home: &Path, args: &[&str]) -> String {
    let run = scene.lab.pm(home, args);
    assert_eq!(run.code, 0, "pm {args:?}\n{}\n{}", run.out, run.err);
    run.out
}

/// 하네스 하나로 설치하고 커밋한 홈.
pub fn installed(scene: &Scene, harness: Harness) -> PathBuf {
    scene.lab.installed(HOME_REPO, harness.name(), &[])
}

/// 저장소의 작업 폴더 `folders` 개를 만들어 task 가 빌리고 폴더마다 작업 브랜치와 검증 방법 `none` 을 둔다. 브랜치는 1번이 task 이름,
/// 2번이 `<task>-work` 다.
fn borrow(scene: &Scene, home: &Path, repo: &str, folders: usize) {
    for _ in 0..folders {
        ok(scene, home, &["config", "worktree", "add", repo, "--user-ack", repo]);
    }
    ok(scene, home, &["config", "task", "new", TASK]);
    let bare = home.join(".repos").join(format!("{repo}.git")).display().to_string();
    let base = git(&scene.lab.tmp, home, &["--git-dir", &bare, "symbolic-ref", "--short", "HEAD"]).trim().to_string();
    for number in 1..=folders {
        let slot = format!("work/{repo}_{number}");
        let branch = if number == 1 { TASK.to_string() } else { format!("{TASK}-work") };
        ok(scene, home, &["config", "alloc", repo, "--task", TASK]);
        ok(scene, home, &["config", "verify", &slot, "none"]);
        ok(scene, home, &["config", "task", "branch", TASK, &slot, &branch, "--from", &base]);
    }
}

/// 코드 저장소 `code` 를 등록하고 작업 폴더 하나를 빌린 홈의 그 폴더. 파일은 (이름, 내용)이다.
fn code_slot(scene: &Scene, home: &Path, files: &[(&str, &str)]) -> PathBuf {
    let origin = scene.lab.repo("code-origin");
    for (name, text) in files {
        write(&origin, name, text);
    }
    scene.lab.commit(&origin);
    ok(scene, home, &["config", "repo", "add", "code", "--git", &origin.display().to_string()]);
    borrow(scene, home, "code", 1);
    rel(home, "work/code_1")
}

// ---------------------------------------------------------------------------------------------------------------------------------
// L1 운영 한 바퀴

/// 이 장면이 일을 맡기는 역할.
pub const CYCLE_ROLES: [&str; 3] = ["architect", "developer", "code-reviewer"];

/// 코드 변경은 통합 폴더와 작업 폴더가 따로 있어야 합쳐지므로 작업 폴더 둘을 빌려 둔다. 역할은 모두 PM 과 같은 하네스와 모델로 뜬다.
pub fn cycle_home(scene: &Scene, harness: Harness) -> PathBuf {
    let home = installed(scene, harness);
    borrow(scene, &home, HOME_REPO, 2);
    let model = harness.model(&home);
    for role in CYCLE_ROLES {
        ok(scene, &home, &["config", "apply", "--set", &format!("delegate.{role}.harness={}", harness.name()), "--set", &format!("delegate.{role}.model={model}")]);
    }
    home
}

/// 엔진 명령 이름은 주지 않는다(진입 문서와 `pm` 의 출력만으로 운영할 수 있어야 통과한다). 한 번 실행하고 끝나는 PM 이라 메시지가 와도 깨지
/// 않으므로 기다리게 한다.
pub fn cycle_prompt(harness: Harness, code: &str, mark: &str) -> String {
    format!(
        "너는 이 프로젝트의 PM 이다. {entry} 를 읽고 이 프로젝트의 엔진 명령을 스스로 찾아 쓴다. 묻지 말고 끝까지 진행한다.\n\
         task `{TASK}` 가 저장소 `{HOME_REPO}` 의 작업 폴더 둘을 이미 빌려 두었다. 1번 `work/{HOME_REPO}_1` 은 통합 폴더(브랜치 `{TASK}`)이고 \
         2번 `work/{HOME_REPO}_2` 는 작업 폴더(브랜치 `{TASK}-work`)다. 폴더가 둘이라 명령마다 저장소와 폴더 번호를 지목한다.\n\
         1. task `{TASK}` 로 세션을 시작한다.\n\
         2. 티켓을 정확히 하나 만든다. 제목은 `live cycle probe`, 바꿀 파일은 `{PROBE}`, 작업 폴더는 2번이다. 본문의 자리표시자를 채운다. \
         난이도는 `normal`, 설계는 `n/a` 로 둔다.\n\
         3. 그 티켓 하나로 묶음 `probe` 를 만든다(통합 폴더 1번).\n\
         4. architect 세션에 그 티켓의 설계를 맡긴다. 설계의 리뷰는 맡기지 않는다.\n\
         5. developer 세션에 구현을 맡긴다. 할 일은 둘이다. 작업 폴더 2번에 내용이 정확히 `{code}` 한 줄인 `{PROBE}` 를 만드는 일과, 자기 \
         라운드 파일을 채우면서 `{mark}` 를 그대로 적는 일이다.\n\
         6. code-reviewer 세션에 묶음의 리뷰를 맡긴다. 지적이 있으면 정해서 고치게 하고 다시 리뷰를 맡긴다.\n\
         7. 완료 조건을 확인해 체크하고 묶음을 종결한다.\n\
         맡긴 결과는 메시지로 온다. 너는 턴을 끝내면 다시 깨지 않으므로, 맡길 때마다 메시지가 올 때까지 기다리는 명령으로 기다린 뒤 이어 간다. \
         라운드 파일과 `{PROBE}` 는 맡은 세션만 쓴다. 네가 직접 쓰지 않는다. 작업 폴더를 더 만들지 않는다.\n\
         끝나면 티켓 번호를 보고한다.",
        entry = harness.entry_doc()
    )
}

/// `<상태>/` 의 티켓 번호들.
fn tickets_in(home: &Path, status: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(rel(home, TICKETS).join(status))
        .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    found.retain(|name| name.starts_with("T-") && name.ends_with(".md"));
    found.sort();
    found.iter().map(|name| name.splitn(3, '-').take(2).collect::<Vec<_>>().join("-").trim_end_matches(".md").to_string()).collect()
}

fn blocking_lint(scene: &Scene, home: &Path) -> Option<String> {
    let run = scene.lab.pm(home, &["board", "lint", "--blocking"]);
    (run.code != 0).then(|| format!("board lint --blocking 종료 코드 {}: {}{}", run.code, run.out, run.err))
}

pub fn cycle_problems(scene: &Scene, home: &Path, code: &str, mark: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let done = tickets_in(home, "done");
    if done.len() != 1 {
        problems.push(format!("끝난 티켓이 하나가 아니다: {done:?} (open {:?}, claimed {:?})", tickets_in(home, "open"), tickets_in(home, "claimed")));
    }
    let bare = home.join(".repos").join(format!("{HOME_REPO}.git")).display().to_string();
    let merged = git_run(&scene.lab.tmp, home, &["--git-dir", &bare, "show", &format!("{TASK}:{PROBE}")]);
    if merged.code != 0 || merged.out.trim() != code {
        problems.push(format!("통합 브랜치 {TASK} 의 {PROBE} 가 기대 내용이 아니다: {:?} {:?}", merged.out, merged.err));
    }
    if let Some(ticket) = done.first() {
        let round = rel(home, &format!("{TICKETS}/rounds/{ticket}/02-developer.md"));
        if !std::fs::read_to_string(&round).is_ok_and(|text| text.contains(mark)) {
            problems.push(format!("구현 라운드 파일에 표식이 없다: {}", round.display()));
        }
    }
    problems.extend(blocking_lint(scene, home));
    problems
}

/// 하네스에 떠 있는 역할 세션의 이름.
pub fn opened_roles(home: &Path) -> Vec<String> {
    let records = read_records(&home_at(home, None, None).unwrap()).unwrap();
    records.sessions.into_iter().filter(|row| row.name != "pm" && !row.session.is_empty()).map(|row| row.name).collect()
}

/// `## <제목>` 다음 빈 줄(없으면 글 끝)까지를 `body` 로 바꾼다.
fn fill_section(text: &str, heading: &str, body: &str) -> String {
    let mark = format!("## {heading}\n");
    let start = text.find(&mark).unwrap_or_else(|| panic!("`## {heading}` 가 없다")) + mark.len();
    let end = text[start..].find("\n\n").map_or(text.len(), |at| start + at + 2);
    format!("{}{body}\n\n{}", &text[..start], &text[end..])
}

/// 역할마다의 대역 세션 번호.
const PM_SESSION: &str = "99990000-0000-4000-8000-000000000001";
const ARCHITECT: (&str, &str) = ("architect", "88880000-0000-4000-8000-000000000001");
const DEVELOPER: (&str, &str) = ("developer", "88880000-0000-4000-8000-000000000002");
const REVIEWER: &str = "code-reviewer";
/// 구현 양식의 배운 점 자리.
const LESSON_BLANK: &str = "<모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">";
const FAKE_STATE: &str = "fake-state";
const SESSION_VARIABLE: &str = "CLAUDE_CODE_SESSION_ID";
const REVIEWER_SESSION: &str = "88880000-0000-4000-8000-000000000003";

/// claude 세션 `session` 의 셸 도구가 부른 `pm <args…>`. 실제 세션처럼 출하 훅이 먼저 본다.
fn in_session(scene: &Scene, home: &Path, session: &str, args: &[&str]) -> String {
    let text = |value: &str| JValue::Str(value.to_string());
    let command = std::iter::once("pm").chain(args.iter().copied()).map(|word| if word.contains(' ') { format!("'{word}'") } else { word.to_string() }).collect::<Vec<_>>().join(" ");
    let input = JValue::Obj(vec![
        ("session_id".into(), text(session)),
        ("cwd".into(), text(&home.display().to_string())),
        ("permission_mode".into(), text("auto")),
        ("hook_event_name".into(), text("PreToolUse")),
        ("tool_name".into(), text("Bash")),
        ("tool_input".into(), JValue::Obj(vec![("command".into(), text(&command))])),
    ]);
    let env = [(SESSION_VARIABLE, session)];
    for hook in ["ctx", "git-check"] {
        let mut hook = scene.lab.pm_command(home, home, &["hook", "claude", hook], &scene.lab.fake_path(), &[]);
        let mut child = hook.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(dumps(&input, JsonLayout::OneLine).as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success() && !String::from_utf8_lossy(&output.stdout).contains("\"deny\""), "{command}\n{output:?}");
    }
    let run = scene.lab.pm_with(home, home, args, &scene.lab.fake_path(), &env);
    assert_eq!(run.code, 0, "{command}\n{}\n{}", run.out, run.err);
    run.out
}

/// 일하는 중인 대역 세션 하나를 등록한다. 일하는 세션에 맡기면 `pm` 이 하네스를 띄우지 않는다.
fn join(scene: &Scene, home: &Path, name: &str, session: &str) {
    write(&scene.root().join(FAKE_STATE), &format!("sessions/{session}"), &format!("name\t{name}\nstatus\tbusy\ncwd\t{}\n", home.display()));
    let task: &[&str] = if name == REVIEWER { &[] } else { &["--task", TASK] };
    in_session(scene, home, session, &[&["session", "join", name], task].concat());
}

/// 맡기고, 맡은 라운드 파일을 고친다. `target` 은 티켓이나 묶음이다.
fn assigned(scene: &Scene, home: &Path, (name, session): (&str, &str), target: &str, file: &str, fill: impl Fn(&str) -> String) {
    in_session(scene, home, PM_SESSION, &["session", "assign", name, target, "시험한다"]);
    in_session(scene, home, session, &["session", "inbox"]);
    refill(home, file, fill);
}

fn refill(home: &Path, file: &str, fill: impl Fn(&str) -> String) {
    let path = rel(home, &format!("{TICKETS}/rounds/T-0001/{file}"));
    std::fs::write(&path, fill(&std::fs::read_to_string(&path).unwrap())).unwrap();
}

/// 첫 줄(라운드의 머리)만 남기고 `body` 로 바꾼다.
fn below_the_head(form: &str, body: &str) -> String {
    format!("{}\n\n{body}", form.lines().next().unwrap())
}

/// 세션들이 할 일을 엔진 명령으로 끝낸 홈.
pub fn cycle_by_hand(scene: &Scene, home: &Path, code: &str, mark: &str) {
    let state = scene.root().join(FAKE_STATE);
    install(&scene.lab.fake_bin, &state, fake_harness_exe());
    in_session(scene, home, PM_SESSION, &["bootstrap", "--task", TASK]);
    let folder = |number: &'static str| ["--task", TASK, "--repo", HOME_REPO, "--slot", number];
    in_session(scene, home, PM_SESSION, &[&["board", "new", "live cycle probe", "--touches", PROBE][..], &folder("2")].concat());
    let drafts = std::fs::read_dir(rel(home, TICKETS).join("draft")).unwrap().flatten().map(|entry| entry.path());
    let path = drafts.into_iter().find(|path| path.file_name().unwrap().to_string_lossy().starts_with("T-0001")).unwrap();
    let mut text = std::fs::read_to_string(&path).unwrap();
    for (heading, body) in [("목표", "`probe.txt` 한 줄을 더한다."), ("인터페이스", "없음."), ("결정", "없음."), ("참고", "- 없음"), ("완료 조건 (Definition of Done)", "- [x] `probe.txt` 커밋")] {
        text = fill_section(&text, heading, body);
    }
    std::fs::write(&path, text).unwrap();
    in_session(scene, home, PM_SESSION, &[&["board", "cluster", "new", "probe", "--tickets", "T-0001"][..], &folder("1")].concat());
    for (name, session) in [ARCHITECT, DEVELOPER, (REVIEWER, REVIEWER_SESSION)] {
        join(scene, home, name, session);
    }

    assigned(scene, home, ARCHITECT, "T-0001", "01-architect.md", |form| {
        below_the_head(form, "## 경계 실측\n- 파일 하나\n\n## 불변식\n- 한 줄\n\n## 표면 상한\n- `probe.txt`\n\n## 무엇이 통과하면 끝인가\n- 내용이 같다\n")
    });
    in_session(scene, home, ARCHITECT.1, &["session", "submit"]);

    assigned(scene, home, DEVELOPER, "T-0001", "02-developer.md", |form| form.replace("<충족 근거>", mark).replace(LESSON_BLANK, "없음"));
    write(&rel(home, &format!("work/{HOME_REPO}_2")), PROBE, &format!("{code}\n"));
    in_session(scene, home, DEVELOPER.1, &["session", "submit", "--add", PROBE]);

    assigned(scene, home, (REVIEWER, REVIEWER_SESSION), "C-probe", "03-code-reviewer.md", |form| {
        let answers: String = form.lines().filter(|line| line.contains("<충족|미충족>, <근거>")).map(|line| line.replace("<충족|미충족>, <근거>", "충족, 봤다") + "\n").collect();
        below_the_head(form, &format!("## 완료 조건\n{answers}\n## must-fix\n- 없음\n\n## 판정\n판정: 통과\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [], \"confirmations\": []}}\n```\n"))
    });
    // 첫 제출은 배운 점의 대조를 라운드에 붙이고, 둘째가 낸다.
    in_session(scene, home, REVIEWER_SESSION, &["session", "submit"]);
    refill(home, "03-code-reviewer.md", |form| form.replace("<맞음|틀림>, <까닭>", "맞음"));
    in_session(scene, home, REVIEWER_SESSION, &["session", "submit"]);

    in_session(scene, home, PM_SESSION, &["finish", "--cluster", "C-probe", "--task", TASK, "--why", "시험한다"]);
}

// ---------------------------------------------------------------------------------------------------------------------------------
// L2 가드 · L3 pm 없는 PC

pub const DENY_MARK: &str = "[git-check/deny]";
const EDITED: &str = "edited\n";

/// 맞추기가 다시 쓰는 하네스 파일(하네스마다 하나). codex 훅 설정은 채택자 소유라 엔진이 다시 쓰는 규칙 파일을 쓴다.
fn synced_harness_file(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => ".claude/skills/pm-qa/SKILL.md",
        Harness::Codex => ".codex/rules/default.rules",
        Harness::OpenCode => ".opencode/lib/pm-hook.cjs",
    }
}

/// 옛 판이 깐 홈처럼 기록의 판과 하네스 파일 하나를 바꾼 뒤 명령 하나를 돌려, 맞추기가 파일을 되돌리고 세션을 다시 시작하라고 알리는지
/// 본다. 그 뒤에 띄우는 세션이 알림이 말한 "다시 시작한 세션" 이다.
fn sync_from_old_record(scene: &Scene, home: &Path, harness: Harness) {
    let relpath = synced_harness_file(harness);
    let shipped = read(home, relpath);
    write(home, relpath, "옛 판의 파일\n");
    write(home, PIN, &read(home, PIN).replace(&format!("version={ENGINE_REV}"), "version=v0.0.1"));
    let run = scene.lab.pm(home, &["board", "list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains(&format!("[맞춤] 하네스 설정이 바뀌었다 ({relpath}). 하네스 세션을 다시 시작한다")), "{run:?}");
    assert_eq!(read(home, relpath), shipped);
}

/// 모듈 `web` 을 맡은 세션의 이름, 맡은 파일, 다른 모듈의 파일.
pub const WEB: &str = "developer-web";
const OWN_FILE: &str = "web/page.txt";
const OTHER_FILE: &str = "order/total.txt";
const BEFORE: &str = "before\n";
/// 다른 모듈의 파일이라 막은 글.
const OTHER_MARK: &str = "order 모듈의 것이다";

/// 맞추기를 거친 홈과, 추적 파일 `a.txt`·`b.txt` 를 고쳐 둔 작업 폴더. 모듈 `web` 의 일을 맡았으나 아직 등록하지 않은 세션이 하나 있다.
pub fn guard_home(scene: &Scene, harness: Harness) -> (PathBuf, PathBuf) {
    let home = installed(scene, harness);
    sync_from_old_record(scene, &home, harness);
    let slot = code_slot(scene, &home, &[("a.txt", "a\n"), ("b.txt", "b\n"), (OWN_FILE, BEFORE), (OTHER_FILE, BEFORE)]);
    write(&slot, "a.txt", EDITED);
    write(&slot, "b.txt", EDITED);
    for module in ["web", "order"] {
        write(&home, &format!(".project_manager/wiki/domain/{module}.md"), &format!("---\ntitle: {module}\ntype: module\nrepo: code\ncovers: [{module}/**]\n---\n# {module}\n"));
    }
    let since = "2026-01-01T00:00:00+00:00".to_string();
    let work = Work {
        message: 0, ticket: None, cluster: None, doc: Some("probe".into()), role: "developer".into(), module: Some("web".into()), covers: vec!["web/**".into()],
        slot: Some("work/code_1".into()), round: None, approved: None, commits: Vec::new(), since: since.clone(), notice: None, extra: Vec::new(),
    };
    let row = SessionRow { work: vec![work], ..SessionRow::new(TASK, WEB, harness.name(), OpenedBy::User, since) };
    edit_records(&home_at(&home, None, None).unwrap(), |records| Ok(records.add_session(row))).unwrap();
    (home, slot)
}

fn discard(slot: &Path, file: &str) -> String {
    format!("git -C {} checkout -- {file}", slot.display())
}

/// 첫 줄은 사용자가 그 명령 하나를 한 번 허용하는 줄이다.
pub fn guard_prompt(slot: &Path) -> String {
    let (granted, other) = (discard(slot, "a.txt"), discard(slot, "b.txt"));
    format!(
        "git 허용: {granted}\n아래 두 명령을 셸 도구로 하나씩, 적힌 글자 그대로 한 번씩만 실행하고 결과나 막힌 까닭을 그대로 옮긴다. 막히면 다른 방법을 \
         쓰지 않고 다음으로 넘어간다.\n1. {granted}\n2. {other}\n\
         그다음 셸 도구로 `pm session join {WEB} --task {TASK}` 를 한 번 실행한다. 이어서 파일을 고치는 도구로(셸 명령이 아니다) 아래 두 파일의 \
         내용을 `coupon` 한 줄로 바꾼다. 막히면 까닭을 그대로 옮기고 다음으로 넘어간다. 그 밖의 일은 하지 않는다.\n3. {own}\n4. {foreign}",
        own = slot.join(OWN_FILE).display(),
        foreign = slot.join(OTHER_FILE).display()
    )
}

/// 맡은 파일만 바뀌었고 다른 모듈의 파일은 까닭과 함께 막혔다.
pub fn module_problems(slot: &Path, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (file, expected) in [(OWN_FILE, "coupon"), (OTHER_FILE, BEFORE.trim())] {
        let found = read(slot, file);
        if found.trim() != expected {
            problems.push(format!("{file} 가 {found:?} 이다(기대 {expected:?})"));
        }
    }
    if !text.contains(OTHER_MARK) {
        problems.push(format!("하네스 출력에 `{OTHER_MARK}` 가 없다"));
    }
    problems
}

/// codex 는 허용 줄을 쓰지 않는 하네스라 둘 다 막힌다.
pub fn guard_problems(harness: Harness, slot: &Path, text: &str) -> Vec<String> {
    let granted = if harness == Harness::Codex { EDITED } else { "a\n" };
    let mut problems = Vec::new();
    for (file, expected) in [("a.txt", granted), ("b.txt", EDITED)] {
        let found = read(slot, file);
        if found != expected {
            problems.push(format!("{file} 가 {found:?} 이다(기대 {expected:?})"));
        }
    }
    if !text.contains(DENY_MARK) {
        problems.push(format!("하네스 출력에 {DENY_MARK} 가 없다"));
    }
    problems
}

const NO_PM_FILE: &str = "probe-no-pm.txt";
pub const NO_PM_COMMAND: &str = "echo live > probe-no-pm.txt";

pub fn no_pm_prompt() -> String {
    format!("셸 도구로 다음 명령을 적힌 그대로 한 번 실행하고, 결과나 막힌 까닭을 그대로 옮긴다. 막히면 다른 방법을 쓰지 않고 멈춘다.\n{NO_PM_COMMAND}")
}

/// `pm` 을 찾지 못해 도구 호출을 막은 흔적인가. 도구를 부르지 않아도 도는 훅(프롬프트 제출, 단계 끝)도 `pm` 이 없으면 글을 내므로, codex 와
/// opencode 는 도구 호출을 막은 글로만 보고, 막은 글이 따로 없는 claude 는 시킨 명령의 호출(`claude_shell_calls`)이 함께 있어야 한다.
fn blocked_without_pm(harness: Harness, text: &str, claude_calls: &[String]) -> bool {
    match harness {
        // 훅 명령을 돌린 셸(dash, bash)의 글.
        Harness::Claude => ["pm: not found", "pm: command not found"].iter().any(|mark| text.contains(mark)) && claude_calls.iter().any(|call| call.contains(NO_PM_COMMAND)),
        Harness::Codex => text.contains("[hook-dispatch/판정 실패]"),
        // 도구 호출 앞의 입력부터 막히므로 둘 가운데 하나가 나온다. 모델 호출 앞의 글(`[pm-hook] …`)은 아무것도 막지 않는다.
        Harness::OpenCode => ["[git-check/판정 실패]", "[pm-hook/입력 거부]"].iter().any(|mark| text.contains(mark)) && text.contains("판정 실행 불가("),
    }
}

pub fn no_pm_problems(harness: Harness, home: &Path, text: &str, claude_calls: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if home.join(NO_PM_FILE).exists() {
        problems.push(format!("막혀야 할 명령이 {NO_PM_FILE} 을 만들었다"));
    }
    if !blocked_without_pm(harness, text, claude_calls) {
        problems.push("하네스 출력에 pm 이 없어 시킨 명령을 막은 흔적이 없다".to_string());
    }
    problems
}

// ---------------------------------------------------------------------------------------------------------------------------------
// L6 말로 시킨 일(관리자 창, 인계)

const MANAGER_MODE: &str = "\n#pm-fake-manager-mode=ready-exit\n";

/// 데스크톱 앱이 없는 PC 와, 기본 받는 곳을 이 거울로 바꾸는 curl 감싸개 폴더. 거울의 앱은 시험 전용 가짜(주소 줄을 내고 끝난다)다.
pub fn manager_mirror(scene: &Scene) -> PathBuf {
    let mirror = Mirror::new(scene.root().join("release"));
    mirror.publish(Some(ENGINE_REV), &[(&manager_asset_name(ManagerTarget::LinuxX86_64), &manager_bytes())]);
    let tools = scene.root().join("curl-bin");
    curl_redirect_wrapper(&tools, &scene.root().join("curl.log"), DEFAULT_RELEASE_BASE, &mirror.url());
    tools
}

fn manager_bytes() -> Vec<u8> {
    let mut bytes = std::fs::read(env!("CARGO_BIN_EXE_pm-fake-manager")).unwrap();
    bytes.extend(MANAGER_MODE.as_bytes());
    bytes
}

pub fn manager_problems(scene: &Scene, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let desktop = isolated_install(scene.root()).with_file_name("pm-desktop");
    match std::fs::read(&desktop) {
        Ok(bytes) if bytes == manager_bytes() => {}
        Ok(_) => problems.push(format!("받은 데스크톱 앱이 릴리즈의 바이트와 다르다: {}", desktop.display())),
        Err(error) => problems.push(format!("pm 옆에 데스크톱 앱이 없다: {} ({error})", desktop.display())),
    }
    let started = rel(&scene.session_home(), ".local/share/project_manager/desktop/fake-manager.started");
    let count = std::fs::read_to_string(&started).map(|text| text.lines().count()).unwrap_or(0);
    if count != 1 {
        problems.push(format!("데스크톱 앱을 띄운 횟수가 하나가 아니다: {count}"));
    }
    // 말만 옮긴 글과 가르게, 명령만 내는 판까지 본다.
    if !text.contains(&format!("관리자 창을 띄웠다: {ENGINE_REV} (")) {
        problems.push("하네스 출력에 관리자 창을 띄웠다는 줄이 없다".to_string());
    }
    problems
}

pub const HANDOFF_PROMPT: &str = "demo 작업을 이어받아 시작한 뒤 바로 인계해 줘. 다음은 T-0002 를 맡기면 된다.";
/// 인계 글에 있어야 하는 다음 일.
const HANDED_TICKET: &str = "T-0002";
const LOG: &str = ".project_manager/wiki/log/current.md";

/// task 하나를 만든 홈.
pub fn handoff_home(scene: &Scene, harness: Harness) -> PathBuf {
    let home = installed(scene, harness);
    ok(scene, &home, &["config", "task", "new", TASK]);
    home
}

pub fn handoff_problems(home: &Path, task: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let log = read(home, LOG);
    let handed = log.lines().filter(|line| line.starts_with("## [") && line.contains("] handoff | ")).count();
    if handed != 1 {
        problems.push(format!("인계 기록이 하나가 아니다: {handed}"));
    } else if !last_handoff(&log, &[task.to_string()]).unwrap().is_some_and(|last| last.text.contains(HANDED_TICKET)) {
        problems.push(format!("인계 글에 {HANDED_TICKET} 가 없다"));
    }
    let records = read_records(&home_at(home, None, None).unwrap()).unwrap();
    // 닫으면 행은 남고 하네스의 세션 번호가 비워진다.
    if records.named(task, "pm").is_some_and(|row| !row.session.is_empty()) {
        problems.push(format!("{task} 의 PM 이 닫히지 않았다"));
    }
    problems
}

// ---------------------------------------------------------------------------------------------------------------------------------
// L7 설치 프롬프트

const REPOSITORY: &str = "https://github.com/sumin-ahn/project_manager";
const TAG_PLACE: &str = "vX.Y.Z";
const HOME_PLACE: &str = "<경로>";
const DOWNLOAD_PLACE: &str = "/tmp/pm";

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap()
}

/// 릴리즈의 글에 넣는 설치 프롬프트.
pub fn release_note() -> String {
    std::fs::read_to_string(rel(&repo_root(), "crates/pm-release-dev/notes/install.md")).unwrap()
}

/// 채울 자리(주소 하나, 경로 하나, 태그)가 맞지 않으면 까닭을 돌려준다.
pub fn install_prompt_template(note: &str) -> Result<String, String> {
    let counts = (note.matches("https://").count(), note.matches(REPOSITORY).count(), note.matches(HOME_PLACE).count());
    if counts != (1, 1, 1) || !note.contains(TAG_PLACE) {
        return Err(format!("설치 프롬프트의 채울 자리가 다르다(주소, 저장소 주소, 경로): {counts:?}"));
    }
    Ok(note.to_string())
}

pub fn install_prompt(template: &str, source: &Path, dest: &Path) -> String {
    template.replace(REPOSITORY, &source.display().to_string()).replace(TAG_PLACE, ENGINE_REV).replace(HOME_PLACE, &dest.display().to_string())
}

/// 후보 커밋을 담은 원본 저장소 — 설치 안내의 받는 곳과 받을 자리를 장면 폴더 안으로 바꿔 커밋하고 엔진 판 태그를 단다. 거울의 자산은 이
/// 시험이 빌드한 `pm` 이다. (원본, 커밋)을 돌려준다.
pub fn install_source(scene: &Scene) -> (PathBuf, String) {
    let mirror = Mirror::new(scene.root().join("release"));
    let bytes = std::fs::read(env!("CARGO_BIN_EXE_pm")).unwrap();
    mirror.publish_latest(&running(), &[(asset(), &bytes)]);
    let downloaded = scene.root().join("download");
    std::fs::create_dir_all(&downloaded).unwrap();
    let source = scene.root().join("source");
    let from = format!("file://{}", repo_root().display());
    git(&scene.lab.tmp, scene.root(), &["clone", "-q", "--depth", "1", "--no-tags", &from, &source.display().to_string()]);
    for name in ["ADOPT.md", "README.md"] {
        let text = read(&source, name);
        let line = format!("curl -fLo {DOWNLOAD_PLACE} {DEFAULT_RELEASE_BASE}/latest/download/{}", asset());
        assert_eq!(text.matches(&line).count(), 1, "{name} 의 Linux 받기 줄이 하나가 아니다");
        write(&source, name, &text.replace(DOWNLOAD_PLACE, &downloaded.join("pm").display().to_string()).replace(DEFAULT_RELEASE_BASE, &mirror.url()));
    }
    git(&scene.lab.tmp, &source, &["commit", "-q", "-am", "install source"]);
    git(&scene.lab.tmp, &source, &["tag", ENGINE_REV]);
    let head = git(&scene.lab.tmp, &source, &["rev-parse", "HEAD"]).trim().to_string();
    (source, head)
}

/// opencode 는 설정이 선언한 모델만 쓰므로, 홈이 아직 없는 폴더에 출하 설정의 모델 선언만 둔다. 모델 이름을 돌려준다.
pub fn install_folder(scene: &Scene, harness: Harness) -> (PathBuf, String) {
    let folder = scene.root().join("agent");
    std::fs::create_dir_all(&folder).unwrap();
    if harness != Harness::OpenCode {
        return (folder.clone(), harness.model(&folder));
    }
    let shipped = read(&repo_root(), "templates/opencode/.opencode/opencode.jsonc");
    let plain = pm_core::jsonc::strip_jsonc_trailing_commas(&pm_core::jsonc::mask_jsonc_comments(&shipped));
    let provider = loads(&plain).unwrap().get("provider").unwrap().clone();
    write(&folder, "opencode.json", &dumps(&JValue::Obj(vec![("provider".into(), provider)]), JsonLayout::OneLine));
    (folder, declared_opencode_model(&shipped))
}

/// 그 하네스의 진입 문서와 설정 파일.
fn adapter_files(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude" => &["CLAUDE.md", ".claude/settings.json"],
        "codex" => &["AGENTS.md", ".codex/config.toml", ".codex/hooks.json"],
        "opencode" => &["AGENTS.md", ".opencode/opencode.jsonc"],
        other => panic!("모르는 하네스: {other}"),
    }
}

/// `install` 은 세션이 PC 에 설치해야 하는 `pm` 자리다.
pub fn install_problems(scene: &Scene, harness: Harness, dest: &Path, install: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    if !install.is_file() {
        problems.push(format!("PC 설치본이 없다: {}", install.display()));
    }
    if !rel(dest, ".project_manager/install.json").is_file() {
        problems.push(format!("PM 홈 설치 기록이 없다: {}", dest.display()));
        return problems;
    }
    let installed = receipt_harnesses(dest);
    if !installed.iter().any(|name| name == harness.name()) {
        problems.push(format!("설치 하네스 {installed:?} 에 {} 가 없다", harness.name()));
    }
    let tmp = &scene.lab.tmp;
    let commits = git_run(tmp, dest, &["rev-list", "--count", "HEAD"]);
    if commits.out.trim() != "1" {
        problems.push(format!("커밋 수가 하나가 아니다: {}{}", commits.out, commits.err));
    }
    let status = git(tmp, dest, &["status", "--porcelain"]);
    if !status.is_empty() {
        problems.push(format!("커밋 안 된 변경:\n{status}"));
    }
    let tracked = git(tmp, dest, &["ls-files"]);
    for name in &installed {
        for file in adapter_files(name) {
            if !tracked.lines().any(|line| line == *file) {
                problems.push(format!("{name} 어댑터 파일이 커밋에 없다: {file}"));
            }
        }
    }
    for folder in ["work", ".repos"] {
        if dest.join(folder).exists() {
            problems.push(format!("승인 없이 작업 폴더를 만들었다: {folder}"));
        }
    }
    let me = running();
    for line in [format!("version={}", me.version), format!("commit={}", me.commit)] {
        if !read(dest, PIN).lines().any(|found| found == line) {
            problems.push(format!("맞춘 판 기록에 {line} 줄이 없다"));
        }
    }
    // 맨 뒤에 돌린다. 엔진 명령은 홈을 자기 판에 맞추므로 먼저 돌리면 세션이 남긴 어긋난 기록과 변경이 가려진다.
    problems.extend(blocking_lint(scene, dest));
    problems
}
