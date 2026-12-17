//! 콘솔 출력 인코딩 판정 (Python `infra/console.py` 의 부모 판정·받아 가는 쪽 코드페이지·대체 표·안내 줄·
//! 닫힌 파이프 판정).
//!
//! PowerShell 5.x 가 하위 명령의 출력을 파이프로 받아 `[Console]::OutputEncoding`(콘솔 코드페이지)으로 읽는 경우에만
//! 사람 출력을 그 코드페이지 바이트로 바꾼다. 판정은 OS 를 인자로 받는 순수 함수이고 Windows 호출은 `win` 뿐이다.

use pm_core::platform::Os;
use std::io;

const UTF8_CODEPAGE: u32 = 65001;
/// 콘솔이 없을 때 `GetConsoleOutputCP` 가 돌려주는 값.
const NO_CONSOLE_CODEPAGE: u32 = 0;
const MAX_ANCESTOR_DEPTH: usize = 8;
const POWERSHELL_PROCESS_NAMES: [&str; 2] = ["powershell.exe", "pwsh.exe"];
/// 표준 입출력을 그대로 자식에게 넘기는 런처·배치 셸(Python 런처, 루트 파사드의 cmd). python 은 넘기지 않는다.
const STDIO_PASSTHROUGH_PROCESS_NAMES: [&str; 3] = ["py.exe", "pyw.exe", "cmd.exe"];
const UNMAPPED_REPLACEMENT: &str = "?";

/// 코드페이지로 못 바꾸는 글자의 ASCII 대체 표 (`_TRANSLIT`).
pub const TRANSLIT: [(char, &str); 13] = [
    ('—', "-"),
    ('–', "-"),
    ('→', "->"),
    ('←', "<-"),
    ('✓', "v"),
    ('✗', "x"),
    ('•', "*"),
    ('…', "..."),
    ('“', "\""),
    ('”', "\""),
    ('‘', "'"),
    ('’', "'"),
    ('⚠', "!"),
];

/// Python 3.12 가 `cp<N>` 코덱으로 아는 코드페이지에서 65001 을 뺀 것. Python 판의 `codecs.lookup` 성공 조건과 같다.
pub const PYTHON_CODEC_CODEPAGES: [u32; 45] = [
    154, 273, 367, 424, 437, 500, 720, 737, 775, 819, 850, 852, 855, 856, 857, 858, 860, 861, 862, 863, 864, 865, 866,
    869, 874, 875, 932, 936, 949, 950, 1006, 1026, 1051, 1125, 1140, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257,
    1258, 1361,
];

/// `_parent_process_name` — (번호, 부모 번호, 실행 파일) 표에서 `me` 부터 최대 8단계 올라가며 통과 런처를 건너뛴 첫
/// 조상의 이름(소문자). 이미 지난 번호, 표에 없는 번호, 빈 이름이면 없음.
pub fn parent_name(table: &[(u32, u32, String)], me: u32) -> Option<String> {
    let lookup = |pid: u32| table.iter().find(|(number, _, _)| *number == pid);
    let mut current = me;
    let mut visited = vec![me];
    for _ in 0..MAX_ANCESTOR_DEPTH {
        let (_, parent_pid, _) = lookup(current)?;
        let parent_pid = *parent_pid;
        if visited.contains(&parent_pid) {
            return None;
        }
        visited.push(parent_pid);
        let (_, _, exe) = lookup(parent_pid)?;
        if exe.is_empty() {
            return None;
        }
        // `ntpath.basename` — 두 구분자 모두.
        let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
        if !STDIO_PASSTHROUGH_PROCESS_NAMES.contains(&name.as_str()) {
            return Some(name);
        }
        current = parent_pid;
    }
    None
}

/// `_powershell_capture_encoding` — 받아 가는 쪽이 읽는 코드페이지. Windows, PowerShell 부모, 0·65001 이 아니고 Python
/// 코덱 코드페이지일 때만.
pub fn capture_codepage(os: Os, parent: Option<&str>, console_output_cp: u32) -> Option<u32> {
    let powershell_parent = parent.is_some_and(|name| POWERSHELL_PROCESS_NAMES.contains(&name));
    let convertible = console_output_cp != NO_CONSOLE_CODEPAGE
        && console_output_cp != UTF8_CODEPAGE
        && PYTHON_CODEC_CODEPAGES.contains(&console_output_cp);
    (os == Os::Windows && powershell_parent && convertible).then_some(console_output_cp)
}

/// 완료 자식에게 받아 가는 쪽 코드페이지를 물려주는 변수(Python 변수 이름 그대로). 값은 `<부모 pid>:cp<N>`.
pub const INHERITED_CAPTURE_ENV: &str = "PM_CONSOLE_CAPTURE_ENCODING";
const INHERITED_CODEPAGE_MARK: &str = ":cp";

/// 물려받은 코드페이지 읽기(R6-07 설계 12장). Windows 이고 값의 pid 가 자기 부모 pid 와 같을 때만 그 코드페이지를 쓴다. 그 밖(값 없음,
/// Windows 아님, 다른 부모)은 값을 보지 않는다. 꼴이 틀리거나 받는 코드페이지가 아니면 엔진 오류.
pub fn inherited_capture(value: Option<&str>, own_parent_pid: u32, os: Os) -> Result<Option<u32>, pm_core::exit::EngineError> {
    let Some(value) = value.filter(|_| os == Os::Windows) else { return Ok(None) };
    let wrong = || pm_core::exit::EngineError::new("콘솔", format!("물려받은 출력 인코딩 값이 틀렸다: {value}"));
    let (pid, codepage) = value.split_once(INHERITED_CODEPAGE_MARK).ok_or_else(wrong)?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(pid) || !digits(codepage) {
        return Err(wrong());
    }
    if pid.parse::<u32>().map_err(|_| wrong())? != own_parent_pid {
        return Ok(None);
    }
    let codepage: u32 = codepage.parse().map_err(|_| wrong())?;
    let accepted = codepage != NO_CONSOLE_CODEPAGE && codepage != UTF8_CODEPAGE && PYTHON_CODEC_CODEPAGES.contains(&codepage);
    if !accepted {
        return Err(wrong());
    }
    Ok(Some(codepage))
}

/// 물려줄 값(`<자기 pid>:cp<N>`).
pub fn inherited_capture_value(own_pid: u32, codepage: u32) -> String {
    format!("{own_pid}{INHERITED_CODEPAGE_MARK}{codepage}")
}

/// 이 프로세스가 받아 가는 쪽 코드페이지를 골랐으면 자식에게 넣을 (이름, 값) 하나.
pub fn inherited_capture_pairs(out: &crate::out::Out) -> Vec<(&'static str, String)> {
    out.capture_codepage().map(|codepage| (INHERITED_CAPTURE_ENV, inherited_capture_value(std::process::id(), codepage))).into_iter().collect()
}

/// `text.encode(cp, errors="pm_translit")` — 통째로 바꿔 보고, 못 바꾼 글자가 있으면 글자마다 바꾸며 못 바꾸는 글자는
/// 대체 표, 표에 없으면 `?`. `exact` 는 못 바꾼 글자가 있으면 None 을 돌려준다.
pub fn encode_translit(text: &str, exact: &dyn Fn(&str) -> io::Result<Option<Vec<u8>>>) -> io::Result<Vec<u8>> {
    if let Some(bytes) = exact(text)? {
        return Ok(bytes);
    }
    let mut encoded = Vec::with_capacity(text.len());
    let mut buffer = [0u8; 4];
    for ch in text.chars() {
        match exact(ch.encode_utf8(&mut buffer))? {
            Some(bytes) => encoded.extend(bytes),
            None => {
                let replacement =
                    TRANSLIT.iter().find(|(from, _)| *from == ch).map_or(UNMAPPED_REPLACEMENT, |(_, to)| *to);
                encoded.extend(replacement.as_bytes());
            }
        }
    }
    Ok(encoded)
}

/// 쓰기 실패가 읽는 쪽이 닫힌 파이프인가. Linux `EPIPE`, Windows `ERROR_NO_DATA`(232) 모두 `BrokenPipe` 로 온다.
pub fn reader_closed(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::BrokenPipe
}

/// PowerShell UTF-8 설정 안내 (`_HINT_TEMPLATE`).
pub fn hint_line(cp: u32) -> String {
    format!(
        "[console] PowerShell 부모 감지 · 콘솔 코드페이지 {cp} — 한글 완전 표시는 프로필에 \
         [Console]::OutputEncoding=[Text.Encoding]::UTF8 (설정 시 이 안내 사라짐)"
    )
}

/// 스트림마다 변환할 코드페이지 — 단말이면 UTF-8(없음), 아니면 받아 가는 쪽 코드페이지.
pub(crate) fn stream_codepages(capture: Option<u32>, stdout_terminal: bool, stderr_terminal: bool) -> [Option<u32>; 2] {
    [capture.filter(|_| !stdout_terminal), capture.filter(|_| !stderr_terminal)]
}

/// 안내 줄을 낼까 — 변환하는 스트림이 있고 `PM_CONSOLE_HINT` 값이 정확히 `0` 이 아닐 때.
pub(crate) fn hint_wanted(codepages: [Option<u32>; 2], hint_setting: Option<&std::ffi::OsStr>) -> Option<u32> {
    let converting = codepages.iter().flatten().next().copied()?;
    (hint_setting != Some(std::ffi::OsStr::new("0"))).then_some(converting)
}

#[cfg(windows)]
pub mod win {
    //! 손으로 적은 kernel32 선언(의존 없음). `windows-sys` 최신 판은 고정 도구(gnu 1.95.0)에서 빌드되지 않는다.
    use std::ffi::c_void;
    use std::io;

    type Handle = *mut c_void;
    const TH32CS_SNAPPROCESS: u32 = 2;
    const WC_NO_BEST_FIT_CHARS: u32 = 0x400;
    const INVALID_HANDLE_VALUE: isize = -1;
    const MAX_PATH: usize = 260;
    /// UTF-16 한 단위가 어느 코드페이지에서도 4바이트를 넘지 않는다. 크기를 묻는 호출을 하지 않는다.
    const BYTES_PER_UTF16_UNIT: usize = 4;
    const BUFFER_SLACK: usize = 4;
    const ERROR_NO_MORE_FILES: i32 = 18;

    #[repr(C)]
    #[allow(non_snake_case)]
    pub(crate) struct ProcessEntry32W {
        dwSize: u32,
        cntUsage: u32,
        th32ProcessID: u32,
        th32DefaultHeapID: usize,
        th32ModuleID: u32,
        cntThreads: u32,
        th32ParentProcessID: u32,
        pcPriClassBase: i32,
        dwFlags: u32,
        szExeFile: [u16; MAX_PATH],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleOutputCP() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn WideCharToMultiByte(
            codepage: u32,
            flags: u32,
            wide: *const u16,
            wide_len: i32,
            out: *mut u8,
            out_len: i32,
            default_char: *const u8,
            used_default: *mut i32,
        ) -> i32;
    }

    /// 콘솔 출력 코드페이지. 콘솔이 없으면 0.
    pub fn output_cp() -> u32 {
        // SAFETY: 인자 없는 조회 함수다.
        unsafe { GetConsoleOutputCP() }
    }

    /// Toolhelp32 프로세스 목록 (번호, 부모 번호, 실행 파일 이름). 실패는 오류로 돌려준다(빈 목록으로 바꾸지 않는다).
    pub fn processes() -> io::Result<Vec<(u32, u32, String)>> {
        // SAFETY: 스냅숏 핸들은 여기서만 쓰고 닫는다. 구조체는 dwSize 를 채운 뒤 넘긴다.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot as isize == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut rows = Vec::new();
            let mut ok = Process32FirstW(snapshot, &mut entry);
            // 목록 끝은 ERROR_NO_MORE_FILES 로 온다. 그 밖의 멈춤은 오류다. 다른 호출 전에 바로 읽는다.
            let stop = loop {
                if ok == 0 {
                    break io::Error::last_os_error();
                }
                let len = entry.szExeFile.iter().position(|&unit| unit == 0).unwrap_or(MAX_PATH);
                rows.push((
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..len]),
                ));
                ok = Process32NextW(snapshot, &mut entry);
            };
            let closed = CloseHandle(snapshot);
            if stop.raw_os_error() != Some(ERROR_NO_MORE_FILES) {
                return Err(stop);
            }
            if closed == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(rows)
        }
    }

    /// `text` 를 코드페이지 `cp` 바이트로. 못 바꾼 글자가 있으면 None, 함수 실패는 오류.
    pub fn encode_exact(cp: u32, text: &str) -> io::Result<Option<Vec<u8>>> {
        if text.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut buffer = vec![0u8; wide.len() * BYTES_PER_UTF16_UNIT + BUFFER_SLACK];
        let mut used_default = 0i32;
        // SAFETY: 두 버퍼 길이를 그대로 넘기고, 결과 길이만큼만 읽는다.
        let written = unsafe {
            WideCharToMultiByte(
                cp,
                WC_NO_BEST_FIT_CHARS,
                wide.as_ptr(),
                wide.len() as i32,
                buffer.as_mut_ptr(),
                buffer.len() as i32,
                std::ptr::null(),
                &mut used_default,
            )
        };
        if written == 0 {
            return Err(io::Error::last_os_error());
        }
        buffer.truncate(written as usize);
        Ok((used_default == 0).then_some(buffer))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PROCESSENTRY32W_SIZE_X64: usize = 568;

        #[test]
        fn windows_calls_answer() {
            assert_eq!(encode_exact(949, "한글·").unwrap(), Some(vec![0xC7, 0xD1, 0xB1, 0xDB, 0xA1, 0xA4]));
            assert_eq!(encode_exact(949, "⚠").unwrap(), None);
            #[cfg(target_pointer_width = "64")]
            assert_eq!(std::mem::size_of::<ProcessEntry32W>(), PROCESSENTRY32W_SIZE_X64);
            let me = std::process::id();
            assert!(processes().unwrap().iter().any(|(pid, _, _)| *pid == me));
            let translit = super::super::encode_translit("한글·⚠—", &|s| encode_exact(949, s)).unwrap();
            assert_eq!(translit, [0xC7, 0xD1, 0xB1, 0xDB, 0xA1, 0xA4, b'!', b'-']);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_console_encoding.py` 의 옮김 시험(설계 라운드 시험 대응표 5·6·7·13·15·16·17·18·23).
    use super::*;

    const ME: u32 = 99;
    const CP949: u32 = 949;

    fn chain(rows: &[(u32, u32, &str)]) -> Vec<(u32, u32, String)> {
        rows.iter().map(|(pid, ppid, exe)| (*pid, *ppid, exe.to_string())).collect()
    }

    fn base() -> Vec<(u32, u32, &'static str)> {
        vec![
            (10, 0, r"C:\Windows\System32\OpenSSH\sshd.exe"),
            (20, 10, r"C:\Windows\System32\cmd.exe"),
            (30, 20, r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
        ]
    }

    /// Python 시험의 사슬 4종에서 마지막 항목(python.exe)만 `pm.exe` 로 바꾼 것.
    fn real_py_launcher_chain() -> Vec<(u32, u32, String)> {
        let mut rows = base();
        rows.extend([(40, 30, r"C:\Windows\py.exe"), (ME, 40, r"C:\pm\pm.exe")]);
        chain(&rows)
    }

    fn direct_chain() -> Vec<(u32, u32, String)> {
        let mut rows = base();
        rows.push((ME, 30, r"C:\pm\pm.exe"));
        chain(&rows)
    }

    fn facade_cmd_chain() -> Vec<(u32, u32, String)> {
        let mut rows = base();
        rows.extend([(35, 30, r"C:\Windows\System32\cmd.exe"), (ME, 35, r"C:\pm\pm.exe")]);
        chain(&rows)
    }

    fn capturing_python_parent_chain() -> Vec<(u32, u32, String)> {
        let mut rows = base();
        rows.extend([
            (40, 30, r"C:\Windows\py.exe"),
            (45, 40, r"C:\Users\u\AppData\Local\Programs\Python\Python312\python.exe"),
            (ME, 45, r"C:\pm\pm.exe"),
        ]);
        chain(&rows)
    }

    /// Python `configure_console_utf8` 의 판정 — (표준 출력 코드페이지, 표준 오류 코드페이지, 안내 줄 수).
    fn configure(
        os: Os,
        table: &[(u32, u32, String)],
        cp: u32,
        stdout_terminal: bool,
        stderr_terminal: bool,
        hint_setting: Option<&str>,
    ) -> (Option<u32>, Option<u32>, usize) {
        let parent = parent_name(table, ME);
        let capture = capture_codepage(os, parent.as_deref(), cp);
        let [stdout_cp, stderr_cp] = stream_codepages(capture, stdout_terminal, stderr_terminal);
        let hint = hint_wanted([stdout_cp, stderr_cp], hint_setting.map(std::ffi::OsStr::new));
        (stdout_cp, stderr_cp, usize::from(hint.is_some()))
    }

    /// ASCII 만 바꾸는 시험용 코드페이지(Python `"…".encode("ascii", errors="pm_translit")`).
    fn ascii_exact(text: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(text.is_ascii().then(|| text.as_bytes().to_vec()))
    }

    #[test]
    fn powershell_process_shape_and_destination_matrix() {
        for (name, table) in [
            ("py 런처", real_py_launcher_chain()),
            ("직접", direct_chain()),
            ("파사드 cmd", facade_cmd_chain()),
        ] {
            assert_eq!(parent_name(&table, ME).as_deref(), Some("powershell.exe"), "{name}");
            assert_eq!(configure(Os::Windows, &table, CP949, false, false, None), (Some(CP949), Some(CP949), 1), "{name}");
            assert_eq!(configure(Os::Windows, &table, CP949, true, true, None), (None, None, 0), "{name}");
        }
    }

    #[test]
    fn stdout_and_stderr_apply_their_own_terminal_decision() {
        let table = real_py_launcher_chain();
        assert_eq!(configure(Os::Windows, &table, CP949, false, true, None), (Some(CP949), None, 1));
        assert_eq!(configure(Os::Windows, &table, CP949, true, false, None), (None, Some(CP949), 1));
    }

    #[test]
    fn capturing_python_parent_is_not_skipped_to_powershell() {
        let table = capturing_python_parent_chain();
        assert_eq!(parent_name(&table, ME).as_deref(), Some("python.exe"));
        assert_eq!(configure(Os::Windows, &table, CP949, false, false, None), (None, None, 0));
    }

    #[test]
    fn unknown_or_utf8_codepage_keeps_utf8() {
        let table = real_py_launcher_chain();
        for cp in [708, UTF8_CODEPAGE, NO_CONSOLE_CODEPAGE] {
            assert_eq!(configure(Os::Windows, &table, cp, false, false, None), (None, None, 0), "{cp}");
        }
        assert_eq!(capture_codepage(Os::Windows, Some("powershell.exe"), 437), Some(437));
        assert_eq!(capture_codepage(Os::Windows, Some("pwsh.exe"), CP949), Some(CP949));
    }

    #[test]
    fn non_powershell_parent_has_no_capture_codepage() {
        for parent in [Some("cmd.exe"), Some("bash.exe"), None] {
            assert_eq!(capture_codepage(Os::Windows, parent, CP949), None, "{parent:?}");
        }
    }

    #[test]
    fn parent_walk_stops_on_loops_depth_missing_and_empty_names() {
        // 이미 지난 번호(고리).
        let looped = chain(&[(ME, 20, "pm.exe"), (20, ME, r"C:\Windows\System32\cmd.exe")]);
        assert_eq!(parent_name(&looped, ME), None);
        // 9단계 이상 cmd.exe 만 이어지면 8단계에서 멈춘다.
        let mut deep: Vec<(u32, u32, String)> = (1..=9).map(|n| (n, n + 1, "cmd.exe".to_string())).collect();
        deep.extend([(10, 11, "powershell.exe".to_string()), (ME, 1, "pm.exe".to_string())]);
        assert_eq!(parent_name(&deep, ME), None);
        // 표에 없는 부모, 빈 이름, 표에 없는 자기 번호.
        assert_eq!(parent_name(&chain(&[(ME, 50, "pm.exe")]), ME), None);
        assert_eq!(parent_name(&chain(&[(ME, 50, "pm.exe"), (50, 1, "")]), ME), None);
        assert_eq!(parent_name(&[], ME), None);
        // 슬래시 경로와 대문자 이름.
        assert_eq!(parent_name(&chain(&[(ME, 50, "pm.exe"), (50, 1, "C:/X/PowerShell.EXE")]), ME).as_deref(), Some("powershell.exe"));
    }

    #[test]
    fn translit_maps_known_symbols_and_falls_back_to_question_mark() {
        assert_eq!(encode_translit("—✓→🙂", &ascii_exact).unwrap(), b"-v->?");
        assert_eq!(encode_translit("–←✗•…“”‘’⚠", &ascii_exact).unwrap(), b"-<-x*...\"\"''!");
        assert_eq!(encode_translit("plain", &ascii_exact).unwrap(), b"plain");
        let failing = |_: &str| -> io::Result<Option<Vec<u8>>> { Err(io::Error::other("변환 함수 실패")) };
        assert!(encode_translit("x", &failing).is_err());
        assert_eq!(TRANSLIT.len(), 13);
    }

    #[test]
    fn non_windows_never_converts() {
        let table = real_py_launcher_chain();
        assert_eq!(configure(Os::Other, &table, CP949, false, false, None), (None, None, 0));
    }

    #[test]
    fn console_hint_can_be_suppressed() {
        let table = real_py_launcher_chain();
        assert_eq!(configure(Os::Windows, &table, CP949, false, false, Some("0")), (Some(CP949), Some(CP949), 0));
        assert_eq!(configure(Os::Windows, &table, CP949, false, false, Some("00")), (Some(CP949), Some(CP949), 1));
    }

    #[test]
    fn reader_closed_is_only_the_closed_pipe() {
        assert!(reader_closed(&io::Error::from(io::ErrorKind::BrokenPipe)));
        for kind in [io::ErrorKind::StorageFull, io::ErrorKind::InvalidInput, io::ErrorKind::Other] {
            assert!(!reader_closed(&io::Error::from(kind)), "{kind:?}");
        }
    }

    #[test]
    fn hint_line_bytes() {
        assert_eq!(
            hint_line(949),
            "[console] PowerShell 부모 감지 · 콘솔 코드페이지 949 — 한글 완전 표시는 프로필에 \
             [Console]::OutputEncoding=[Text.Encoding]::UTF8 (설정 시 이 안내 사라짐)"
        );
    }

    #[test]
    fn python_codec_codepage_list() {
        assert!(!PYTHON_CODEC_CODEPAGES.contains(&UTF8_CODEPAGE));
        assert!(!PYTHON_CODEC_CODEPAGES.contains(&708));
        let mut sorted = PYTHON_CODEC_CODEPAGES;
        sorted.sort_unstable();
        assert_eq!(sorted, PYTHON_CODEC_CODEPAGES);
    }

    /// AT-005·Python `test_console_encoding.py` 물려받기 셋(바꿔 옮김): 바로 위 부모가 넘긴 값만 쓰고(Windows), 다른 부모·Windows 아님·값
    /// 없음은 값을 보지 않는다. 꼴이 틀리거나 받는 코드페이지가 아니면 엔진 오류. 넘길 값은 자기 pid 로 다시 만든다.
    #[test]
    fn inherited_capture_reads_only_the_direct_parent() {
        assert_eq!(inherited_capture(Some("41:cp949"), 41, Os::Windows).unwrap(), Some(949));
        assert_eq!(inherited_capture(Some("41:cp949"), 42, Os::Windows).unwrap(), None);
        assert_eq!(inherited_capture(Some("41:cp949"), 41, Os::Other).unwrap(), None);
        assert_eq!(inherited_capture(Some("broken"), 41, Os::Other).unwrap(), None);
        assert_eq!(inherited_capture(None, 41, Os::Windows).unwrap(), None);
        for bad in ["41", "41:949", "x:cp949", "41:cpx", "41:cp", ":cp949", "41:cp65001", "41:cp0", "41:cp12345"] {
            let error = inherited_capture(Some(bad), 41, Os::Windows).unwrap_err();
            assert_eq!(error.detail, format!("물려받은 출력 인코딩 값이 틀렸다: {bad}"), "{bad}");
        }
        // 다른 부모가 넘긴 값은 코드페이지를 보지 않는다(받지 않는 코드페이지여도 오류가 아니다).
        assert_eq!(inherited_capture(Some("7:cp65001"), 41, Os::Windows).unwrap(), None);
        assert_eq!(inherited_capture_value(77, 949), "77:cp949");
    }
}
