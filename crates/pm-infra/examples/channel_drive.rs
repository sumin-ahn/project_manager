//! Rust 판 위임 채널 판정 구동기 (Python 쪽은 `tools/twoway/channel_drive.py`, 출력이 같다. T-1135 설계 9.4절).
//!
//! 사용: channel_drive --home <홈 뿌리> --inputs <입력 파일> --out <결과 파일>
//!
//! 입력 파일은 `[{"conf": [[키, 값], …], "self": 하네스, "role": 역할, "tier": 등급}, …]` 이다. 입력마다 `delegate_channel::decide` 를
//! 부르고 한 줄을 쓴다: 판정이면 `{"verdict", "harness", "model", "reason"}`, 오류면 `{"error": <예외 이름>, "message": <글>}`
//! (키 차례 고정, 비 ASCII 그대로). 카드 파일은 대조 장치가 홈에 깔아 둔다. 해결 방법 글의 스킬 표기는 이 프로세스 환경을 읽는다.

use pm_infra::delegate_channel::decide;
use pm_infra::env::Env;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::path::PathBuf;

fn option_value(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap_or_else(|| panic!("{name} 가 없다"));
    args[at + 1].clone()
}

fn text<'a>(row: &'a JValue, key: &str) -> &'a str {
    match row.get(key) {
        Some(JValue::Str(value)) => value,
        other => panic!("입력 {key} 가 글이 아니다: {other:?}"),
    }
}

fn line(pairs: &[(&str, &str)]) -> String {
    dumps(&JValue::Obj(pairs.iter().map(|(key, value)| (key.to_string(), JValue::Str(value.to_string()))).collect()), JsonLayout::OneLine)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let home = PathBuf::from(option_value(&args, "--home"));
    let inputs = loads(&std::fs::read_to_string(option_value(&args, "--inputs")).expect("입력 파일")).expect("입력 JSON");
    let env = Env::capture();
    let JValue::Arr(rows) = inputs else { panic!("입력은 배열이다") };
    let mut out = String::new();
    for row in &rows {
        let Some(JValue::Arr(pairs)) = row.get("conf") else { panic!("conf 가 배열이 아니다") };
        let conf: Vec<(String, String)> = pairs
            .iter()
            .map(|pair| match pair {
                JValue::Arr(items) => match items.as_slice() {
                    [JValue::Str(key), JValue::Str(value)] => (key.clone(), value.clone()),
                    _ => panic!("conf 쌍이 [글, 글] 이 아니다"),
                },
                _ => panic!("conf 쌍이 배열이 아니다"),
            })
            .collect();
        let result = decide(&home, text(row, "role"), text(row, "tier"), &conf, text(row, "self"), &env);
        out.push_str(&match result {
            Ok(decision) => line(&[("verdict", decision.verdict()), ("harness", &decision.harness), ("model", &decision.model), ("reason", &decision.reason)]),
            Err(error) => line(&[("error", &error.kind), ("message", &error.detail)]),
        });
        out.push('\n');
    }
    std::fs::write(option_value(&args, "--out"), out).expect("결과 쓰기");
}
