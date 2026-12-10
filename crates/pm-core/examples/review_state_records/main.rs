//! 대조 장치용: `tools/twoway/gen_review_state_cases.py --tickets` 가 쓴 자료(`묶음<TAB>입력 hex<TAB>Python 기록 hex`)의 줄마다
//! Rust 기록을 만들어 같은 줄 순서로 `묶음<TAB>입력 hex<TAB>Rust 기록 hex` 를 쓴다. 비교는 대조 장치가 한다.
//!
//! 사용: `review_state_records <입력 hex 파일> <출력 hex 파일>`

mod record;

use std::process::ExitCode;

fn unhex(text: &str) -> Result<String, String> {
    if text.len() % 2 != 0 {
        return Err(format!("hex 길이가 홀수다: {}", text.len()));
    }
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|e| format!("hex: {e}")))
        .collect::<Result<Vec<u8>, String>>()?;
    String::from_utf8(bytes).map_err(|e| format!("UTF-8 이 아닌 입력: {e}"))
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn run(input: &str, output: &str) -> Result<usize, String> {
    let data = std::fs::read_to_string(input).map_err(|e| format!("{input}: {e}"))?;
    let mut lines = Vec::new();
    for (number, line) in data.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        let [group, input_hex, _python_record] = parts[..] else {
            return Err(format!("{}번째 줄의 칸 수가 3 이 아니다", number + 1));
        };
        let record = record::record_for(group, &unhex(input_hex)?).map_err(|e| format!("{}번째 줄: {e}", number + 1))?;
        lines.push(format!("{group}\t{input_hex}\t{}\n", hex(&record)));
    }
    std::fs::write(output, lines.concat()).map_err(|e| format!("{output}: {e}"))?;
    Ok(lines.len())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("사용: review_state_records <입력 hex 파일> <출력 hex 파일>");
        return ExitCode::from(2);
    };
    match run(input, output) {
        Ok(count) => {
            println!("records {count}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("review_state_records: {message}");
            ExitCode::FAILURE
        }
    }
}
