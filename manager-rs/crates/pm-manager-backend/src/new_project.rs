//! 새 프로젝트 대화의 호출 — 기본값과 적용(관리자 옆 pm 의 `import --new` → 새 홈 pm 의 `config init` → 등록) (Python
//! `bridge_update.apply_defaults`·`apply_new`).
//!
//! 띄우기 전 거절(폴더 빔·절대 경로 아님, prefix 승인 값 다름, upstream 빔, 관리자 옆 pm 없음)은 엔진 프로세스 0개다. 등록은 두 단계가
//! 모두 0 일 때만 하고 실패하면 등록부 바이트는 그대로다. 단계 기록은 실제로 돈 단계만 차례대로 엔진 원문을 싣는다.

use crate::calls::Backend;
use crate::engine::{run_engine, run_pm, Completed};
use crate::failure::Failure;
use crate::home::launch_failure;
use crate::registry::expanded;
use pm_core::install_rules::REGISTERED_HARNESSES;
use pm_core::platform::Os;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_infra::env::Env;
use pm_infra::paths::{display, resolve_lenient};
use pm_manager_model::{ErrorKind, NewProject};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const IMPORT_STEP: &str = "import";
const INIT_STEP: &str = "init";
const REGISTER_STEP: &str = "register";
/// 관리자는 하네스를 띄우는 채우기를 쓰지 않는다.
const MANUAL_FILL: &str = "--fill=manual";

/// 대화가 미리 채울 값 — 하네스 이름 목록과 릴리즈 받는 곳.
pub(crate) fn apply_defaults() -> Value {
    json!({"harnesses": REGISTERED_HARNESSES, "upstream": DEFAULT_RELEASE_BASE})
}

/// 적용할 폴더 — 앞뒤 공백을 뺀 값이 비면 거절, `~` 를 푼 뒤 절대 경로가 아니면 거절(E9), 링크까지 푼다.
pub(crate) fn checked_dest(env: &Env, dest: &str) -> Result<PathBuf, Failure> {
    let value = dest.trim();
    if value.is_empty() {
        return Err(Failure::refused(ErrorKind::InvalidPath, "적용할 폴더를 고르지 않았다."));
    }
    let expanded = expanded(Os::CURRENT, env, value)?;
    if !Path::new(&expanded).is_absolute() {
        return Err(Failure::refused(ErrorKind::InvalidPath, format!("적용할 폴더는 절대 경로여야 한다: {value}")));
    }
    let resolved = resolve_lenient(Path::new(&expanded)).map_err(|error| {
        Failure::refused(ErrorKind::InvalidPath, format!("적용할 폴더를 풀지 못했다: {value} ({}: {})", error.kind, error.detail))
    })?;
    if resolved.to_str().is_none() {
        return Err(Failure::refused(ErrorKind::InvalidPath, format!("적용할 폴더 경로가 UTF-8 이 아니다: {value}")));
    }
    Ok(resolved)
}

/// prefix 승인 값 대조 — `--user-ack` 는 확인 대화가 돌려준 값에서만 온다.
pub(crate) fn checked_prefix_ack(prefix: &str, prefix_ack: &str) -> Result<(), Failure> {
    if !prefix.is_empty() && prefix_ack != prefix {
        return Err(Failure::refused(
            ErrorKind::InvalidPath,
            format!("prefix 승인 값이 다르다 — 확인 대화에서 '{prefix}' 를 그대로 승인해야 한다 (받은 값: '{prefix_ack}')."),
        ));
    }
    Ok(())
}

/// `--upstream` 에 넘길 값 — 앞뒤 공백을 뺀 값이 비면 거절한다(몰래 채우지 않는다).
pub(crate) fn checked_upstream(upstream: &str) -> Result<String, Failure> {
    let value = upstream.trim();
    if value.is_empty() {
        return Err(Failure::refused(ErrorKind::InvalidPath, "upstream 이 비어 있다 — 이 값이 그 프로젝트의 갱신 경로다."));
    }
    Ok(value.to_string())
}

/// `import --new=<dest> --harness=<h> [--name=<n>] --fill=manual --upstream=<u>`.
pub(crate) fn import_args(dest: &Path, harness: &str, name: &str, upstream: &str) -> Vec<String> {
    let mut args = vec![IMPORT_STEP.to_string(), format!("--new={}", display(dest)), format!("--harness={harness}")];
    if !name.is_empty() {
        args.push(format!("--name={name}"));
    }
    args.push(MANUAL_FILL.to_string());
    args.push(format!("--upstream={upstream}"));
    args
}

/// `config init [--prefix=<p> --user-ack=<ack>] [--area=<a>] [--owner=<o>]` — 빈 값은 인자 자체를 넘기지 않는다.
pub(crate) fn init_args(prefix: &str, area: &str, owner: &str, prefix_ack: &str) -> Vec<String> {
    let mut args = vec!["config".to_string(), INIT_STEP.to_string()];
    if !prefix.is_empty() {
        args.push(format!("--prefix={prefix}"));
        args.push(format!("--user-ack={prefix_ack}"));
    }
    if !area.is_empty() {
        args.push(format!("--area={area}"));
    }
    if !owner.is_empty() {
        args.push(format!("--owner={owner}"));
    }
    args
}

/// 관리자 옆 pm — 파일이 아니면 띄우지 않는다.
fn checked_new_home_pm(pm: &Path) -> Result<(), Failure> {
    match std::fs::metadata(pm) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        _ => Err(Failure::new(
            ErrorKind::Spawn,
            format!("관리자 옆에 pm 실행 파일이 없다: {}. pm config manager 로 띄운 관리자에서 새 프로젝트를 만든다.", display(pm)),
        )),
    }
}

fn step(name: &str, completed: &Completed) -> Value {
    json!({"name": name, "rc": completed.rc, "stdout": completed.stdout, "stderr": completed.stderr})
}

/// 엔진 호출이 아닌 단계(등록)의 한 줄 — 0 이면 표준 출력, 아니면 표준 오류.
fn note(name: &str, rc: i32, message: &str) -> Value {
    let (stdout, stderr) = if rc == 0 { (message, "") } else { ("", message) };
    json!({"name": name, "rc": rc, "stdout": stdout, "stderr": stderr})
}

fn as_strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// 오류 값에 그때까지의 단계를 더한다(`{"error", "steps"}`).
fn failed_with_steps(failure: Failure, steps: &[Value]) -> Value {
    let mut value = failure.to_json();
    value["steps"] = Value::Array(steps.to_vec());
    value
}

/// 적용 → init → 등록. 띄우기 전 거절은 오류 값만, 중간의 띄우기 실패·시간 초과는 오류 값과 그때까지의 단계다.
pub(crate) fn apply_new(backend: &Backend, project: &NewProject) -> Value {
    match prepared(backend, project) {
        Err(failure) => failure.to_json(),
        Ok((dest, upstream)) => {
            let mut steps = Vec::new();
            match run_steps(backend, project, &dest, &upstream, &mut steps) {
                Ok(ok) => json!({"steps": steps, "ok": ok, "path": if ok { Value::String(display(&dest)) } else { Value::Null }}),
                Err(failure) => failed_with_steps(failure, &steps),
            }
        }
    }
}

/// 띄우기 전 확인 — 폴더 → 승인 값 → upstream → 관리자 옆 pm 차례.
fn prepared(backend: &Backend, project: &NewProject) -> Result<(PathBuf, String), Failure> {
    let dest = checked_dest(&backend.env, &project.dest)?;
    checked_prefix_ack(&project.prefix, &project.prefix_ack)?;
    let upstream = checked_upstream(&project.upstream)?;
    checked_new_home_pm(&backend.new_home_pm)?;
    Ok((dest, upstream))
}

/// 단계를 차례로 돌려 `steps` 에 싣는다. 참이면 셋 모두 0 이다.
fn run_steps(backend: &Backend, project: &NewProject, dest: &Path, upstream: &str, steps: &mut Vec<Value>) -> Result<bool, Failure> {
    let pm = &backend.new_home_pm;
    let pm_folder = pm.parent().ok_or_else(|| launch_failure(pm, "실행 파일의 폴더가 없다"))?;
    let import = import_args(dest, &project.harness, &project.name, upstream);
    let imported = run_engine(backend, pm, dest, pm_folder, &as_strs(&import), backend.limits.apply)?;
    steps.push(step(IMPORT_STEP, &imported));
    if imported.rc != 0 {
        return Ok(false);
    }
    let init = init_args(&project.prefix, &project.area, &project.owner, &project.prefix_ack);
    let initialized = run_pm(backend, dest, &as_strs(&init), backend.limits.apply)?;
    steps.push(step(INIT_STEP, &initialized));
    if initialized.rc != 0 {
        return Ok(false);
    }
    let (registered, ok) = register(backend, dest);
    steps.push(registered);
    Ok(ok)
}

/// 등록부 한 줄 더하기 — 실패는 그 단계의 rc 1 과 등록부 오류 글이다.
fn register(backend: &Backend, dest: &Path) -> (Value, bool) {
    let shown = display(dest);
    match backend.cwd(&shown).and_then(|cwd| backend.registry(&cwd).add(&shown)) {
        Ok(_) => (note(REGISTER_STEP, 0, &format!("등록부에 추가: {shown}")), true),
        Err(failure) => (note(REGISTER_STEP, 1, &failure.message), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_import_arguments_carry_upstream_and_no_source() {
        let dest = Path::new("/w/새 홈");
        assert_eq!(import_args(dest, "claude", "", "https://e.invalid/r"),
                   ["import", "--new=/w/새 홈", "--harness=claude", "--fill=manual", "--upstream=https://e.invalid/r"]);
        assert_eq!(import_args(dest, "codex", "-n a", "-u")[2..],
                   ["--harness=codex", "--name=-n a", "--fill=manual", "--upstream=-u"]);
    }

    #[test]
    fn the_init_arguments_leave_out_empty_values_and_take_the_ack_from_the_confirmation() {
        assert_eq!(init_args("", "", "", "ignored"), ["config", "init"]);
        assert_eq!(init_args("dm", "a b", "-o", "dm"), ["config", "init", "--prefix=dm", "--user-ack=dm", "--area=a b", "--owner=-o"]);
    }

    #[test]
    fn the_dest_must_be_chosen_and_absolute_after_the_tilde() {
        let home = std::env::temp_dir();
        let env = Env::from_pairs([("HOME", display(&home)), ("USERPROFILE", display(&home))]);
        for blank in ["", "  "] {
            assert_eq!(checked_dest(&env, blank).unwrap_err().to_json(), json!({"error": {"kind": "invalid-path",
                "message": "적용할 폴더를 고르지 않았다.", "stderr": "", "rc": 2}}));
        }
        assert_eq!(checked_dest(&env, " rel/x ").unwrap_err().message, "적용할 폴더는 절대 경로여야 한다: rel/x");
        let tilde = checked_dest(&env, "~/new-home").expect("~ 폴더");
        assert_eq!(tilde, resolve_lenient(&home).expect("풀기").join("new-home"));
    }

    #[test]
    fn the_ack_must_equal_the_prefix_and_upstream_must_not_be_blank() {
        assert_eq!(checked_prefix_ack("", "x"), Ok(()));
        assert_eq!(checked_prefix_ack("dm", "dm"), Ok(()));
        let failure = checked_prefix_ack("dm", "").unwrap_err();
        assert_eq!(failure.message, "prefix 승인 값이 다르다 — 확인 대화에서 'dm' 를 그대로 승인해야 한다 (받은 값: '').");
        assert_eq!((failure.kind, failure.rc), (ErrorKind::InvalidPath, Some(2)));
        assert_eq!(checked_upstream("  u  "), Ok("u".to_string()));
        assert_eq!(checked_upstream(" \t").unwrap_err().message, "upstream 이 비어 있다 — 이 값이 그 프로젝트의 갱신 경로다.");
    }

    #[test]
    fn the_defaults_are_the_registered_harnesses_and_the_release_address() {
        assert_eq!(apply_defaults(), json!({"harnesses": REGISTERED_HARNESSES, "upstream": DEFAULT_RELEASE_BASE}));
    }
}
