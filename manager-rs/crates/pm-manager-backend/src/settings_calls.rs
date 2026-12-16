//! 설정 탭의 엔진 호출 — 설정 저장·기본값으로·모델 목록·어댑터 절·수용·전체 보기·upstream 전환 (Python `bridge_settings`).
//!
//! 뒤쪽은 프로젝트 파일을 쓰지 않는다. 저장은 키와 무관하게 그 홈의 pm `config apply --json --set=키=값 …` 한 번이고, 수용과 upstream
//! 전환도 그 홈의 pm 명령이다. 화면에서 온 값은 `--옵션=값` 한 토큰이나 `--` 뒤 한 토큰으로 넘긴다(쪼개거나 잇지 않는다).
//! 띄우기 전 거절(`=` 든 키, upstream 키, 기본값 없는 키)은 엔진 프로세스 0개다.

use crate::calls::Backend;
use crate::engine::{self, completed_json, run_pm, Completed};
use crate::failure::{engine_exit, reply, Failure};
use crate::home::resolve_home;
use crate::registry::rejoined;
use pm_manager_model::{Edits, ErrorKind, UPSTREAM_PATH_KEY};
use serde_json::{json, Map, Value};

/// 그 홈의 `config apply` 가 반영 전에 거부한 종료 코드 — 이것만 `invalid-value` 로 넘긴다.
pub(crate) const APPLY_REFUSED_RC: i32 = 3;
/// 설정 저장 하나의 `--set` 인자 머리.
const SET_FLAG: &str = "--set=";

/// 띄우기 전 확인 — 받은 차례대로 키마다 `=`(D1), upstream 키(E1).
pub(crate) fn checked_updates(updates: &Edits) -> Result<(), Failure> {
    for (key, _) in updates.iter() {
        checked_key(key)?;
        if key == UPSTREAM_PATH_KEY {
            return Err(Failure::refused(
                ErrorKind::InvalidValue,
                format!("{key} 는 설정 저장으로 쓰지 않는다. upstream_set 으로 쓴다."),
            ));
        }
    }
    Ok(())
}

/// 키 이름에 `=` 가 있으면 엔진이 첫 `=` 에서 갈라 다른 키를 쓴다(D1).
fn checked_key(key: &str) -> Result<(), Failure> {
    if key.contains('=') {
        return Err(Failure::refused(ErrorKind::InvalidValue, format!("키 이름에 '=' 가 있어 저장하지 않았다: {key}")));
    }
    Ok(())
}

/// `--set=키=값`(값 None 은 `--set=키=`, 줄을 지운다) — 받은 차례 그대로.
pub(crate) fn set_args(updates: &Edits) -> Vec<String> {
    updates.iter().map(|(key, value)| format!("{SET_FLAG}{key}={}", value.unwrap_or_default())).collect()
}

/// 그 홈 키 표에서 실명 키 행의 기본값(D7). 없으면 되돌릴 자리가 없다(E2).
pub(crate) fn reset_default(keys: &Value, key: &str) -> Result<String, Failure> {
    let rows = keys.get("keys").and_then(Value::as_array).ok_or_else(|| {
        Failure::new(ErrorKind::NotJson, "키 목록 출력의 keys 가 배열이 아니다")
    })?;
    let row = rows.iter().find(|row| row.get("kind").and_then(Value::as_str) == Some("key") && row.get("key").and_then(Value::as_str) == Some(key));
    match row.and_then(|row| row.get("default")).and_then(Value::as_str) {
        Some(default) => Ok(default.to_string()),
        None => Err(Failure::refused(ErrorKind::InvalidValue, format!("기본값이 선언되지 않은 키는 되돌릴 수 없다: {key}"))),
    }
}

/// 엔진이 0 으로 끝낸 표준 출력의 JSON 객체 하나(`what` 은 실패 글의 머리).
fn json_object(completed: &Completed, what: &str) -> Result<Map<String, Value>, Failure> {
    let shown = if completed.stderr.is_empty() { &completed.stdout } else { &completed.stderr };
    let rc = i64::from(completed.rc);
    match serde_json::from_str::<Value>(&completed.stdout) {
        Ok(Value::Object(document)) => Ok(document),
        Ok(_) => Err(Failure::new(ErrorKind::NotJson, format!("{what}이 JSON 객체가 아니다")).with_output(shown.as_str(), rc)),
        Err(error) => Err(Failure::new(ErrorKind::NotJson, format!("{what}이 JSON 이 아니다 ({error})")).with_output(shown.as_str(), rc)),
    }
}

/// `apply` 문서의 두 칸 — `changed` 는 참거짓, `applied` 는 글 배열. 꼴이 다르면 `not-json`(E12).
fn applied_fields(completed: &Completed) -> Result<(bool, Vec<Value>), Failure> {
    let document = json_object(completed, "설정 반영 출력")?;
    let changed = document.get("changed").and_then(Value::as_bool);
    let applied = document.get("applied").and_then(Value::as_array).filter(|lines| lines.iter().all(Value::is_string));
    match (changed, applied) {
        (Some(changed), Some(applied)) => Ok((changed, applied.clone())),
        _ => Err(Failure::new(ErrorKind::NotJson, "설정 반영 출력이 {changed, applied} 꼴이 아니다")
            .with_output(completed.stdout.as_str(), i64::from(completed.rc))),
    }
}

/// 현황 문서의 한 절(없으면 `not-json`).
fn section(document: &Value, name: &str) -> Result<Map<String, Value>, Failure> {
    match document.get(name) {
        Some(Value::Object(section)) => Ok(section.clone()),
        _ => Err(Failure::new(ErrorKind::NotJson, format!("현황 출력의 {name} 절이 객체가 아니다"))),
    }
}

/// 바뀐 키만 쓰고 다시 읽은 판정을 돌려준다 — `{changed, conf, applied}`.
pub(crate) fn conf_save(backend: &Backend, path: &str, updates: &Edits) -> Result<Value, Failure> {
    checked_updates(updates)?;
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let sets = set_args(updates);
    let mut args = vec!["config", "apply", "--json"];
    args.extend(sets.iter().map(String::as_str));
    let completed = run_pm(backend, &home, &args, backend.limits.read)?;
    if completed.rc == APPLY_REFUSED_RC {
        return Err(Failure::new(ErrorKind::InvalidValue, completed.stderr.trim())
            .with_output(completed.stderr.as_str(), i64::from(completed.rc)));
    }
    if completed.rc != 0 {
        return Err(engine_exit(completed.rc, &completed.stderr));
    }
    let (changed, applied) = applied_fields(&completed)?;
    let status = engine::status(backend, path, false, false, false)?;
    Ok(json!({"changed": changed, "conf": section(&status, "conf")?, "applied": applied}))
}

/// [기본값으로] — 그 홈 키 표의 기본값을 저장한다. 키 확인은 키 표를 읽기 전이다.
pub(crate) fn conf_reset(backend: &Backend, path: &str, key: &str) -> Result<Value, Failure> {
    let mut updates = Edits::default();
    updates.set(key, None);
    checked_updates(&updates)?;
    let default = reset_default(&engine::conf_keys(backend, path)?, key)?;
    updates.set(key, Some(default));
    conf_save(backend, path, &updates)
}

/// 그 홈의 `config delegate models --harness=<h> --json` 문서 그대로.
pub(crate) fn delegate_models(backend: &Backend, path: &str, harness: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let flag = format!("--harness={harness}");
    let completed = run_pm(backend, &home, &["config", "delegate", "models", &flag, "--json"], backend.limits.read)?;
    if completed.rc != 0 {
        return Err(engine_exit(completed.rc, &completed.stderr));
    }
    json_object(&completed, "모델 목록 출력").map(Value::Object)
}

/// `status --json --with-adapters` 의 `adapters` 절에 같은 호출의 `conf` 절을 더한다.
pub(crate) fn adapters(backend: &Backend, path: &str) -> Result<Value, Failure> {
    let document = engine::status(backend, path, false, true, false)?;
    let mut adapters = section(&document, "adapters")?;
    adapters.insert("conf".to_string(), Value::Object(section(&document, "conf")?));
    Ok(Value::Object(adapters))
}

/// 상류 값 수용 — 그 홈의 `config sync-adapter-config --accept=<경로>` 의 종료 코드와 두 흐름 그대로.
pub(crate) fn adapter_accept(backend: &Backend, path: &str, relpath: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let flag = format!("--accept={relpath}");
    Ok(completed_json(&run_pm(backend, &home, &["config", "sync-adapter-config", &flag], backend.limits.read)?))
}

/// 등록부 차례로 홈마다 어댑터 절 또는 그 홈의 오류(한 홈의 실패는 그 칸에만 남는다).
pub(crate) fn adapter_matrix(backend: &Backend) -> Result<Value, Failure> {
    let cwd = backend.cwd("")?;
    let entries = backend.registry(&cwd).load()?;
    let matrix: Map<String, Value> =
        entries.iter().map(|entry| (rejoined(entry), reply(adapters(backend, &rejoined(entry))))).collect();
    Ok(Value::Object(matrix))
}

/// upstream 전환 — 그 홈의 `config upstream set -- <값>` 의 종료 코드와 두 흐름 그대로(값 판정은 엔진이 한다).
pub(crate) fn upstream_set(backend: &Backend, path: &str, value: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    Ok(completed_json(&run_pm(backend, &home, &["config", "upstream", "set", "--", value], backend.limits.read)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edits(pairs: &[(&str, Option<&str>)]) -> Edits {
        let mut edits = Edits::default();
        for (key, value) in pairs {
            edits.set(key, value.map(str::to_string));
        }
        edits
    }

    #[test]
    fn the_set_arguments_keep_the_order_and_one_token_per_value() {
        let updates = edits(&[("z.key", Some("a b")), ("-x", Some("\"")), ("한.키", None), ("e.key", Some(""))]);
        assert_eq!(set_args(&updates), ["--set=z.key=a b", "--set=-x=\"", "--set=한.키=", "--set=e.key="]);
        assert!(set_args(&Edits::default()).is_empty());
    }

    #[test]
    fn a_key_with_an_equals_sign_or_the_upstream_key_is_refused() {
        let equals = checked_updates(&edits(&[("ok.key", Some("1")), ("a=b", Some("c"))])).unwrap_err();
        assert_eq!(equals.to_json(), json!({"error": {"kind": "invalid-value", "message": "키 이름에 '=' 가 있어 저장하지 않았다: a=b",
                                                     "stderr": "", "rc": 2}}));
        let upstream = checked_updates(&edits(&[("upstream.path", Some("../x"))])).unwrap_err();
        assert_eq!(upstream.message, "upstream.path 는 설정 저장으로 쓰지 않는다. upstream_set 으로 쓴다.");
        assert_eq!((upstream.kind, upstream.rc), (ErrorKind::InvalidValue, Some(2)));
        assert_eq!(checked_updates(&edits(&[("upstream.pathx", Some("1")), ("-x", None)])), Ok(()));
    }

    #[test]
    fn the_reset_default_is_the_named_key_row_of_the_home_table() {
        let keys = json!({"keys": [
            {"key": "p.*", "kind": "pattern", "default": "pattern"},
            {"key": "a.key", "kind": "key", "default": "7"},
            {"key": "b.key", "kind": "key", "default": null},
        ]});
        assert_eq!(reset_default(&keys, "a.key"), Ok("7".to_string()));
        for key in ["b.key", "p.*", "none.key"] {
            let failure = reset_default(&keys, key).unwrap_err();
            assert_eq!((failure.kind, failure.message.clone(), failure.rc),
                       (ErrorKind::InvalidValue, format!("기본값이 선언되지 않은 키는 되돌릴 수 없다: {key}"), Some(2)));
        }
        assert_eq!(reset_default(&json!({"keys": {}}), "a.key").unwrap_err().kind, ErrorKind::NotJson);
    }
}
