//! 회귀·라이브 시험 기록 파일 (Python `infra/regression_store.py`).
//!
//! 회귀 기록 이름·쓰기(`json.dumps` 기본 꼴 한 줄, 잠금 없음)와 라이브 시험 기록 자리(보호 훅 `core.hooksPath` 경로 꼴에서 얻은 홈
//! 뿌리, R7-06 설계 11.2절)를 맡는다. Python 판과 다르게 가는 곳: `core.hooksPath` 조회가 1(키 없음) 밖으로 실패하면 훅 없음이 아니라 엔진 오류다(D6).
//! sidecar 기록이 손상이거나 객체가 아니면 판정 없음이 아니라 엔진 오류다(D9). 교체가 실패하면 임시 파일을 남기지 않는다(D5).

use crate::fs::{is_absent, is_file, read_text, write_json_atomic, FsError};
use crate::git::{git_config_get, GitRunner};
use crate::home_lookup::{HOME_MARKER, PM_DIR};
use crate::paths::{display, live_test_flag, regression_flag};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::identity_args::normalize_slot_value;
use pm_core::sha256::sha256_hex;
use pm_pycompat::pyjson::{loads, JValue, JsonErrorKind};
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// 보호 훅 폴더의 꼴 `<뿌리>/.project_manager/.local/repo-hooks/<이름>` 에서 이름 앞의 세 마디.
const HOOK_FOLDER_SHAPE: [&str; 3] = [PM_DIR, ".local", "repo-hooks"];
const LIVE_TEST_RECORD_NAME: &str = "live-test.json";
const SINGLE_REGRESSION_NAME: &str = "regression.json";
/// Rust 판만 읽지 못하는 JSON(짝 없는 대리 코드)의 오류 종류 이름(raw 기록의 "raw 출력 기록" 과 같은 꼴).
const UNSUPPORTED_JSON_ERROR: &str = "기록 파일";
/// 세션 이름에서 바꿀 글자(`[^A-Za-z0-9._-]+` → `_`).
const SESSION_SLUG_PATTERN: &str = r"[^A-Za-z0-9._-]+";

/// 라이브 시험 기록 자리의 판정.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveTestMode {
    /// 보호 훅 활성 — PM 홈 `.local`(훅이 읽는 바로 그 파일).
    EngineRoot,
    /// 라이브 시험 보호 훅 없음 — 호출한 홈의 `.local`.
    NoHook,
    /// `core.hooksPath` 가 보호 훅 폴더 꼴인데 그 뿌리에 홈 표지(`install.json`)가 없다 — 부르는 쪽이 거절한다.
    Broken,
}

impl LiveTestMode {
    /// Python `_LG_ENGINE_ROOT`·`_LG_NO_HOOK`·`_LG_BROKEN`.
    pub fn as_str(self) -> &'static str {
        match self {
            LiveTestMode::EngineRoot => "engine-root",
            LiveTestMode::NoHook => "no-hook",
            LiveTestMode::Broken => "broken",
        }
    }
}

fn session_slug_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(SESSION_SLUG_PATTERN).expect("상수 정규식"))
}

/// `_regression_flag_for(home, session, local_dir=, workspace=)` — 작업공간은 정규 슬롯 글의 SHA-256 이름, 세션은 이름의 안전한
/// 꼴, 둘 다 없으면 단일 기록이다. 빈 세션은 세션 없음과 같다.
pub fn regression_flag_for(home: &Home, session: Option<&str>, local_dir: Option<&Path>, workspace: Option<&str>) -> PathBuf {
    let base = local_dir.unwrap_or(&home.local_dir);
    if let Some(workspace) = workspace {
        let key = sha256_hex(normalize_slot_value(workspace).as_bytes());
        return base.join(format!("regression-workspace-{key}.json"));
    }
    let session = session.filter(|session| !session.is_empty());
    match (local_dir, session) {
        (None, None) => regression_flag(home),
        (_, None) => base.join(SINGLE_REGRESSION_NAME),
        (_, Some(session)) => base.join(format!("regression-{}.json", session_slug_re().replace_all(session, "_"))),
    }
}

/// `_write_regression_flag` — 회귀 기록의 단일 쓰기 자리. 부모 폴더를 만들고 원자 교체한다.
pub fn write_regression_flag(flag: &Path, record: &JValue) -> Result<(), FsError> {
    if let Some(parent) = flag.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    write_json_atomic(flag, record)
}

/// `core.hooksPath` 경로가 보호 훅 폴더 꼴(`<뿌리>/.project_manager/.local/repo-hooks/<이름>`)이면 그 뿌리. 글자로만 본다.
fn hook_folder_root(hooks: &Path) -> Option<PathBuf> {
    let parts: Vec<Component> = hooks.components().collect();
    let [.., shape_0, shape_1, shape_2, Component::Normal(_)] = parts[..] else { return None };
    let shaped = [shape_0, shape_1, shape_2]
        .iter()
        .zip(HOOK_FOLDER_SHAPE)
        .all(|(part, want)| matches!(part, Component::Normal(name) if *name == std::ffi::OsStr::new(want)));
    shaped.then(|| parts[..parts.len() - HOOK_FOLDER_SHAPE.len() - 1].iter().collect())
}

/// `_resolve_live_test_flag(home, cwd)` — 라이브 시험 기록 자리를 보호 훅이 읽는 홈의 파일로 맞춘다. 상대 `core.hooksPath` 는 `cwd`
/// 기준이다. 그 경로가 보호 훅 폴더 꼴이 아니면 훅 없음, 꼴이 맞는데 뿌리에 홈 표지(`install.json`)가 없으면 무효다(R7-06 설계 11.2절
/// 가안, Python 판은 `engine-root` sidecar 와 `board.py` 표지로 정한다 — 다른 동작 D13).
pub fn resolve_live_test_flag(home: &Home, runner: &dyn GitRunner, cwd: &Path) -> Result<(PathBuf, LiveTestMode), EngineError> {
    let Some(hooks_path) = git_config_get(runner, cwd, "core.hooksPath")? else {
        return Ok((live_test_flag(home), LiveTestMode::NoHook));
    };
    let hooks = Path::new(&hooks_path);
    let hooks = if hooks.is_absolute() { hooks.to_path_buf() } else { cwd.join(hooks) };
    let Some(root) = hook_folder_root(&hooks) else {
        return Ok((live_test_flag(home), LiveTestMode::NoHook));
    };
    if !is_file(&root.join(PM_DIR).join(HOME_MARKER))? {
        return Ok((live_test_flag(home), LiveTestMode::Broken));
    }
    Ok((root.join(PM_DIR).join(".local").join(LIVE_TEST_RECORD_NAME), LiveTestMode::EngineRoot))
}

/// `_resolve_regression_flag(home, cwd)` — 회귀 기록을 라이브 시험과 같은 `.local` 로 맞춘다. `cwd/.git` 이 없으면 git 을 부르지
/// 않고 단일 기록과 훅 없음이다.
pub fn resolve_regression_flag(home: &Home, runner: &dyn GitRunner, cwd: &Path) -> Result<(PathBuf, LiveTestMode), EngineError> {
    if !crate::board_git::path_exists(&cwd.join(".git"))? {
        return Ok((regression_flag_for(home, None, None, None), LiveTestMode::NoHook));
    }
    let (live, mode) = resolve_live_test_flag(home, runner, cwd)?;
    let local_dir = match (mode, live.parent()) {
        (LiveTestMode::EngineRoot, Some(parent)) => parent.to_path_buf(),
        _ => home.local_dir.clone(),
    };
    Ok((regression_flag_for(home, None, Some(&local_dir), None), mode))
}

/// `_sidecar_document(path)` — 기계 기록 sidecar 하나. 없음(없는 경로·중간이 폴더 아님)만 None 이고, 읽기 실패·JSON 아님·객체가
/// 아님은 엔진 오류다(D9).
pub fn sidecar_document(path: &Path) -> Result<Option<JValue>, EngineError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let shown = display(path);
    let data = loads(&text).map_err(|error| {
        let kind = match error.kind {
            JsonErrorKind::Invalid => "JSONDecodeError",
            JsonErrorKind::TooDeep => "RecursionError",
            JsonErrorKind::LoneSurrogate => UNSUPPORTED_JSON_ERROR,
        };
        EngineError::new(kind, format!("기록 파일을 읽지 못했다: {shown}: {}", error.message))
    })?;
    match data {
        JValue::Obj(_) => Ok(Some(data)),
        other => Err(EngineError::new(
            "ValueError",
            format!("기록 파일 형식 오류: {shown} (최상위가 {} 다)", pm_core::reviewer_budget::python_type_name(&other)),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::RealGit;

    struct Topology {
        dir: PlainDir,
        env: crate::env::Env,
        home: Home,
        engine: PathBuf,
        hooks: PathBuf,
        worktree: PathBuf,
    }

    fn home_at_root(root: &Path) -> Home {
        Home {
            root: root.to_path_buf(),
            board_root: root.join(".project_manager").join("board"),
            local_dir: root.join(".project_manager").join(".local"),
            local_conf: root.join(".project_manager").join("local.conf"),
        }
    }

    /// Python `_make_topology` 의 R7-06 꼴 — PM 홈(engine, `install.json` 표지), 보호 훅 폴더(hooks =
    /// `<engine>/.project_manager/.local/repo-hooks/code`), 호출한 사본(wt, 실제 git 저장소).
    fn topology(with_hooks_path: bool, marker_in_engine: bool) -> Topology {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let engine = dir.path().join("engine");
        let hooks = engine.join(".project_manager").join(".local").join("repo-hooks").join("code");
        std::fs::create_dir_all(&hooks).unwrap();
        if marker_in_engine {
            std::fs::write(engine.join(".project_manager").join("install.json"), "{}").unwrap();
        }
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        sh(&env, &worktree, &["init", "-q"]);
        sh(&env, &worktree, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        if with_hooks_path {
            sh(&env, &worktree, &["config", "core.hooksPath", &display(&hooks)]);
        }
        let home = home_at_root(&worktree);
        Topology { dir, env, home, engine, hooks, worktree }
    }

    fn resolve(t: &Topology) -> (PathBuf, LiveTestMode) {
        resolve_live_test_flag(&t.home, &RealGit::new(&t.env).unwrap(), &t.worktree).unwrap()
    }

    #[test]
    fn resolve_no_hookspath_falls_back_to_repo_local() {
        let t = topology(false, true);
        assert_eq!(resolve(&t), (live_test_flag(&t.home), LiveTestMode::NoHook));
    }

    /// 바꿔 옮김(R7-06 P1) — 보호 훅 폴더 꼴이 아닌 `core.hooksPath`(남의 훅 폴더)는 무효가 아니라 훅 없음이다. 그 폴더에 옛
    /// `engine-root` 가 있어도 읽지 않는다.
    #[test]
    fn resolve_hookspath_of_another_shape_is_no_hook_not_broken() {
        let t = topology(false, true);
        let foreign = t.dir.path().join("hooks");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("engine-root"), format!("{}\n", display(&t.engine))).unwrap();
        sh(&t.env, &t.worktree, &["config", "core.hooksPath", &display(&foreign)]);
        assert_eq!(resolve(&t), (live_test_flag(&t.home), LiveTestMode::NoHook));
        for near_miss in [
            t.engine.join(".project_manager").join(".local").join("repo-hooks"),
            t.engine.join(".project_manager").join("local").join("repo-hooks").join("code"),
            t.engine.join(".project_manager").join(".local").join("hooks").join("code"),
        ] {
            sh(&t.env, &t.worktree, &["config", "core.hooksPath", &display(&near_miss)]);
            assert_eq!(resolve(&t).1, LiveTestMode::NoHook, "{}", display(&near_miss));
        }
    }

    /// 바꿔 옮김(R7-06 P1) — 꼴이 맞는 훅 폴더의 뿌리에 홈 표지(`install.json`)가 없으면 무효다.
    #[test]
    fn resolve_broken_when_hook_root_lacks_install_marker() {
        let t = topology(true, false);
        assert_eq!(resolve(&t), (live_test_flag(&t.home), LiveTestMode::Broken));
        std::fs::create_dir_all(t.engine.join(".project_manager").join("install.json")).unwrap();
        assert_eq!(resolve(&t).1, LiveTestMode::Broken, "표지 자리가 폴더면 무효");
    }

    /// 저장소 밖 폴더(있는 폴더) — `config --get` 이 키 없음(1)으로 끝나 훅 없음이다. 없는 폴더(128)는 D6 시험이 본다.
    #[test]
    fn resolve_live_test_flag_no_hook_when_not_git_repo() {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let nonrepo = dir.path().join("nonrepo");
        std::fs::create_dir_all(&nonrepo).unwrap();
        let home = home_at_root(&dir.path().join("proj"));
        assert_eq!(resolve_live_test_flag(&home, &RealGit::new(&env).unwrap(), &nonrepo).unwrap(), (live_test_flag(&home), LiveTestMode::NoHook));
    }

    /// 상대 `core.hooksPath` 는 작업 트리 뿌리(`cwd`) 기준이다(프로세스 작업 폴더가 아니다).
    #[test]
    fn resolve_relative_hookspath_resolves_against_worktree_root() {
        let t = topology(false, true);
        let inner = t.worktree.join("inner");
        std::fs::create_dir_all(inner.join(".project_manager").join(".local").join("repo-hooks").join("code")).unwrap();
        std::fs::write(inner.join(".project_manager").join("install.json"), "{}").unwrap();
        sh(&t.env, &t.worktree, &["config", "core.hooksPath", "inner/.project_manager/.local/repo-hooks/code"]);
        assert_eq!(resolve(&t), (inner.join(".project_manager").join(".local").join("live-test.json"), LiveTestMode::EngineRoot));
    }

    /// 보호 훅 활성: 라이브 시험과 회귀 기록이 PM 홈 `.local` 로 간다. `cwd/.git` 이 없으면 git 없이 단일 기록이다.
    #[test]
    fn engine_root_aligns_live_test_and_regression_records() {
        let t = topology(true, true);
        assert!(t.hooks.is_dir());
        let local = t.engine.join(".project_manager").join(".local");
        assert_eq!(resolve(&t), (local.join("live-test.json"), LiveTestMode::EngineRoot));
        let runner = RealGit::new(&t.env).unwrap();
        assert_eq!(resolve_regression_flag(&t.home, &runner, &t.worktree).unwrap(), (local.join("regression.json"), LiveTestMode::EngineRoot));
        let no_git = ScriptedGit::new();
        let plain = t.dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(resolve_regression_flag(&t.home, &no_git, &plain).unwrap(), (regression_flag(&t.home), LiveTestMode::NoHook));
        assert!(no_git.calls.borrow().is_empty());
        let broken = topology(true, false);
        assert_eq!(resolve_regression_flag(&broken.home, &RealGit::new(&broken.env).unwrap(), &broken.worktree).unwrap(), (broken.home.local_dir.join("regression.json"), LiveTestMode::Broken));
    }

    /// D6: `core.hooksPath` 조회가 1 밖으로 끝나면(설정 파일 깨짐 128, 없는 폴더 128) 훅 없음이 아니라 엔진 오류다.
    #[test]
    fn broken_git_config_is_engine_error() {
        let t = topology(true, true);
        std::fs::write(t.worktree.join(".git").join("config"), "[core\n").unwrap();
        let runner = RealGit::new(&t.env).unwrap();
        let error = resolve_live_test_flag(&t.home, &runner, &t.worktree).unwrap_err();
        assert_eq!(error.kind, "CalledProcessError");
        assert!(error.detail.ends_with("'config', '--get', 'core.hooksPath']' returned non-zero exit status 128."), "{}", error.detail);
        let absent = resolve_live_test_flag(&t.home, &runner, &t.dir.path().join("absent")).unwrap_err();
        assert!(absent.detail.ends_with("returned non-zero exit status 128."), "{}", absent.detail);
        let scripted = ScriptedGit::new().answer(&["config", "--get", "core.hooksPath"], || ok(2, "", ""));
        assert_eq!(resolve_live_test_flag(&t.home, &scripted, &t.worktree).unwrap_err().kind, "CalledProcessError");
        // 여러 값이면 마지막 값, 빈 값은 없음이다.
        let multi = ScriptedGit::new().answer(&["config", "--get", "k"], || ok(0, " hooks2 \n", ""));
        assert_eq!(git_config_get(&multi, &t.worktree, "k").unwrap().as_deref(), Some("hooks2"));
        let blank = ScriptedGit::new().answer(&["config", "--get", "k"], || ok(0, "\n", ""));
        assert_eq!(git_config_get(&blank, &t.worktree, "k").unwrap(), None);
    }

    /// D9: sidecar 가 손상이거나 객체가 아니면 판정 없음(None)이 아니라 엔진 오류다.
    #[test]
    fn damaged_sidecar_is_engine_error() {
        let dir = PlainDir::new();
        let side = dir.path().join("regression.json");
        let shown = display(&side);
        let cases = [
            ("{", "JSONDecodeError", format!("기록 파일을 읽지 못했다: {shown}: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)")),
            ("[]", "ValueError", format!("기록 파일 형식 오류: {shown} (최상위가 list 다)")),
            ("", "JSONDecodeError", format!("기록 파일을 읽지 못했다: {shown}: Expecting value: line 1 column 1 (char 0)")),
            // 짝 없는 대리 코드: Python 은 읽지만 Rust 판은 글로 담지 못한다(raw 기록의 "raw 출력 기록" 과 같은 꼴의 종류).
            (r#"{"a": "\ud800"}"#, "기록 파일", format!("기록 파일을 읽지 못했다: {shown}: {}", loads(r#"{"a": "\ud800"}"#).unwrap_err().message)),
            // 겹침이 너무 깊음.
            (&"[".repeat(100_000), "RecursionError", format!("기록 파일을 읽지 못했다: {shown}: {}", loads(&"[".repeat(100_000)).unwrap_err().message)),
        ];
        for (body, kind, detail) in cases {
            std::fs::write(&side, body).unwrap();
            let error = sidecar_document(&side).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail), (kind, detail), "{body}");
        }
    }

    #[test]
    fn sidecar_document_reads_objects_and_missing_is_none() {
        let dir = PlainDir::new();
        let side = dir.path().join("live-test.json");
        assert_eq!(sidecar_document(&side).unwrap(), None);
        assert_eq!(sidecar_document(&side.join("below")).unwrap(), None);
        std::fs::write(&side, r#"{"head": "abc", "status": "pass"}"#).unwrap();
        assert_eq!(sidecar_document(&side).unwrap(), Some(loads(r#"{"head": "abc", "status": "pass"}"#).unwrap()));
    }

    /// 측정 `reg.names`: 세션 이름은 안전한 꼴, 빈 세션은 단일 기록, 작업공간은 정규 슬롯 글의 SHA-256 이다.
    #[test]
    fn regression_flag_names_follow_python() {
        let dir = PlainDir::new();
        let home = home_at_root(&dir.path().join("rg"));
        let local = &home.local_dir;
        assert_eq!(regression_flag_for(&home, None, None, None), local.join("regression.json"));
        assert_eq!(regression_flag_for(&home, Some("PM 52/main"), None, None), local.join("regression-PM_52_main.json"));
        assert_eq!(regression_flag_for(&home, Some(""), None, None), local.join("regression.json"));
        assert_eq!(regression_flag_for(&home, Some("가 나"), None, None), local.join("regression-_.json"));
        assert_eq!(
            regression_flag_for(&home, None, None, Some("project_manager/20")),
            local.join("regression-workspace-c1ca0468fcf33ecfb65ff5593a15ac75e1070f4a5254823f41da829a99747604.json")
        );
        assert_eq!(
            regression_flag_for(&home, None, None, Some(" project_manager_20/ ")),
            local.join("regression-workspace-fe4c3f0f34ec5ef972f4e298be8af7a70ddc61fa471b5e99a8525caff934fe95.json")
        );
        let other = dir.path().join("other");
        assert_eq!(regression_flag_for(&home, None, Some(&other), None), other.join("regression.json"));
        assert_eq!(regression_flag_for(&home, Some("s"), Some(&other), None), other.join("regression-s.json"));
        assert_eq!(LiveTestMode::EngineRoot.as_str(), "engine-root");
        assert_eq!((LiveTestMode::NoHook.as_str(), LiveTestMode::Broken.as_str()), ("no-hook", "broken"));
    }

    /// 측정 `reg.bytes`·`reg.dir`: 한 줄 ASCII 꼴, 잠금 파일 없음, 부모 폴더를 만든다.
    #[test]
    fn write_regression_flag_bytes_match_python() {
        let dir = PlainDir::new();
        let flag = dir.path().join("rg").join(".project_manager").join(".local").join("regression.json");
        let record = JValue::Obj(vec![
            ("head".into(), JValue::Str("abc".into())),
            ("status".into(), JValue::Str("pass".into())),
            ("rc".into(), JValue::Int(0)),
            ("cmd".into(), JValue::Str("한글 \u{1F600} \x7f \x01 \"q\" \\ é\u{2028}\u{1F600}".into())),
            ("n".into(), JValue::Float(1.5)),
            ("l".into(), JValue::Arr(vec![JValue::Int(1), JValue::Null, JValue::Bool(true)])),
        ]);
        write_regression_flag(&flag, &record).unwrap();
        assert_eq!(
            std::fs::read_to_string(&flag).unwrap(),
            r#"{"head": "abc", "status": "pass", "rc": 0, "cmd": "\ud55c\uae00 \ud83d\ude00 \u007f \u0001 \"q\" \\ \u00e9\u2028\ud83d\ude00", "n": 1.5, "l": [1, null, true]}"#
        );
        let names: Vec<String> = std::fs::read_dir(flag.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, ["regression.json"]);
    }
}
