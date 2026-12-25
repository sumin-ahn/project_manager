//! 사용자 1회 허용 (Python `app/hooks.py` 의 `_git_grant_argv`·`_git_grant_record`·`_git_grant_path`·`_use_git_grant`·
//! `_finish_git_guard_judgment`, `cli/hooks.py` 의 `record_git_grants`).
//!
//! 허용 줄(`git 허용: <명령>`)은 사용자 프롬프트 훅만 기록한다. 기록은 (세션, 실행 폴더, argv) 의 sha256 이름 파일이고, 같은
//! 세션·폴더·argv 의 ask-user 거부 한 번을 통과시킨다. 잠금은 없다: 동시 쓰기는 원자 교체가, 같은 기록의 동시 소비는 이름
//! 바꾸기가 하나만 이기게 한다. 만료·정리는 없다.

use super::{Guard, GuardSite};
use crate::ctx::Ctx;
use crate::fs::{atomic_replace, is_absent, listed_names, read_text, FsError};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::git_policy::{grant_lines, guard_stop_reason, GrantShapeError, GuardCase, Judgment, Verdict, GRANT_DIR_NAME, GRANT_HEAD};
use pm_core::home::Home;
use pm_core::sha256::sha256_hex;
use pm_core::shell_policy::split_command_argv;
use pm_core::shell_render::shlex_join;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

/// 허용 명령 원문에 둘 수 없는 글자 — 셸 연산자·리다이렉션·확장(변수·명령 치환·glob·틸드·중괄호 펼침)·주석(Python
/// `_GIT_GRANT_UNSAFE_TEXT`, `\s` 는 Python str 공백 집합).
static GRANT_UNSAFE_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    let space = r"[\t\n\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}]";
    let space_or_marks = r"[\t\n\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}=:]";
    Regex::new(&format!(r"[;&|<>()$`*?\[\r\n]|(?:^|{space_or_marks})~|\{{[^}}]*(?:,|\.\.)[^}}]*\}}|(?:^|{space})#")).expect("상수 정규식")
});

const SESSION_REQUIRED: &str = "세션 id 가 없어 허용을 세션에 묶을 수 없다";
const EMPTY_GRANT: &str = "허용할 명령 원문이 비어 있다";
const LOCAL_DIRNAME: [&str; 2] = [".project_manager", ".local"];
const GRANT_SUFFIX: &str = "json";
const FORGED_NOTE: &str = "같은 명령의 허용 기록이 사용자 프롬프트 훅이 쓴 형식과 달라 폐기했다.";
/// 임시·차지 파일 이름의 차례 번호(같은 프로세스 안 겹침 방지).
static NAME_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 허용 기록 실패 — `Rejected` 는 Python `ValueError`(형식·빈 세션) 글, `Engine` 은 처리하지 못하는 실패.
#[derive(Debug)]
pub enum GrantError {
    Rejected(String),
    Engine(EngineError),
}

impl From<EngineError> for GrantError {
    fn from(error: EngineError) -> Self {
        GrantError::Engine(error)
    }
}

/// 허용 기록 소비 결과.
enum GrantUse {
    Used,
    Absent,
    Forged,
}

/// `_git_grant_argv(text)` — 허용 명령 원문(앞뒤 공백 뗌)을 argv 로. 비었거나 위험 글자가 있거나 나누지 못하면 형식 오류.
fn grant_argv(text: &str) -> Result<Vec<String>, GrantShapeError> {
    let command = py_strip(text);
    if command.is_empty() {
        return Err(GrantShapeError(EMPTY_GRANT.into()));
    }
    if let Some(unsafe_text) = GRANT_UNSAFE_TEXT.find(command) {
        return Err(GrantShapeError(format!(
            "`{command}`: 셸 연산자·확장 문자(`{}`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다",
            py_strip(unsafe_text.as_str())
        )));
    }
    split_command_argv(command).map_err(|error| GrantShapeError(format!("`{command}`: 명령을 argv 로 나눌 수 없다({error})")))
}

/// `_git_grant_record(session, cwd, argv)` — 키 차례 session, cwd, argv.
fn grant_record(session: &str, cwd: &Path, argv: &[String]) -> JValue {
    JValue::Obj(vec![
        ("session".into(), JValue::Str(session.into())),
        ("cwd".into(), JValue::Str(display(cwd))),
        ("argv".into(), JValue::Arr(argv.iter().map(|word| JValue::Str(word.clone())).collect())),
    ])
}

/// `_git_grant_path(root, record)` — `<홈>/.project_manager/.local/<허용 기록 폴더>/<sha256([세션, cwd, argv])>.json`.
fn grant_path(root: &Path, session: &str, cwd: &Path, argv: &[String]) -> PathBuf {
    let key = JValue::Arr(vec![
        JValue::Str(session.into()),
        JValue::Str(display(cwd)),
        JValue::Arr(argv.iter().map(|word| JValue::Str(word.clone())).collect()),
    ]);
    let digest = sha256_hex(dumps(&key, JsonLayout::OneLine).as_bytes());
    root.join(LOCAL_DIRNAME[0]).join(LOCAL_DIRNAME[1]).join(GRANT_DIR_NAME).join(format!("{digest}.{GRANT_SUFFIX}"))
}

/// 같은 폴더의 `<이름>.<표지>-<pid>-<번호>`.
fn sibling_name(path: &Path, marker: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    let sequence = NAME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{marker}-{}-{stamp}{sequence}", std::process::id()))
}

/// Python 사전 같음 — 객체는 키 차례와 상관없이(겹친 키는 마지막 값) 견준다.
fn python_equal(left: &JValue, right: &JValue) -> bool {
    fn last_values(pairs: &[(String, JValue)]) -> Vec<(&str, &JValue)> {
        let mut map: std::collections::BTreeMap<&str, &JValue> = std::collections::BTreeMap::new();
        for (key, value) in pairs {
            map.insert(key.as_str(), value);
        }
        map.into_iter().collect()
    }
    match (left, right) {
        (JValue::Obj(a), JValue::Obj(b)) => {
            let (a, b) = (last_values(a), last_values(b));
            a.len() == b.len() && a.iter().zip(&b).all(|((ka, va), (kb, vb))| ka == kb && python_equal(va, vb))
        }
        (JValue::Arr(a), JValue::Arr(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| python_equal(x, y)),
        _ => left == right,
    }
}

impl Guard<'_> {
    /// `record_git_grants(home, session, cwd, prompt)` — 사용자 프롬프트의 허용 줄마다 기록 하나를 쓴다. 한 줄이라도 형식이 틀리면
    /// 아무것도 쓰지 않는다. 돌려주는 값은 줄마다 `shlex.join(argv)`.
    fn record_grants(&self, prompt: &str) -> Result<Vec<String>, GrantError> {
        let session = self.site.session;
        if session.is_empty() {
            return Err(GrantError::Rejected(SESSION_REQUIRED.into()));
        }
        let mut argvs = Vec::new();
        for line in grant_lines(prompt) {
            argvs.push(grant_argv(&line).map_err(|error| GrantError::Rejected(error.0))?);
        }
        for argv in &argvs {
            let path = grant_path(&self.ctx.home.root, session, &self.directory, argv);
            let parent = path.parent().expect("허용 기록은 폴더 안에 있다");
            std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
            let temporary = sibling_name(&path, "tmp");
            let text = dumps(&grant_record(session, &self.directory, argv), JsonLayout::OneLine) + "\n";
            std::fs::write(&temporary, text.as_bytes()).map_err(|error| EngineError::from(FsError::io(error, &temporary)))?;
            atomic_replace(&temporary, &path).map_err(EngineError::from)?;
        }
        Ok(argvs.iter().map(|argv| shlex_join(&argv.iter().map(String::as_str).collect::<Vec<_>>())).collect())
    }

    /// `_use_git_grant` — 정확히 같은 (세션, 폴더, argv) 허용 기록을 이름 바꾸기로 먼저 차지해 지운다. 차지한 내용이 기록 꼴과
    /// 다르면(위조·손상) 지우고 위조로 본다. 차지·읽기·지우기의 OS 실패는 그 글로 돌려준다(부르는 쪽이 거부를 유지한다).
    fn use_grant(&self, command: &str) -> Result<GrantUse, FsError> {
        // 한 명령 단독 꼴이 아닌 호출에는 허용 기록이 있을 수 없다.
        let Ok(argv) = grant_argv(command) else { return Ok(GrantUse::Absent) };
        claim_grant(&self.ctx.home.root, self.site.session, &self.directory, &argv)
    }

    /// `_finish_git_guard_judgment` — 멈춤 거부면 1회 허용을 소비하거나 멈춤 지시·다음 행동을 붙인다. 허용은 판정이 거부이고,
    /// 하네스에 허용 수단이 있고, 모든 거부가 ask-user 일 때만 소비한다. 허용 기록을 확인하지 못하면 거부를 유지한다.
    pub(crate) fn finish_judgment(&self, result: Judgment, judgments: &[Judgment], command: &str, grants: bool) -> Judgment {
        let denies: Vec<&Judgment> = judgments.iter().filter(|item| item.verdict == Verdict::Deny).collect();
        let cases: Vec<GuardCase> = denies.iter().filter_map(|item| item.case).collect();
        if result.verdict != Verdict::Deny || cases.is_empty() {
            return result;
        }
        let mut notes: Vec<String> = Vec::new();
        let grantable = cases.len() == denies.len() && cases.iter().all(|case| *case == GuardCase::AskUser);
        if grants && grantable {
            match self.use_grant(command) {
                Ok(GrantUse::Used) => {
                    return Judgment {
                        verdict: Verdict::Warn,
                        cwd_identity: result.cwd_identity,
                        destructive: false,
                        case: None,
                        reason: format!(
                            "사용자 1회 허용으로 실행한다 — 허용 기록을 썼으므로 이 명령을 다시 실행하려면 새 허용이 필요하다: `{}`",
                            py_strip(command)
                        ),
                    };
                }
                Ok(GrantUse::Forged) => notes.push(FORGED_NOTE.into()),
                Ok(GrantUse::Absent) => {}
                Err(error) => notes.push(format!("허용 기록을 확인하지 못해 거부를 유지한다({error}).")),
            }
        }
        let reason = guard_stop_reason(&cases, &result.reason, grants, &notes);
        Judgment { reason, ..result }
    }
}

/// (세션, 폴더, 낱말들)의 허용 기록을 이름 바꾸기로 차지해 지운다. 함께 부르면 하나만 이긴다.
fn claim_grant(root: &Path, session: &str, cwd: &Path, argv: &[String]) -> Result<GrantUse, FsError> {
    let path = grant_path(root, session, cwd, argv);
    let claimed = sibling_name(&path, "claimed");
    if let Err(error) = std::fs::rename(&path, &claimed) {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Ok(GrantUse::Absent);
        }
        return Err(FsError::Io { error, path: Some(display(&path)), path2: Some(display(&claimed)) });
    }
    let stored = match crate::fs::read_text(&claimed) {
        Ok(text) => loads(&text).ok(),
        Err(FsError::Decode(_)) => None,
        Err(error) => return Err(error),
    };
    std::fs::remove_file(&claimed).map_err(|error| FsError::io(error, &claimed))?;
    let record = grant_record(session, cwd, argv);
    Ok(if stored.is_some_and(|stored| python_equal(&stored, &record)) { GrantUse::Used } else { GrantUse::Forged })
}

/// `pm` 이 스스로 쓰는 1회 허용. 이 세션들이 받은 기록 가운데 낱말들이 같은 것을 차지해 지운다. 실행 폴더는 보지 않는다. 같은 줄을 여러 폴더에서
/// 적었으면 모두 지운다(다시 하려면 다시 적는다). 파일 이름이 내용의 (세션, 폴더, 낱말들)과 맞지 않으면 쓰지 않는다.
pub fn take_grant(home: &Home, sessions: &[String], argv: &[String]) -> Result<bool, EngineError> {
    let folder = home.root.join(LOCAL_DIRNAME[0]).join(LOCAL_DIRNAME[1]).join(GRANT_DIR_NAME);
    let mut taken = false;
    for name in listed_names(&folder)? {
        let path = folder.join(&name);
        // 다른 `pm` 이 그 사이에 쓴 기록은 없는 것이다.
        let text = match read_text(&path) {
            Ok(text) => text,
            Err(FsError::Decode(_)) => continue,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let Ok(stored) = loads(&text) else { continue };
        let field = |key: &str| stored.get(key).and_then(JValue::as_str);
        let (Some(session), Some(cwd)) = (field("session"), field("cwd")) else { continue };
        let cwd = Path::new(cwd);
        let same = sessions.iter().any(|own| own == session) && python_equal(&stored, &grant_record(session, cwd, argv));
        if same && grant_path(&home.root, session, cwd, argv) == path {
            taken |= matches!(claim_grant(&home.root, session, cwd, argv)?, GrantUse::Used);
        }
    }
    Ok(taken)
}

/// 사용자가 입력창에 적을 한 줄(표시 포함). 허용 줄로 적을 수 없는 글자가 들었으면 그 까닭이다.
pub fn grant_text(argv: &[String]) -> Result<String, String> {
    let command = shlex_join(&argv.iter().map(String::as_str).collect::<Vec<_>>());
    match grant_argv(&command) {
        Ok(read) if read == argv => Ok(format!("{GRANT_HEAD} {command}")),
        Ok(_) => Err(format!("`{command}`: 허용 줄로 적으면 다른 명령으로 읽힌다")),
        Err(error) => Err(error.0),
    }
}

/// 사용자 프롬프트 훅의 허용 기록(`record_git_grants`). `site.cwd` 는 그 프롬프트의 실행 폴더다.
pub fn record_git_grants(ctx: &Ctx, site: &GuardSite, prompt: &str) -> Result<Vec<String>, GrantError> {
    Guard::new(ctx, site)?.record_grants(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 허용 줄 형식 — Python `_git_grant_argv` 의 거절 글 넷과 받는 꼴(리비전 표기 `HEAD~1`·`stash@{0}`).
    #[test]
    fn grant_argv_follows_python_shapes() {
        let rejected = |text: &str| grant_argv(text).unwrap_err().0;
        assert_eq!(rejected("  "), EMPTY_GRANT);
        assert_eq!(
            rejected("git branch -D a && git branch -D b"),
            "`git branch -D a && git branch -D b`: 셸 연산자·확장 문자(`&`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다"
        );
        assert_eq!(rejected("rm -rf ~/work"), "`rm -rf ~/work`: 셸 연산자·확장 문자(`~`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git x a=~b"), "`git x a=~b`: 셸 연산자·확장 문자(`=~`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D {a,b}"), "`git branch -D {a,b}`: 셸 연산자·확장 문자(`{a,b}`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D x # 주석"), "`git branch -D x # 주석`: 셸 연산자·확장 문자(`#`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D 'unterminated"), "`git branch -D 'unterminated`: 명령을 argv 로 나눌 수 없다(No closing quotation)");
        assert_eq!(grant_argv("git reset --hard HEAD~1").unwrap(), ["git", "reset", "--hard", "HEAD~1"]);
        assert_eq!(grant_argv(" git stash drop stash@{0} ").unwrap(), ["git", "stash", "drop", "stash@{0}"]);
        assert_eq!(grant_argv("git branch -D 'main'").unwrap(), ["git", "branch", "-D", "main"]);
    }

    /// 기록 이름은 `json.dumps([세션, cwd, argv], ensure_ascii=False)` 의 sha256, 내용은 키 차례 session·cwd·argv 한 줄.
    #[test]
    fn grant_record_bytes_and_name_follow_python() {
        let argv: Vec<String> = ["git", "branch", "-D", "한글"].iter().map(|word| word.to_string()).collect();
        let path = grant_path(Path::new("/h"), "S", Path::new("/h/work/code_1"), &argv);
        let key = r#"["S", "/h/work/code_1", ["git", "branch", "-D", "한글"]]"#;
        assert_eq!(path, Path::new("/h/.project_manager/.local").join(GRANT_DIR_NAME).join(format!("{}.json", sha256_hex(key.as_bytes()))));
        assert_eq!(
            dumps(&grant_record("S", Path::new("/h/work/code_1"), &argv), JsonLayout::OneLine),
            r#"{"session": "S", "cwd": "/h/work/code_1", "argv": ["git", "branch", "-D", "한글"]}"#
        );
    }

    /// 저장된 기록 같음은 Python 사전 같음 — 키 차례 무관, 겹친 키는 마지막 값, 남는 키·다른 형은 다름.
    #[test]
    fn stored_grant_comparison_is_python_dict_equality() {
        let record = grant_record("S", Path::new("/c"), &["git".to_string()]);
        let same = |text: &str| python_equal(&loads(text).unwrap(), &record);
        assert!(same(r#"{"argv": ["git"], "cwd": "/c", "session": "S"}"#));
        assert!(same(r#"{"session": "X", "cwd": "/c", "argv": ["git"], "session": "S"}"#));
        assert!(!same(r#"{"session": "S", "cwd": "/c", "argv": ["git"], "x": 1}"#));
        assert!(!same(r#"{"session": "S", "cwd": "/c", "argv": "git"}"#));
        assert!(!same(r#"{"session": "S", "cwd": "/h", "argv": ["git"]}"#));
    }
}
