//! 표준 출력 한 줄 쓰기. 쓰자마자 flush 하고, 닫힌 파이프는 버리며, 그 밖의 쓰기 실패는 표준 오류에 한 줄을 남기고 실패로 돌려준다
//! (부르는 쪽은 종료 코드 1). Windows 창 하위 시스템에서 넘겨받은 핸들이 없으면 표준 라이브러리가 쓰기를 성공으로 버린다.
//! `--log` 로 기록 파일을 정했으면(`log_file::install`) 표준 출력·오류 대신 그 파일에 쓴다.

use std::io::Write;

/// 표준 출력에 쓰지 못한 실행의 종료 코드.
pub(crate) const OUTPUT_FAILED_RC: i32 = 1;

pub(crate) fn say(line: &str) -> Result<(), ()> {
    if let Some(log) = crate::log_file::installed() {
        return log.line(line).map_err(|error| complain(&format!("[중단] 기록 파일에 쓰지 못했다: {error}")));
    }
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => {
            complain(&format!("[중단] 표준 출력에 쓰지 못했다: {error}"));
            Err(())
        }
    }
}

pub(crate) fn say_lines<S: AsRef<str>>(lines: &[S]) -> Result<(), ()> {
    lines.iter().try_for_each(|line| say(line.as_ref()))
}

/// 표준 오류 한 줄. 표준 오류마저 쓰지 못하면 알릴 자리가 없다.
pub(crate) fn complain(line: &str) {
    if let Some(log) = crate::log_file::installed() {
        let _unreportable = log.line(line);
        return;
    }
    let _unreportable = writeln!(std::io::stderr(), "{line}");
}
