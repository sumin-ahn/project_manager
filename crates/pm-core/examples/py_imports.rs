//! import 읽기 예제 — 표준 입력의 줄마다 Python 원본 파일 경로를 받아 JSON 한 줄을 쓴다(두 판 대조의 "import 읽기" 단계).
//!
//! 줄: `{"names": [...], "targets": [[...], ...]}` 또는 읽지 못하면 `{"error": "<사유>"}`.

use pm_core::py_imports::scan_imports;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::io::{BufRead, Write};

fn strings(items: impl IntoIterator<Item = String>) -> JValue {
    JValue::Arr(items.into_iter().map(JValue::Str).collect())
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let path = line.expect("표준 입력 줄");
        let record = match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| String::from_utf8(b).map_err(|e| e.to_string())) {
            Err(error) => JValue::Obj(vec![("error".into(), JValue::Str(error))]),
            Ok(text) => match scan_imports(&text.replace("\r\n", "\n").replace('\r', "\n")) {
                Err(error) => JValue::Obj(vec![("error".into(), JValue::Str(error.to_string()))]),
                Ok(scan) => JValue::Obj(vec![
                    ("names".into(), strings(scan.names)),
                    ("targets".into(), JValue::Arr(scan.engine_targets.into_iter().map(strings).collect())),
                ]),
            },
        };
        writeln!(out, "{}", dumps(&record, JsonLayout::OneLine)).expect("표준 출력");
    }
}
