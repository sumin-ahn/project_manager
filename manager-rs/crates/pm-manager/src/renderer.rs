//! 창을 열 수 있는지 (Python `deps.py` 의 화면 판정과 글, WebView2 안내 글). Linux 는 프로그램 이름을 정한 뒤 `gtk::init()` 으로
//! 화면을 열 수 있는지만 본다(원인은 관측하지 않으므로 글에 적지 않는다). Windows 는 WebView2 런타임 판 조회가 실패하면 그 오류
//! 글을 실은 설치 안내다. 두 판정 모두 포트를 묶기 전이고, 실패하면 주소 줄·파일·창이 없다.

/// Windows WebView2 런타임이 없을 때의 종료 코드.
pub const MISSING_RENDERER_RC: i32 = 3;
/// Linux 에서 창을 붙일 화면을 열지 못했을 때의 종료 코드(설치 문제가 아니다).
pub const NO_DISPLAY_RC: i32 = 1;

const NO_DISPLAY_LINES: [&str; 2] = [
    "[중단] 창을 붙일 화면을 열지 못했다 (GTK 가 화면 연결에 실패했다).",
    "  X 서버가 있는 세션에서 실행하거나, 확인만 할 때는 `xvfb-run -a` 아래에서 돌려라.",
];

const WINDOWS_INSTALL_LINES: [&str; 2] = [
    "  다운로드: https://developer.microsoft.com/microsoft-edge/webview2/ (Evergreen 런타임)",
    "  또는:     winget install --id Microsoft.EdgeWebView2Runtime",
];

pub fn no_display_lines() -> [&'static str; 2] {
    NO_DISPLAY_LINES
}

/// WebView2 안내 세 줄 — 첫 줄에 판 조회 오류 글.
pub fn missing_webview2_lines(error: &str) -> [String; 3] {
    [
        format!("[중단] 창을 열 WebView2 런타임이 없다 ({error}). 아래 중 하나로 설치하라:"),
        WINDOWS_INSTALL_LINES[0].to_string(),
        WINDOWS_INSTALL_LINES[1].to_string(),
    ]
}

/// 프로그램 이름을 정한 뒤 GTK 를 시작한다. 화면을 열지 못하면 `Err`. 이름은 GTK 시작 전에 정해야 창 이름이 그 값이 된다.
#[cfg(target_os = "linux")]
pub fn prepare_linux_display() -> Result<(), ()> {
    crate::desktop_entry::set_program_name();
    gtk::init().map_err(|_not_initialized| ())
}

/// WebView2 런타임 판(`GetAvailableCoreWebView2BrowserVersionString`). 오류면 그 글.
#[cfg(windows)]
pub fn webview2_version() -> Result<String, String> {
    wry::webview_version().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 화면 없음 두 줄과 1, WebView2 세 줄(오류 글 자리, 내려받기 주소, winget)과 3
    /// (Python `test_a_missing_webview2_runtime_prints_the_download_line_and_stops`).
    #[test]
    fn the_renderer_sentences_and_their_exit_codes() {
        assert_eq!(NO_DISPLAY_RC, 1);
        assert_eq!(MISSING_RENDERER_RC, 3);
        assert_eq!(
            no_display_lines(),
            [
                "[중단] 창을 붙일 화면을 열지 못했다 (GTK 가 화면 연결에 실패했다).",
                "  X 서버가 있는 세션에서 실행하거나, 확인만 할 때는 `xvfb-run -a` 아래에서 돌려라.",
            ]
        );
        let lines = missing_webview2_lines("판 조회 실패: 0x80070002");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "[중단] 창을 열 WebView2 런타임이 없다 (판 조회 실패: 0x80070002). 아래 중 하나로 설치하라:");
        assert!(lines[1].contains("https://developer.microsoft.com/microsoft-edge/webview2/"), "{}", lines[1]);
        assert!(lines[2].contains("winget install --id Microsoft.EdgeWebView2Runtime"), "{}", lines[2]);
    }
}
