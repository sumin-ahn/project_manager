//! 위임 원출력 첨부와 cold 재투입 가드 (Python `infra/delegate_raw.py`).
//!
//! `--attach-raw` 는 raw 기록의 마감 행과 그 raw 파일의 최종 회신을 찾아 합성 프롬프트 끝에 바이트 그대로 붙인다. cold 재투입 가드는
//! 같은 티켓·역할의 마감 행을 찾는다. Python 판과 다르게 가는 곳: 가드가 읽는 기록이 손상이면 경고 뒤 통과하지 않고 엔진 오류다(D5).
//! 기록 파일이 없는 것은 실패가 아니므로 경고 뒤 None 이다.

use crate::fs::FsError;
use crate::harness::contract::harness_supports_resume;
use crate::harness::delegate_run::extract_reply;
use crate::out::Out;
use crate::raw_output::{raw_records, raw_storage, RawRecordError};
use pm_core::conf_schema::HARNESS_CHOICES;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_run_rules::{
    additional_reviewer_raw_answer, delegate_raw_stdout, select_attached_raw_record, AttachedRaw, ATTACH_RAW_SECTION_TITLE,
    DELEGATE_RAW_STDOUT_MARKER, RESUME_FIELD_TICKET,
};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{py_str_value, JValue, JsonErrorKind};
use std::path::Path;

/// `cold_reinjection_record(home, ticket, role, output_dir)` — 같은 티켓·역할의 가장 최근(`started_at` 글 차례) 마감 행. 기록 파일이
/// 없으면 경고 한 줄 뒤 None, 읽지 못하면 엔진 오류다(D5).
pub fn cold_reinjection_record(home: &Home, ticket: &str, role: &str, output_dir: Option<&Path>, out: &Out)
    -> Result<Option<JValue>, EngineError> {
    let (_raw_dir, record_path) = raw_storage(home, output_dir)?;
    if !crate::fs::is_file(&record_path)? {
        out.err_line(&format!(
            "경고: cold 재투입 비용 가드가 raw 출력 기록을 찾지 못해 fail-open 합니다: {}",
            crate::paths::display(&record_path)
        ));
        return Ok(None);
    }
    let rows = raw_records(&record_path, false, true)?;
    let mut best: Option<JValue> = None;
    for row in rows {
        let matches = row.get(RESUME_FIELD_TICKET).and_then(JValue::as_str) == Some(ticket)
            && row.get("role").and_then(JValue::as_str) == Some(role)
            && !matches!(row.get("finished_at"), None | Some(JValue::Null));
        if !matches {
            continue;
        }
        let key = |value: &JValue| py_str_value(value.get("started_at"));
        if best.as_ref().is_none_or(|current| key(&row) > key(current)) {
            best = Some(row);
        }
    }
    Ok(best)
}

/// `cold_reinjection_rejection(ticket, role, harness, record)` — 거부 글과 하네스 재개 지원에 맞는 재호출 안내. `record_id` 는 그 행의
/// `id` 를 Python `str` 로 쓴 글이다.
pub fn cold_reinjection_rejection(ticket: &str, role: &str, harness: &str, record_id: &str) -> String {
    let mut lines = vec![format!("오류: cold 재투입 거부 — ticket={ticket} · role={role}의 완료 레코드가 이미 있습니다(id={record_id}).")];
    if harness_supports_resume(harness) {
        lines.push(format!("  · 이어서 재실행: --resume-from {ticket}"));
    }
    lines.push("  · 의도적 fresh 재실행: --fresh <사유>".to_string());
    lines.join("\n")
}

/// `_attached_record_reply(record, raw_path)` — 기록이 가리키는 raw 의 최종 회신(요약 없음).
fn attached_record_reply(record: &JValue, raw_path: &Path) -> Result<String, DelegateError> {
    let shown = crate::paths::display(raw_path);
    let record_id = py_str_value(record.get("id"));
    let content = crate::fs::read_text(raw_path)
        .map_err(|error: FsError| DelegateError::new(format!("첨부 raw 읽기 실패: {shown} ({}: {error})", error.type_name())))?;
    let harness = record.get("harness").and_then(JValue::as_str);
    let reply = if content.contains(DELEGATE_RAW_STDOUT_MARKER) {
        let Some(harness) = harness else {
            return Err(DelegateError::new(format!("첨부 레코드 harness 형식 오류: {record_id}")));
        };
        extract_reply(harness, delegate_raw_stdout(&content, &shown)?)?
    } else {
        let answer = additional_reviewer_raw_answer(&content);
        match harness.filter(|name| HARNESS_CHOICES.contains(name)) {
            Some(harness) => extract_reply(harness, &answer)?,
            // 사용자 지정 리뷰어 명령의 raw 회신 자리는 이미 최종 회신 글이다.
            None => Some(answer),
        }
    };
    match reply {
        Some(reply) if !py_strip(&reply).is_empty() => Ok(reply),
        _ => Err(DelegateError::new(format!("첨부 raw에서 최종 reply를 추출하지 못함: record={record_id} · raw={shown}"))),
    }
}

/// raw 기록 읽기 실패 → `--attach-raw` 의 `DelegateError`(Python 이 잡는 OSError·UnicodeError·ValueError). Rust 판만 읽지 못하는 JSON
/// (겹침 깊이 초과·짝 없는 대리 코드)은 엔진 오류다.
fn attach_read_failure(record_path: &Path, error: RawRecordError) -> Result<DelegateError, EngineError> {
    let detail = match &error {
        RawRecordError::Json(json, _) if json.kind != JsonErrorKind::Invalid => return Err(error.into()),
        RawRecordError::Engine(engine) => format!("{}: {}", engine.kind, engine.detail),
        other => format!("{}: {other}", other.type_name()),
    };
    Ok(DelegateError::new(format!("--attach-raw raw 출력 기록 읽기 실패: {} ({detail})", crate::paths::display(record_path))))
}

/// `resolve_attached_raw(home, selector, output_dir)` — `--attach-raw` 를 실제 마감 기록 행과 raw 최종 회신으로 푼다. 선택자가 없거나 비면
/// None. 기록 없음·읽기 실패·행 형식 오류·회신 없음은 안쪽 `DelegateError` 다.
pub fn resolve_attached_raw(home: &Home, selector: Option<&str>, output_dir: Option<&Path>)
    -> Result<Result<Option<AttachedRaw>, DelegateError>, EngineError> {
    let Some(selector) = selector.filter(|value| !value.is_empty()) else { return Ok(Ok(None)) };
    let (_raw_dir, record_path) = raw_storage(home, output_dir)?;
    if !crate::fs::is_file(&record_path)? {
        return Ok(Err(DelegateError::new(format!("--attach-raw raw 출력 기록이 없음: {}", crate::paths::display(&record_path)))));
    }
    let rows = match raw_records(&record_path, false, true) {
        Ok(rows) => rows,
        Err(error) => return Ok(Err(attach_read_failure(&record_path, error)?)),
    };
    let record = match select_attached_raw_record(&rows, selector) {
        Ok(record) => record,
        Err(error) => return Ok(Err(error)),
    };
    let record_id = py_str_value(record.get("id"));
    let raw_value = match record.get("raw_path") {
        Some(JValue::Str(value)) if !value.is_empty() => value.clone(),
        _ => return Ok(Err(DelegateError::new(format!("첨부 레코드 raw_path 형식 오류: {record_id}")))),
    };
    let raw_path = Path::new(&raw_value);
    if !raw_path.is_absolute() {
        return Ok(Err(DelegateError::new(format!("첨부 레코드 raw_path가 절대경로가 아님: {record_id} · {}", py_repr_str(&raw_value)))));
    }
    Ok(attached_record_reply(record, raw_path).map(|reply| Some(AttachedRaw { record_id, reply })))
}

/// `append_attached_raw(task_text, attached)` — 첨부 회신을 합성 프롬프트 끝에 바이트 그대로 붙인다.
pub fn append_attached_raw(task: &str, attached: Option<&AttachedRaw>) -> String {
    match attached {
        None => task.to_string(),
        Some(attached) => format!("{task}\n\n{ATTACH_RAW_SECTION_TITLE}\n\n{}", attached.reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::Fixture;
    use crate::raw_output::{finish_raw_record, start_raw_record, RawFinish, RawStart};
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::delegate_run_rules::DELEGATE_RAW_SURFACE;

    const TICKET: &str = "T-0650";

    /// Python `_seed_t0650_raw` — 실제 기록 API 로 시작(·마감) 행 하나와 raw 파일.
    fn seed(output_dir: &Path, role: &str, completed: bool) {
        std::fs::create_dir_all(output_dir).unwrap();
        let raw_path = output_dir.join(format!("seed_{role}.txt"));
        std::fs::write(&raw_path, "# pm_delegate raw 출력 (감사)\n").unwrap();
        let extra = [(RESUME_FIELD_TICKET.to_string(), JValue::Str(TICKET.to_string()))];
        let start = RawStart { surface: DELEGATE_RAW_SURFACE, harness: "codex", model: "gpt-x", role, raw_path: &raw_path, attempt: "primary", extra: &extra };
        let record_path = output_dir.join("raw_outputs.json");
        let id = start_raw_record(&record_path, &start, &FIXED_CLOCK).unwrap();
        if completed {
            let finish = RawFinish { rc: 0, elapsed_sec: 0.1, silence_sec: None, finish_note: None, extra: &[] };
            finish_raw_record(&record_path, &id, &finish, &FIXED_CLOCK).unwrap();
        }
    }

    /// Python `test_t0650_cold_guard_uses_real_record_shapes` — 완료는 거부, 미마감은 통과, 기록 없음은 경고 뒤 통과. 손상은 D5.
    #[test]
    fn cold_guard_uses_real_record_shapes() {
        let fixture = Fixture::new();
        for (shape, blocked) in [("completed", true), ("unfinished", false)] {
            let output_dir = fixture.dir.path().join(shape);
            seed(&output_dir, "developer", shape == "completed");
            let record = cold_reinjection_record(&fixture.home, TICKET, "developer", Some(&output_dir), &fixture.out).unwrap();
            assert_eq!(record.is_some(), blocked, "{shape}");
            // 다른 역할 행은 거부 근거가 아니다.
            assert!(cold_reinjection_record(&fixture.home, TICKET, "architect", Some(&output_dir), &fixture.out).unwrap().is_none());
        }
        assert!(!fixture.stderr().contains("fail-open"));
        let missing = fixture.dir.path().join("missing");
        assert!(cold_reinjection_record(&fixture.home, TICKET, "developer", Some(&missing), &fixture.out).unwrap().is_none());
        assert!(fixture.stderr().contains("fail-open"));
    }

    /// D5: cold 가드가 읽는 기록이 손상이면 경고 뒤 통과하지 않고 엔진 오류다.
    #[test]
    fn damaged_record_is_an_error() {
        let fixture = Fixture::new();
        let output_dir = fixture.dir.path().join("corrupt");
        std::fs::create_dir_all(&output_dir).unwrap();
        std::fs::write(output_dir.join("raw_outputs.json"), "{broken").unwrap();
        let error = cold_reinjection_record(&fixture.home, TICKET, "developer", Some(&output_dir), &fixture.out).unwrap_err();
        assert_eq!(error.kind, "JSONDecodeError");
        assert!(!fixture.stderr().contains("fail-open"));
    }

    /// Python `test_t0650_cold_rejection_omits_resume_for_unsupported_harness`.
    #[test]
    fn cold_rejection_omits_resume_for_unsupported_harness() {
        let message = cold_reinjection_rejection(TICKET, "developer", "opencode", "record-1");
        assert!(!message.contains("--resume-from"));
        assert!(message.contains("--fresh <사유>"));
        let codex = cold_reinjection_rejection(TICKET, "developer", "codex", "record-1");
        assert_eq!(
            codex,
            "오류: cold 재투입 거부 — ticket=T-0650 · role=developer의 완료 레코드가 이미 있습니다(id=record-1).\n  · 이어서 재실행: --resume-from \
             T-0650\n  · 의도적 fresh 재실행: --fresh <사유>"
        );
    }

    /// `--attach-raw`: 마감 행의 raw 최종 회신을 바이트 그대로 붙이고, 기록 없음·raw_path 상대 경로는 `DelegateError` 다.
    #[test]
    fn attached_raw_resolves_the_final_reply() {
        let fixture = Fixture::new();
        let output_dir = fixture.dir.path().join("attach");
        assert!(resolve_attached_raw(&fixture.home, Some("x"), Some(&output_dir)).unwrap().unwrap_err().message().contains("기록이 없음"));
        assert!(resolve_attached_raw(&fixture.home, None, Some(&output_dir)).unwrap().unwrap().is_none());
        std::fs::create_dir_all(&output_dir).unwrap();
        let raw_path = output_dir.join("pm_delegate_codex_1.txt");
        let stdout = "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"판정: 통과\\n- 없음\"}}";
        std::fs::write(&raw_path, format!("# pm_delegate raw 출력 (감사)\n# harness: codex\n\n## stdout\n{stdout}\n\n## stderr\n")).unwrap();
        let start = RawStart { surface: DELEGATE_RAW_SURFACE, harness: "codex", model: "m", role: "code-reviewer", raw_path: &raw_path, attempt: "primary", extra: &[] };
        let record_path = output_dir.join("raw_outputs.json");
        let id = start_raw_record(&record_path, &start, &FIXED_CLOCK).unwrap();
        finish_raw_record(&record_path, &id, &RawFinish { rc: 0, elapsed_sec: 1.0, silence_sec: None, finish_note: None, extra: &[] }, &FIXED_CLOCK)
            .unwrap();
        let attached = resolve_attached_raw(&fixture.home, Some(&id), Some(&output_dir)).unwrap().unwrap().unwrap();
        assert_eq!(attached.record_id, id);
        assert_eq!(attached.reply, "판정: 통과\n- 없음");
        assert_eq!(append_attached_raw("본문", Some(&attached)), format!("본문\n\n{ATTACH_RAW_SECTION_TITLE}\n\n판정: 통과\n- 없음"));
        assert_eq!(append_attached_raw("본문", None), "본문");
    }
}
