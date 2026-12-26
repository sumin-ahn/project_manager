//! 인자 없는 `pm config` 의 콘솔(R6-07 설계 11.2절, AT-008) — Python `test_pm_config_console.py` 의 콘솔 사례(옮김·바꿔 옮김)와
//! `test_pm_config_facade.py::test_main_no_args_tty_enters_console`(바꿔 옮김).
//!
//! 콘솔 사례는 입력(`BufRead`)과 동작(`ConsoleActions`, 받은 인자를 적는다)을 주입하고 그리기는 임시 홈의 areas.md·대여 기록을 읽는다.
//! 진입 판정은 `main_with` 에 단말 흉내 없이 `Input`·`Out` 의 단말 값을 준다. 실제 단말을 열지 않고 실제 하네스를 띄우지 않는다.

use crate::common;

use common::{engine_env, Tmp};
use pm_cli::config_cli::{RepoAddArgs, WorktreeAddArgs};
use pm_cli::config_console::{run_console, ConsoleActions};
use pm_cli::Input;
use pm_core::exit::{Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::engine_update::UpdateRun;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use std::cell::RefCell;
use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AREAS: &str = ".project_manager/areas.md";
const LEASES: &str = ".project_manager/.local/worktree-leases.json";
const MENU: &str = "\n메뉴: [r] repo 추가 · [w] worktree 추가 · [m] 위임 모델 안내 · [u] 엔진 갱신 · [s] 새로고침 · [q] 종료\n선택: ";
const HEADER: &str = "# pm config 콘솔 — 세션: ";
const EMPTY_STATE: &str =
    "\n# pm config 콘솔 — 세션: (비바인딩)\n## repos (areas.md per-repo 레지스트리):\n  (등록된 repo 없음 — [r] 로 추가하라)\n## slots (worktree 풀 대여):\n  (슬롯 없음 — [w] 로 추가하라)\n";
/// 프로세스 시험이 기다리는 상한(읽기를 기다리며 멈추면 넘는다).
const NON_TERMINAL_LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Shared {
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

/// 받은 동작.
#[derive(Debug, PartialEq, Eq)]
enum Call {
    RepoAdd { name: String, git: Option<String>, owner: Option<String>, user: Option<String>, base: Option<String>, protected: Option<String> },
    WorktreeAdd { repo: String, readonly: bool, task: Option<String>, user_ack: Option<String>, folders: Option<String> },
    Models,
    Update,
}

/// 받은 인자를 적고 `update` 는 정해 둔 결과를 내는 동작.
struct Recorded {
    calls: RefCell<Vec<Call>>,
    update: UpdateRun,
}

impl Recorded {
    fn new() -> Recorded {
        Recorded::updating(UpdateRun { exit: Exit::Success, replaced: false })
    }

    fn updating(update: UpdateRun) -> Recorded {
        Recorded { calls: RefCell::new(Vec::new()), update }
    }
}

impl ConsoleActions for Recorded {
    fn repo_add(&self, _ctx: &Ctx, a: &RepoAddArgs) -> Result<(), PmError> {
        self.calls.borrow_mut().push(Call::RepoAdd {
            name: a.name.clone(),
            git: a.git.clone(),
            owner: a.owner.clone(),
            user: a.user.clone(),
            base: a.base.clone(),
            protected: a.protected.clone(),
        });
        Ok(())
    }
    fn worktree_add(&self, _ctx: &Ctx, a: &WorktreeAddArgs) -> Result<(), PmError> {
        self.calls.borrow_mut().push(Call::WorktreeAdd {
            repo: a.repo.clone(),
            readonly: a.readonly,
            task: a.task.clone(),
            user_ack: a.user_ack.clone(),
            folders: a.folders.clone(),
        });
        Ok(())
    }
    fn models(&self, ctx: &Ctx) -> Result<(), PmError> {
        self.calls.borrow_mut().push(Call::Models);
        ctx.out.line("(모델 안내)");
        Ok(())
    }
    fn update(&self, _ctx: &Ctx) -> Result<UpdateRun, PmError> {
        self.calls.borrow_mut().push(Call::Update);
        Ok(self.update)
    }
}

/// 판 고정을 둔 임시 홈(git 없음).
struct ConsoleHome {
    tmp: Tmp,
    root: PathBuf,
}

impl ConsoleHome {
    fn new(tag: &str) -> ConsoleHome {
        let tmp = Tmp::new(tag);
        let root = tmp.0.join("home");
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        std::fs::write(root.join(".project_manager/local.conf"), "identity.user=t\n").unwrap();
        common::write_engine_pin(&root);
        ConsoleHome { tmp, root }
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn clear(&self) {
        for rel in [AREAS, LEASES] {
            let _ = std::fs::remove_file(self.root.join(rel));
        }
    }

    /// 콘솔 한 번 — (결과, 표준 출력).
    fn console(&self, input: &[u8], actions: &dyn ConsoleActions) -> (Result<Exit, PmError>, String) {
        let stdout = Shared::default();
        let out = Out::new(
            Sink { writer: Box::new(stdout.clone()), terminal: true, encoding: Encoding::Utf8 },
            Sink { writer: Box::new(std::io::sink()), terminal: true, encoding: Encoding::Utf8 },
        );
        let env = engine_env(&self.tmp);
        let git = RealGit::new(&env).unwrap();
        let ctx = Ctx { home: pm_infra::paths::home_at(&self.root, None, None).unwrap(), cwd: &self.root, env: &env, git: &git, out: &out, clock: &pm_infra::clock::SystemClock };
        let result = run_console(&ctx, &mut Cursor::new(input.to_vec()), actions);
        out.finish().unwrap();
        (result, stdout.text())
    }

    /// 콘솔이 0 으로 끝나고 받은 동작과 표준 출력.
    fn quits(&self, input: &str, actions: &Recorded) -> String {
        let (result, out) = self.console(input.as_bytes(), actions);
        assert_eq!(result.ok(), Some(Exit::Success), "{input:?}\n{out}");
        out
    }
}

fn repo_add(name: &str, git: &str, base: Option<&str>) -> Call {
    Call::RepoAdd { name: name.into(), git: Some(git.into()), owner: None, user: None, base: base.map(str::to_string), protected: None }
}

fn worktree_add(repo: &str) -> Call {
    Call::WorktreeAdd { repo: repo.into(), readonly: false, task: None, user_ack: Some(repo.into()), folders: None }
}

fn renders(out: &str) -> usize {
    out.matches(HEADER).count()
}

/// `main_with` 한 번 — (종료 코드, 표준 출력, 표준 오류).
fn drive(cwd: &Path, tmp: &Tmp, argv: &[&str], stdin: &[u8], stdin_terminal: bool, stdout_terminal: bool) -> (String, String, String) {
    let (stdout, stderr) = (Shared::default(), Shared::default());
    let out = Out::new(
        Sink { writer: Box::new(stdout.clone()), terminal: stdout_terminal, encoding: Encoding::Utf8 },
        Sink { writer: Box::new(stderr.clone()), terminal: stdout_terminal, encoding: Encoding::Utf8 },
    );
    let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
    let input = Input::new(Box::new(Cursor::new(stdin.to_vec())), stdin_terminal);
    let code = pm_cli::main_with(argv, cwd, &engine_env(tmp), &out, input, &pm_infra::clock::SystemClock, &real_git);
    out.flush();
    (format!("{code:?}").chars().filter(char::is_ascii_digit).collect(), stdout.text(), stderr.text())
}

fn real_git(real: RealGit<'_>) -> Box<dyn GitRunner + '_> {
    Box::new(real)
}

#[test]
fn console_cases() {
    let home = ConsoleHome::new("console");
    let none = Recorded::new();

    // ── 그리기(renders_repos_from_areas·renders_slots_from_leases·q_quits_immediately): 바이트 전체.
    home.write(
        AREAS,
        "# Area Registry\n\n| repo | prefix | git | verify | owner | base |\n|---|---|---|---|---|---|\n| svc | svc | git@h:me/svc.git | command: pytest -q | me | |\n| web | | git@h:me/web.git | | me | develop |\n| | pfx | | | | |\n",
    );
    home.write(
        LEASES,
        r#"{"leases": [{"slot": "work/svc_1", "repo": "svc", "session": "s1", "started": "", "state": "leased", "verify": "command: ctest -R hil"}, {"slot": "work/svc_2", "repo": "svc", "session": "", "started": "", "state": "idle"}, {"slot": "work/web_1", "repo": "web", "session": "", "started": "", "state": "idle"}]}"#,
    );
    // 세션은 이 홈의 대여 기록에서 정한다(대여 중인 행 하나의 session).
    let state = "\n# pm config 콘솔 — 세션: s1\n## repos (areas.md per-repo 레지스트리):\n  - svc · prefix=svc · git=git@h:me/svc.git · verify=command: pytest -q · owner=me · base=(bare HEAD)\n  - web · prefix=- · git=git@h:me/web.git · verify=(정하지 않음) · owner=me · base=develop\n  - pfx · prefix=pfx · git=- · verify=(정하지 않음) · owner=- · base=(bare HEAD)\n## slots (worktree 풀 대여):\n  - work/svc_1 · repo=svc · verify=command: ctest -R hil (출처: 슬롯) · state=leased · session=s1\n  - work/svc_2 · repo=svc · verify=command: pytest -q (출처: 저장소) · state=idle · session=-\n  - work/web_1 · repo=web · verify=(정하지 않음) · state=idle · session=-\n  검증 방법 보기·정하기: pm config verify <repo 또는 work/<repo>_<N>> [<값>]\n";
    assert_eq!(home.quits("q\n", &none), format!("{state}{MENU}콘솔 종료.\n"));
    // CRLF 줄과 대문자 메뉴 키(case_insensitive_menu_key).
    assert!(home.quits("Q\r\n", &none).ends_with("선택: 콘솔 종료.\n"));

    // ── 틀린 슬롯 값(bad_value_location_names_the_slot_and_the_fix): 위치와 고치는 명령이 붙은 엔진 오류로 멈춘다.
    home.write(LEASES, r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "", "started": "", "state": "idle", "verify": "pytest -q"}]}"#);
    let (result, _) = home.console(b"q\n", &none);
    let Err(PmError::Engine(error)) = result else { panic!("엔진 오류여야 한다: {result:?}") };
    assert_eq!(error.kind, "VerifyNotationError");
    assert!(error.detail.starts_with("work/app_1 의 슬롯 값 'pytest -q'") && error.detail.contains("`pm config verify work/app_1 <값>`"), "{}", error.detail);

    // ── 빈 상태(empty_state_does_not_crash).
    home.clear();
    assert_eq!(home.quits("q\n", &none), format!("{EMPTY_STATE}{MENU}콘솔 종료.\n"));

    // ── [r](r_routes_to_repo_add·r_base_passes_through·r_empty_base_passes_none·rerenders_after_action).
    for (base, expected) in [("develop", Some("develop")), ("release/24", Some("release/24")), ("", None), ("  ", None)] {
        let actions = Recorded::new();
        let out = home.quits(&format!("r\nsvc\ngit@h:me/svc.git\n{base}\nq\n"), &actions);
        assert_eq!(*actions.calls.borrow(), [repo_add("svc", "git@h:me/svc.git", expected)], "{base:?}");
        assert_eq!(renders(&out), 2, "{out}");
        assert!(out.contains("선택: repo 이름 (= prefix): git URL: base 브랜치 (빈 입력 = 기본 브랜치 사용): \n# pm config 콘솔"), "{out}");
    }
    // 빈 이름·빈 URL 은 취소(r_empty_name_cancels).
    for (input, line) in [("r\n\nq\n", "  (repo 이름 비어 있음 — 취소)\n"), ("r\nsvc\n  \nq\n", "  (git URL 비어 있음 — 취소)\n")] {
        let actions = Recorded::new();
        let out = home.quits(input, &actions);
        assert!(actions.calls.borrow().is_empty() && out.contains(line) && renders(&out) == 2, "{out}");
    }

    // ── [w](w_routes_to_worktree_add·w_asks_nothing_after_the_confirmation·w_empty_repo_cancels).
    let actions = Recorded::new();
    let out = home.quits("w\nsvc\nsvc\nq\n", &actions);
    assert_eq!(*actions.calls.borrow(), [worktree_add("svc")]);
    assert!(out.contains("선택: 슬롯을 만들 repo 이름: 사용자 승인 확인 — 생성할 repo 이름 'svc'을 다시 입력: \n"), "{out}");
    assert!(out.ends_with("선택: 콘솔 종료.\n") && renders(&out) == 2, "확인 뒤에 더 묻지 않는다: {out}");
    for (input, line) in [("w\n\nq\n", "  (repo 이름 비어 있음 — 취소)\n"), ("w\nsvc\nsvx\nq\n", "  [중단] repo 재입력이 일치하지 않아 슬롯 생성을 취소했습니다.\n")] {
        let actions = Recorded::new();
        let out = home.quits(input, &actions);
        assert!(actions.calls.borrow().is_empty() && out.contains(line), "{out}");
    }

    // ── 모르는 키(b_is_an_unknown_choice·unknown_key_help_lists_update), 빈 입력(blank_input_reprompts), [s](s_refreshes_state).
    let out = home.quits("b\nz\n\ns\nq\n", &none);
    // 메뉴는 묻기 전마다 다시 찍는다(모르는 키·빈 입력 뒤에도). 묻기 다섯(b, z, 빈 줄, s, q).
    assert!(out.contains("선택:   (알 수 없는 선택 'b' — r/w/m/u/s/q 중 하나)\n") && out.contains("선택:   (알 수 없는 선택 'z' — r/w/m/u/s/q 중 하나)\n"), "{out}");
    assert_eq!(out.matches(MENU).count(), 5, "{out}");
    assert!(out.contains(&format!("{MENU}{MENU}{EMPTY_STATE}{MENU}콘솔 종료.\n")), "{out}");
    assert!(!out.contains("[b]") && !out.contains("빌드명령"), "{out}");
    assert_eq!(renders(&out), 2, "{out}");
    assert!(none.calls.borrow().is_empty());

    // ── [m](menu_routes_m_to_model_guidance): 안내 동작 한 번, 다시 그린다.
    let actions = Recorded::new();
    let out = home.quits("m\nq\n", &actions);
    assert_eq!(*actions.calls.borrow(), [Call::Models]);
    assert!(out.contains("선택: (모델 안내)\n\n# pm config") && renders(&out) == 2, "{out}");

    // ── [u](u_routes_to_cmd_update·u_rerenders_after_update·u_eof_after_update_quits_gracefully): 인자 없는 갱신, 다시 그린다.
    let actions = Recorded::new();
    let out = home.quits("U\n", &actions);
    assert_eq!(*actions.calls.borrow(), [Call::Update]);
    assert!(out.ends_with(&format!("{EMPTY_STATE}{MENU}\n콘솔 종료.\n")) && renders(&out) == 2, "{out}");
    // 실행 파일을 바꿨으면 안내 줄과 그 종료 코드로 끝난다(D3). Ctrl+C 로 끝난 갱신은 130.
    for (run, exit, tail) in [
        (UpdateRun { exit: Exit::Unsuccessful, replaced: true }, Exit::Unsuccessful, "선택: 콘솔 종료 — 엔진 실행 파일이 바뀌었다. pm config 로 콘솔을 다시 연다.\n"),
        (UpdateRun { exit: Exit::Success, replaced: true }, Exit::Success, "선택: 콘솔 종료 — 엔진 실행 파일이 바뀌었다. pm config 로 콘솔을 다시 연다.\n"),
        (UpdateRun { exit: Exit::Interrupted, replaced: false }, Exit::Interrupted, "선택: "),
    ] {
        let actions = Recorded::updating(run);
        let (result, out) = home.console(b"u\nq\n", &actions);
        assert_eq!(result.ok(), Some(exit), "{out}");
        assert!(out.ends_with(tail) && renders(&out) == 1, "{out}");
    }

    // ── EOF(eof_quits_gracefully·action_prompt_abort_graceful): 메뉴와 동작 안 묻기 어디서든 `\n콘솔 종료.` 와 0, 동작 없음.
    for input in ["", "r\n", "r\nsvc\n", "r\nsvc\ngit@h:me/svc.git\n", "w\n", "w\nsvc\n"] {
        let actions = Recorded::new();
        let out = home.quits(input, &actions);
        assert!(out.ends_with(": \n콘솔 종료.\n") && actions.calls.borrow().is_empty(), "{input:?}: {out}");
    }
    // 끝 줄바꿈 없는 마지막 줄도 한 줄이다.
    assert!(home.quits("q", &none).ends_with("선택: 콘솔 종료.\n"));
    // UTF-8 이 아닌 입력은 엔진 오류.
    let (result, _) = home.console(b"\xff\n", &none);
    assert!(matches!(result, Err(PmError::Engine(_))), "{result:?}");

    // ── 진입(main_no_args_tty_enters_console 바꿔 옮김): 표준 입력·출력이 모두 단말이면 판 고정 확인 뒤 콘솔, 하나라도 아니면 홈을 찾기
    //    전에 도움말과 1.
    let root = home.root.display().to_string();
    let (code, out, err) = drive(&home.root, &home.tmp, &["pm", "--home", &root, "config"], b"q\n", true, true);
    assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
    assert_eq!(out, format!("{EMPTY_STATE}{MENU}콘솔 종료.\n"));
    let nowhere = home.tmp.0.join("nowhere");
    std::fs::create_dir_all(&nowhere).unwrap();
    for (stdin_terminal, stdout_terminal) in [(false, true), (true, false), (false, false)] {
        let (code, out, err) = drive(&nowhere, &home.tmp, &["pm", "config"], b"q\n", stdin_terminal, stdout_terminal);
        assert_eq!((code.as_str(), err.as_str()), ("1", ""), "{out}");
        assert!(out.contains("\n\nUsage: pm config [COMMAND]") && !out.contains("콘솔"), "{out}");
    }
    // 맞춘 판 기록이 없는 홈에서는 콘솔을 열지 않는다.
    std::fs::remove_file(home.root.join(".project_manager/engine.pin")).unwrap();
    let (code, out, err) = drive(&home.root, &home.tmp, &["pm", "--home", &root, "config"], b"q\n", true, true);
    assert_eq!((code.as_str(), out.as_str()), ("1", ""));
    assert!(err.starts_with("[중단] 맞춘 판 기록이 없다: "), "{err}");

    // ── 실행 파일: 표준 입력이 열린 채 단말이 아니면 읽기를 기다리지 않고 도움말과 1.
    let mut child = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp)
        .arg("config")
        .current_dir(&nowhere)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let held = child.stdin.take();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > NON_TERMINAL_LIMIT {
            child.kill().unwrap();
            panic!("단말이 아닌 표준 입력을 기다리며 멈췄다");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(held);
    assert_eq!(status.code(), Some(1));
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut text).unwrap();
    assert!(text.contains("\n\nUsage: pm config [COMMAND]"), "{text}");
}
