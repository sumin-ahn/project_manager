//! 시험용 가짜 `pm` (R6-07 설계 19장). 자기 실행 파일 끝의 `\n#pm-fake-identity=<판> <커밋>` 꼬리를 읽어 `--version` 에 정체 줄
//! `pm <판> (<커밋>)` 을 낸다(꼬리가 없으면 아무것도 내지 않고 1). 그 밖 인자는 `PM_FAKE_LOG` 파일에 pid·작업 폴더·인자를 한 줄씩
//! 덧붙이고 `PM_FAKE_SAY` 가 있으면 그 값을 표준 출력에 한 줄로 쓴 뒤 `PM_FAKE_RC`(없으면 0)로 끝난다. `--sleep <초>` 는 그만큼 기다린
//! 뒤 같은 일을 한다. 시험 도우미가 이 예제를 컴파일해 꼬리를 붙여 정체가 다른 파일을 만든다(sha256 도 다르다). 세 변수는 이 예제만
//! 읽는다(엔진 변수가 아니다).

use std::io::Write;

const TAIL_MARK: &[u8] = b"\n#pm-fake-identity=";
/// 꼬리 글의 상한(판과 40자 커밋, 줄바꿈).
const TAIL_LIMIT: usize = 80;

fn identity() -> Option<String> {
    let bytes = std::fs::read(std::env::current_exe().ok()?).ok()?;
    let start = bytes.windows(TAIL_MARK.len()).rposition(|window| window == TAIL_MARK)? + TAIL_MARK.len();
    // 꼬리는 파일 끝의 짧은 한 줄이다(꼬리 없는 파일에서는 위 표지가 이 상수 자리를 가리킨다).
    if bytes.len() - start > TAIL_LIMIT {
        return None;
    }
    let tail = std::str::from_utf8(&bytes[start..]).ok()?.trim_end();
    let (version, commit) = tail.split_once(' ')?;
    Some(format!("pm {version} ({commit})"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        match identity() {
            Some(line) => {
                println!("{line}");
                return;
            }
            None => std::process::exit(1),
        }
    }
    let mut rest = args.as_slice();
    if rest.first().map(String::as_str) == Some("--sleep") {
        let seconds: u64 = rest.get(1).and_then(|value| value.parse().ok()).unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        rest = &rest[2.min(rest.len())..];
    }
    if let Some(log) = std::env::var_os("PM_FAKE_LOG") {
        let cwd = std::env::current_dir().map(|dir| dir.display().to_string()).unwrap_or_default();
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log).expect("PM_FAKE_LOG 열기");
        writeln!(file, "pid={} cwd={cwd} args={}", std::process::id(), rest.join("\u{1f}")).expect("PM_FAKE_LOG 쓰기");
    }
    if let Some(line) = std::env::var_os("PM_FAKE_SAY") {
        println!("{}", line.to_string_lossy());
    }
    let code: i32 = std::env::var("PM_FAKE_RC").ok().and_then(|value| value.parse().ok()).unwrap_or(0);
    std::process::exit(code);
}
