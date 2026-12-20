//! 하네스 기록 읽기(R7-07, `pm_infra::hook_readers`) — Claude 대화 기록·Codex rollout·상태줄 입력의 점유 토큰.
//!
//! 옮긴 Python 시험: `tests/test_codex_ctx_guard.py` 의 rollout 다섯(실측 줄은 짧게 줄였다), `tests/test_ctx_default_mirror.py`,
//! `tests/test_claude_ctx_guard.py::test_hook_boundary_waits_for_postboundary_usage_before_refiring` 의 읽기 몫. 기록이 폴더인 경우는
//! Python 판과 다른 동작(D3, 엔진 오류)이다.

use pm_infra::hook_readers::{claude_transcript_reading, codex_rollout_tokens, statusline_tokens, TranscriptReading, READ_CHUNK_BYTES, ROLLOUT_TAIL_BYTES, TAIL_WINDOW_BYTES};
use pm_pycompat::pyjson::loads;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 새 임시 폴더(끝나면 지운다).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let path = std::env::temp_dir().join(format!("pm-hook-readers-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path_text(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

fn token_count(input: &str) -> String {
    format!(r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":30516}},"last_token_usage":{{"input_tokens":{input}}}}}}}}}"#)
}

fn usage(tokens: &str, model: &str) -> String {
    format!(r#"{{"type":"assistant","message":{{"model":"{model}","usage":{{"input_tokens":{tokens}}}}}}}"#)
}

fn boundary(uuid: &str) -> String {
    format!(r#"{{"type":"system","subtype":"compact_boundary","uuid":"{uuid}"}}"#)
}

const LIVE_INPUT_TOKENS: i128 = 15328;

fn live_rollout() -> String {
    [
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec"}}"#.to_string(),
        token_count("15188"),
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"DONE"}}"#.to_string(),
        token_count("15328"),
        String::new(),
    ]
    .join("\n")
}

// ── Codex rollout ───────────────────────────────────────────────────────

#[test]
fn rollout_reads_the_last_token_usage_not_the_thread_total() {
    let scratch = Scratch::new();
    let path = scratch.write("rollout.jsonl", &live_rollout());
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), LIVE_INPUT_TOKENS);
}

#[test]
fn rollout_tail_drops_its_partial_first_line_and_prefers_the_newest_record() {
    let scratch = Scratch::new();
    // 꼬리 첫 줄이 잘린 자리에서 시작하도록, 꼬리 경계를 걸친 한 줄 안에 오래된 값을 둔다.
    let stale = token_count("999");
    let filler = format!("{}\n", "f".repeat(ROLLOUT_TAIL_BYTES as usize));
    let straddling = token_count("777");
    let tail = live_rollout();
    let body = format!("{stale}\n{filler}{straddling}\n{tail}");
    let path = scratch.write("rollout.jsonl", &body);
    assert!(std::fs::metadata(&path).unwrap().len() > ROLLOUT_TAIL_BYTES);
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), LIVE_INPUT_TOKENS);
    // 꼬리 시작이 줄 중간이면 그 나머지가 온전한 JSON 이어도 버린다(Python `lines[1:]`). 꼬리가 `p` 열 개 바로 뒤에서 시작한다.
    let record = token_count("555");
    let rest = format!("{}\n", "q".repeat(ROLLOUT_TAIL_BYTES as usize - record.len() - 2));
    let partial = format!("{}{record}\n{rest}", "p".repeat(10));
    assert_eq!(partial.len() as u64 - ROLLOUT_TAIL_BYTES, 10);
    let path = scratch.write("partial.jsonl", &partial);
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), 0);
    let whole = format!("{record}\n{rest}");
    let path = scratch.write("whole.jsonl", &whole);
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), 555, "꼬리가 파일 처음이면 첫 줄을 읽는다");
}

#[test]
fn rollout_missing_or_empty_path_is_unmeasured() {
    let scratch = Scratch::new();
    assert_eq!(codex_rollout_tokens("").unwrap(), 0);
    assert_eq!(codex_rollout_tokens("  ").unwrap(), 0);
    assert_eq!(codex_rollout_tokens(&path_text(&scratch.0.join("no-such.jsonl"))).unwrap(), 0);
    let file = scratch.write("file.txt", "x");
    assert_eq!(codex_rollout_tokens(&path_text(&file.join("rollout.jsonl"))).unwrap(), 0, "중간이 폴더 아님(NotADirectory)도 측정 없음");
}

#[test]
fn rollout_path_that_is_a_folder_is_an_engine_error() {
    let scratch = Scratch::new();
    assert!(codex_rollout_tokens(&path_text(&scratch.0)).is_err());
}

#[test]
fn rollout_without_usable_usage_is_unmeasured() {
    let scratch = Scratch::new();
    let body = [
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"hi"}}"#,
        "not json at all",
        r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
        r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":-3}}}}"#,
        r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":true}}}}"#,
        "",
    ]
    .join("\n");
    let path = scratch.write("noise.jsonl", &body);
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), 0);
}

#[test]
fn rollout_skips_damaged_last_records_to_an_older_usable_one() {
    let scratch = Scratch::new();
    let body = format!("{}{}\n\u{fffd}broken\n", live_rollout(), r#"{"type":"event_msg","payload":{"type":"token_count","info":{}}}"#);
    let mut bytes = body.into_bytes();
    bytes.extend_from_slice(b"\xff\xfe\n");
    let path = scratch.0.join("damaged.jsonl");
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(codex_rollout_tokens(&path_text(&path)).unwrap(), LIVE_INPUT_TOKENS);
}

#[test]
fn first_turn_before_any_response_is_unmeasured_on_both_harnesses() {
    let scratch = Scratch::new();
    let transcript = scratch.write("transcript.jsonl", "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n");
    let rollout = scratch.write("rollout.jsonl", "{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\",\"message\":\"hi\"}}\n");
    assert_eq!(claude_transcript_reading(&transcript).unwrap(), TranscriptReading { tokens: 0, model: None, boundary: None });
    assert_eq!(codex_rollout_tokens(&path_text(&rollout)).unwrap(), 0);
}

// ── Claude 대화 기록 ────────────────────────────────────────────────────

#[test]
fn transcript_reads_the_latest_usage_and_its_model() {
    let scratch = Scratch::new();
    let body = format!("{}\n{}\n{}\n", usage("100", "m-old"), usage("190000", "m-new"), r#"{"type":"user","message":{"content":"x"}}"#);
    let path = scratch.write("t.jsonl", &body);
    assert_eq!(claude_transcript_reading(&path).unwrap(), TranscriptReading { tokens: 190000, model: Some("m-new".into()), boundary: None });
    let missing = scratch.0.join("missing.jsonl");
    assert_eq!(claude_transcript_reading(&missing).unwrap(), TranscriptReading { tokens: 0, model: None, boundary: None });
    let under_file = scratch.write("plain", "x").join("t.jsonl");
    assert_eq!(claude_transcript_reading(&under_file).unwrap().tokens, 0);
}

#[test]
fn transcript_folder_path_is_an_engine_error() {
    let scratch = Scratch::new();
    assert!(claude_transcript_reading(&scratch.0).is_err());
}

#[test]
fn transcript_waits_for_post_boundary_usage() {
    let scratch = Scratch::new();
    let before = format!("{}\n{}\n", usage("190000", "m"), boundary("b-1"));
    let path = scratch.write("t.jsonl", &before);
    assert_eq!(claude_transcript_reading(&path).unwrap(), TranscriptReading { tokens: 0, model: None, boundary: Some("b-1".into()) });
    let after = format!("{before}{}\n", usage("150000", "m"));
    std::fs::write(&path, after).unwrap();
    assert_eq!(claude_transcript_reading(&path).unwrap(), TranscriptReading { tokens: 150000, model: Some("m".into()), boundary: Some("b-1".into()) });
}

#[test]
fn boundary_without_uuid_reports_the_python_text() {
    let scratch = Scratch::new();
    let path = scratch.write("t.jsonl", "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n");
    let error = claude_transcript_reading(&path).unwrap_err();
    assert_eq!((error.kind.as_str(), error.detail.as_str()), ("ValueError", "compact 경계 항목에 uuid 가 없음(timestamp=None)"));
    let stamped = scratch.write("s.jsonl", "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"uuid\":\"\",\"timestamp\":\"2026\"}\n");
    assert_eq!(claude_transcript_reading(&stamped).unwrap_err().detail, "compact 경계 항목에 uuid 가 없음(timestamp='2026')");
}

#[test]
fn line_across_a_read_chunk_boundary_is_read_whole() {
    let scratch = Scratch::new();
    let line = usage("42", &"m".repeat(READ_CHUNK_BYTES));
    let body = format!("{line}\n{}\n", "{\"type\":\"user\"}");
    let path = scratch.write("t.jsonl", &body);
    let reading = claude_transcript_reading(&path).unwrap();
    assert_eq!(reading.tokens, 42);
    assert_eq!(reading.model.map(|model| model.len()), Some(READ_CHUNK_BYTES));
}

#[test]
fn boundary_search_stops_after_the_tail_window_once_usage_is_found() {
    let scratch = Scratch::new();
    let filler_line = format!("{{\"type\":\"user\",\"pad\":\"{}\"}}\n", "z".repeat(1000));
    let filler = filler_line.repeat(TAIL_WINDOW_BYTES / filler_line.len() + 2);
    let far = format!("{}\n{filler}{}\n", boundary("b-far"), usage("7", "m"));
    let path = scratch.write("far.jsonl", &far);
    assert_eq!(claude_transcript_reading(&path).unwrap(), TranscriptReading { tokens: 7, model: Some("m".into()), boundary: None });
    let near = format!("{}\n{}\n", boundary("b-near"), usage("7", "m"));
    let path = scratch.write("near.jsonl", &near);
    assert_eq!(claude_transcript_reading(&path).unwrap().boundary, Some("b-near".into()));
}

/// 24 MiB 기록에서도 끝에서 (끝부분 범위 + 읽기 단위 2개) 밖은 읽지 않는다(Python
/// `test_claude_ctx_guard.py::test_transcript_reading_touches_only_the_tail`). 그 밖 바로 앞에 uuid 없는 압축 경계 줄(읽으면 오류)을
/// 두어 읽은 범위를 결과로 드러낸다. 같은 줄을 끝부분 범위 가운데 두면 오류가 나는 것으로 탐침이 살아 있음을 함께 본다.
#[test]
fn transcript_reading_touches_only_the_tail() {
    const FILE_BYTES: usize = 24 * 1024 * 1024;
    let tail_bytes = TAIL_WINDOW_BYTES + 2 * READ_CHUNK_BYTES;
    let scratch = Scratch::new();
    let filler_line = format!("{{\"type\":\"user\",\"pad\":\"{}\"}}\n", "z".repeat(1000));
    let last = format!("{}\n", usage("120000", "m-large"));
    let bad = r#"{"type":"system","subtype":"compact_boundary"}"#.to_string() + "\n";
    let fill = |bytes: usize| -> String {
        let mut text = filler_line.repeat(bytes / filler_line.len());
        let rest = bytes - text.len();
        if rest > 0 {
            // 남는 길이는 짧은 줄 하나로 채운다(`{}` 와 줄바꿈 3바이트 이상).
            text.push_str(&format!("{{{}}}\n", " ".repeat(rest.saturating_sub(3))));
        }
        text
    };
    let tail = fill(tail_bytes - last.len()) + &last;
    assert_eq!(tail.len(), tail_bytes);
    let head = fill(FILE_BYTES - tail_bytes - bad.len()) + &bad;
    let path = scratch.write("large.jsonl", &(head + &tail));
    assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, FILE_BYTES);
    let reading = claude_transcript_reading(&path).expect("끝부분 밖의 깨진 경계 줄은 읽지 않는다");
    assert_eq!(reading, TranscriptReading { tokens: 120_000, model: Some("m-large".into()), boundary: None });
    // 탐침 확인: 같은 줄이 끝부분 범위의 가운데 있으면 읽혀서 오류다.
    let half = TAIL_WINDOW_BYTES / 2;
    let inside = fill(FILE_BYTES - half - bad.len()) + &bad + &fill(half - last.len()) + &last;
    let path = scratch.write("inside.jsonl", &inside);
    let error = claude_transcript_reading(&path).expect_err("범위 안의 uuid 없는 경계는 오류");
    assert_eq!(error.kind, "ValueError");
}

#[test]
fn bool_float_and_negative_token_values_sum_like_python() {
    let scratch = Scratch::new();
    let line = r#"{"type":"assistant","message":{"model":"m","usage":{"input_tokens":true,"cache_creation_input_tokens":10.9,"cache_read_input_tokens":-1}}}"#;
    let path = scratch.write("t.jsonl", &format!("{line}\n"));
    assert_eq!(claude_transcript_reading(&path).unwrap().tokens, 10);
    let not_positive = r#"{"type":"assistant","message":{"model":"m","usage":{"input_tokens":-5,"cache_read_input_tokens":"9"}}}"#;
    let path = scratch.write("n.jsonl", &format!("{}\n{not_positive}\n", usage("3", "older")));
    assert_eq!(claude_transcript_reading(&path).unwrap(), TranscriptReading { tokens: 3, model: Some("older".into()), boundary: None });
    let window = loads(r#"{"current_usage": {"input_tokens": 100, "cache_read_input_tokens": 2.5, "cache_creation_input_tokens": false}}"#).unwrap();
    assert_eq!(statusline_tokens(&window).unwrap(), 102);
    assert_eq!(statusline_tokens(&loads(r#"{"current_usage": {"input_tokens": -9}}"#).unwrap()).unwrap(), 0);
    assert_eq!(statusline_tokens(&loads(r#"{"current_usage": null}"#).unwrap()).unwrap(), 0);
    assert_eq!(statusline_tokens(&loads("{}").unwrap()).unwrap(), 0);
}
