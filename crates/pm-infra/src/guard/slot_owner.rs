//! 슬롯 쓰기 주인과 열린 할 일 (Python `app/hooks.py` 의 `_session_task`·`_slot_write_judgment`·`_slot_owner_judgment`·
//! `_write_tool_targets`, `app/engine_guard.py` 의 `_no_open_todo_judgment`·`_open_todo_count`).
//!
//! 슬롯(`work/<repo>_<N>`) 안에는 그 슬롯을 잡은 task 의 세션만 쓴다. 이 세션의 task 는 세션 기록 가운데 `session` 이 훅 세션
//! ID 와 같은 행의 것이고, 세션이 없거나 연 task 가 없으면 위임 환경 변수(`PM_DELEGATE_TASK`)의 열린 task 다.

use super::{absolute_text, passes, warns, Guard};
use crate::lease_store::{slot_containing, slot_record_rows, SLOT_WRITE_DELEGATE_TASK_ENV};
use crate::paths::{display, leases_file};
use crate::task_store::read_task_todos;
use pm_core::exit::EngineError;
use pm_core::git_policy::{GuardCase, Judgment, Verdict};
use pm_core::session_identity::{session_task, SessionTaskMiss};
use pm_core::session_rules::PM_NAME;
use pm_pycompat::pyjson::{py_str_value, py_truthy, JValue};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// 파일 쓰기·편집 도구의 대상 경로 입력 키(실측 claude 2.1.272 · opencode 2.3.0).
const WRITE_TOOL_PATH_KEYS: &[(&str, &str)] = &[
    ("Write", "file_path"),
    ("Edit", "file_path"),
    ("NotebookEdit", "notebook_path"),
    ("write", "path"),
    ("edit", "path"),
    ("experimental_image_generate", "path"),
    ("write_file", "Path"),
    ("edit_file", "Path"),
];

/// 파일 쓰기 도구의 대상 경로 칸.
pub fn write_tool_path_key(tool: &str) -> Option<&'static str> {
    WRITE_TOOL_PATH_KEYS.iter().find(|(name, _)| *name == tool).map(|(_, key)| *key)
}
/// 패치 본문 도구 이름과 본문 키(codex `apply_patch`, opencode `patch`). 대상 경로는 본문의 파일 머리 줄에 있다.
const PATCH_TOOL_TEXT_KEYS: &[(&str, &str)] = &[("apply_patch", "command"), ("patch", "patchText")];
/// 슬롯 행의 역할 기본값과 주인 판정이 받는 상태.
const DEFAULT_ROLE: &str = "work";
const LEASED_STATE: &str = "leased";
const NO_OWNER: &str = "없음";

/// 머리 줄 앞의 공백(BOM 포함)과 경로 끝의 공백·CR 은 머리 줄·경로가 아니다(Python `[^\S\n]` 는 str 공백에서 줄바꿈을 뺀 것).
static PATCH_TARGET_LINE: LazyLock<Regex> = LazyLock::new(|| {
    let space = r"[\t\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}]";
    Regex::new(&format!(r"(?m)^(?:{space}|\x{{FEFF}})*\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+?){space}*$")).expect("상수 정규식")
});

impl Guard<'_> {
    /// `_session_task(session, sessions)` — 이 세션이 연 task 또는 찾지 못한 사유. 역할로 등록한 세션이면 그 행의 task 다. 세션 ID 가
    /// 없거나 그 세션이 연 task 가 없으면 위임 환경 변수의 task(그 task 의 `pm` 행이 열려 있을 때만)로 찾는다. 연 task 가 여럿이면 환경
    /// 변수를 보지 않는다.
    pub(crate) fn session_task(&self, sessions: &[JValue]) -> Result<Result<String, String>, EngineError> {
        let text = |row: &JValue, key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
        let registered = |row: &&JValue| !self.site.session.is_empty() && text(row, "session").as_deref() == Some(self.site.session);
        let role = sessions.iter().filter(registered).find(|row| text(row, "name").as_deref() != Some(PM_NAME));
        if let Some(task) = role.and_then(|row| text(row, "task")) {
            return Ok(Ok(task));
        }
        let miss = match session_task(sessions, Some(self.site.session)) {
            Ok(task) => return Ok(Ok(task)),
            Err(miss) => miss,
        };
        if matches!(miss, SessionTaskMiss::ManyTasks { .. }) {
            return Ok(Err(miss.reason()));
        }
        if let Some(delegated) = self.ctx.env.get(SLOT_WRITE_DELEGATE_TASK_ENV)?.filter(|value| !value.is_empty()) {
            let open = sessions.iter().any(|row| {
                text(row, "name").as_deref() == Some(PM_NAME) && text(row, "task").as_deref() == Some(delegated) && row.get("session").is_some_and(py_truthy)
            });
            if open {
                return Ok(Ok(delegated.to_string()));
            }
        }
        Ok(Err(miss.reason()))
    }

    /// `_slot_write_judgment(root, session, target)` — 훅 홈 슬롯 밖이면 None, 이 세션 task 가 잡은 슬롯이면 ok, 아니면 거부.
    /// `target` 은 절대 경로이고 사유에는 `shown` 으로 보인다.
    pub(crate) fn slot_write_judgment(&self, target: &Path) -> Result<Option<Judgment>, EngineError> {
        let absolute = absolute_text(self.ctx, self.site, &display(target))?;
        match slot_containing(&self.ctx.home.root, &absolute)? {
            Some((row, sessions)) => Ok(Some(self.slot_owner_judgment(&row, &sessions, &display(target))?)),
            None => Ok(None),
        }
    }

    /// `_slot_owner_judgment` — 슬롯 행(`state` 가 leased, 역할이 work, `session` 이 이 세션 task)일 때만 ok.
    fn slot_owner_judgment(&self, row: &JValue, sessions: &[JValue], shown: &str) -> Result<Judgment, EngineError> {
        let slot = py_str_value(row.get("slot"));
        let task = match self.session_task(sessions)? {
            Ok(task) => task,
            Err(unresolved) => {
                return Ok(Judgment {
                    verdict: Verdict::Deny,
                    case: Some(GuardCase::SlotNoTask),
                    reason: format!("슬롯 {slot} 쓰기 — {unresolved} · 대상 {shown}"),
                });
            }
        };
        let role = row.get("role");
        let role_is_work = role.is_none_or(|role| role.as_str() == Some(DEFAULT_ROLE));
        let role_shown = role.map_or(DEFAULT_ROLE.to_string(), |role| py_str_value(Some(role)));
        let owner = row.get("session");
        if row.get("state").and_then(JValue::as_str) == Some(LEASED_STATE) && role_is_work && owner.and_then(JValue::as_str) == Some(task.as_str()) {
            return Ok(passes());
        }
        let owner_shown = match owner {
            Some(value) if py_truthy(value) => py_str_value(Some(value)),
            _ => NO_OWNER.to_string(),
        };
        Ok(Judgment {
            verdict: Verdict::Deny,
            case: Some(GuardCase::SlotNotOwned),
            reason: format!(
                "슬롯 {slot} 쓰기 — 이 세션 task={task} · 슬롯 주인={owner_shown} · 상태={} · 역할={role_shown} · 대상 {shown}",
                py_str_value(row.get("state"))
            ),
        })
    }

    /// `_write_tool_targets(cwd, tool_name, tool_input)` — 파일 쓰기·편집 도구 입력의 대상 경로(상대 경로는 실행 폴더 기준, 링크는
    /// 풀지 않는다). 키 값이 글이 아니면 그 키는 없는 것이다.
    pub(crate) fn write_tool_targets(&self, tool_name: &str, tool_input: &JValue) -> Result<Vec<PathBuf>, EngineError> {
        let mut raw: Vec<String> = Vec::new();
        let text_of = |key: &str| tool_input.get(key).and_then(JValue::as_str).map(str::to_string);
        if let Some(key) = write_tool_path_key(tool_name) {
            raw.extend(text_of(key));
        }
        if let Some((_, key)) = PATCH_TOOL_TEXT_KEYS.iter().find(|(name, _)| *name == tool_name) {
            if let Some(text) = text_of(key) {
                raw.extend(PATCH_TARGET_LINE.captures_iter(&text).filter_map(|captures| captures.get(1)).map(|value| value.as_str().to_string()));
            }
        }
        let mut targets = Vec::new();
        for value in raw {
            let expanded = PathBuf::from(super::expand_user(self.ctx, self.site, &value)?);
            targets.push(super::pure_path(&self.expanded_cwd.join(expanded)));
        }
        Ok(targets)
    }

    /// `_no_open_todo_judgment(home, session)` — 이 세션 task 에 열린 할 일이 없으면 경고(막지 않는다). 대여 기록이 없거나 task 를
    /// 찾지 못하면 None(슬롯 주인 판정이 이미 거부한다). 기록이 있는데 깨졌으면 엔진 오류.
    pub(crate) fn no_open_todo_judgment(&self) -> Result<Option<Judgment>, EngineError> {
        let home = &self.ctx.home;
        let records = leases_file(home);
        if !crate::fs::is_file(&records)? {
            return Ok(None);
        }
        let (_leases, sessions) = slot_record_rows(&records)?;
        let Ok(task) = self.session_task(&sessions)? else { return Ok(None) };
        if !read_task_todos(home, &task)?.is_empty() {
            return Ok(None);
        }
        Ok(Some(warns(
            format!(
                "task {task} 에 열린 todo 가 없다 — 지금 하는 일이 기록에 없어서 다음 세션도 사용자도 그 일을 못 본다. {}",
                GuardCase::NoOpenTodo.action_line().unwrap_or_default()
            ),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_target_lines_trim_spaces_and_bom() {
        let text = "*** Begin Patch\n\u{feff}  *** Add File: /s/a.txt \r\n*** Update File: b c\n*** Move to: /d\n***  Add File: x\n";
        let found: Vec<&str> = PATCH_TARGET_LINE.captures_iter(text).map(|c| c.get(1).unwrap().as_str()).collect();
        assert_eq!(found, ["/s/a.txt", "b c", "/d"]);
    }
}
