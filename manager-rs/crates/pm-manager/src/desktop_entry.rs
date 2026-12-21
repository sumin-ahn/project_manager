//! Linux 독 아이콘 등록 (Python `desktop_entry.py`) — 프로그램 이름 고정과 `.desktop` 파일·아이콘 파일 두기.
//!
//! GNOME Shell 은 창의 `WM_CLASS` 와 맞는 `.desktop` 파일에서 아이콘을 찾는다. 창 이름은 GTK 를 처음 시작할 때의 프로그램 이름으로
//! 정해지므로 그 이름을 `APP_ID` 로 고정하고 같은 이름의 등록 파일과 아이콘을 사용자 자료 폴더에 둔다(이름은 1.x 와 같은 `pm-manager`
//! 라 1.x 가 둔 등록 파일을 덮어 독 고정이 이어진다, T-1182 U1). 등록 파일의 실행 명령은 이 실행 파일 옆 `pm` 의 `desktop` 이다(판을
//! 맞춘 뒤 띄운다). 쓰는 것은 그 두 파일뿐이고, 내용이 같으면 쓰지 않으며, 같은 폴더의 임시 파일에 쓴 뒤 이름을 바꾼다.

use crate::data_dir::DataDirError;
use crate::icon::ICON_PNG_256;
use crate::window::WINDOW_TITLE;
use pm_infra::fs::{replace_via_temp, FsError};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// 프로그램 이름, 등록 파일 이름, `StartupWMClass`, 아이콘 파일 이름.
pub const APP_ID: &str = "pm-manager";
const ENTRY_DIRECTORY: &str = "applications";
const ICON_DIRECTORY: [&str; 4] = ["icons", "hicolor", "256x256", "apps"];
const FILE_MODE: u32 = 0o644;
const EXEC_QUOTED_SPECIALS: [char; 4] = ['"', '`', '$', '\\'];
const WARNING_HEAD: &str = "[경고] 독 아이콘용 .desktop 파일을 쓰지 못해 독에는 기본 아이콘이 나온다: ";

/// GLib 프로그램 이름을 `APP_ID` 로 — GTK 를 처음 시작하기 전에 부른다.
pub fn set_program_name() {
    gtk::glib::set_prgname(Some(APP_ID));
}

/// 설치한 아이콘 파일의 절대 경로(`Icon=` 에 테마 이름 대신 이 경로를 쓴다).
pub fn icon_path(data_home: &Path) -> PathBuf {
    ICON_DIRECTORY.iter().fold(data_home.to_path_buf(), |path, part| path.join(part)).join(format!("{APP_ID}.png"))
}

fn entry_path(data_home: &Path) -> PathBuf {
    data_home.join(ENTRY_DIRECTORY).join(format!("{APP_ID}.desktop"))
}

/// `Exec` 의 실행 파일 경로 — 큰따옴표로 감싸고 특수 문자 앞에 `\` 를, `%` 는 `%%` 로.
fn quote_exec_program(program: &str) -> String {
    let escaped: String = program
        .chars()
        .flat_map(|char| if EXEC_QUOTED_SPECIALS.contains(&char) { vec!['\\', char] } else { vec![char] })
        .collect();
    format!("\"{}\"", escaped.replace('%', "%%"))
}

/// `.desktop` 문자열 값 규칙 — `\` 는 두 번, 줄바꿈·탭·CR 은 기호로.
fn escape_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t").replace('\r', "\\r")
}

/// 등록 파일 실행 명령의 하위 명령(`pm desktop`).
const EXEC_COMMAND: &str = "desktop";

/// 등록 파일 본문 8줄 — 실행 명령은 `"<pm>" desktop`.
pub fn entry_text(pm: &str, name: &str, icon: &str) -> String {
    let lines = [
        "[Desktop Entry]".to_string(),
        "Type=Application".to_string(),
        format!("Name={}", escape_value(name)),
        format!("Exec={} {EXEC_COMMAND}", escape_value(&quote_exec_program(pm))),
        format!("Icon={}", escape_value(icon)),
        format!("StartupWMClass={APP_ID}"),
        "Terminal=false".to_string(),
        "Categories=Development;".to_string(),
    ];
    lines.join("\n") + "\n"
}

fn utf8_path(path: &Path) -> Result<&str, FsError> {
    path.to_str().ok_or_else(|| {
        FsError::io(std::io::Error::new(std::io::ErrorKind::InvalidData, "경로가 UTF-8 이 아니다"), path)
    })
}

/// 내용이 다를 때만 같은 폴더의 임시 파일에 쓴 뒤 바꿔 넣는다. 썼으면 참. 실패하면 임시 파일이 남지 않는다.
fn write_if_changed(path: &Path, content: &[u8]) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            if std::fs::read(path).map_err(|error| FsError::io(error, path))? == content {
                return Ok(false);
            }
        }
        Ok(_) => {}
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
        Err(error) => return Err(FsError::io(error, path)),
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    replace_via_temp(path, &temporary, content, FILE_MODE)?;
    // 새 파일 권한은 umask 에 깎이므로 Python 판(`os.chmod`)과 같게 한 번 더 건다.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(FILE_MODE)).map_err(|error| FsError::io(error, path))?;
    Ok(true)
}

/// 등록 파일과 아이콘 파일을 둔다(실행 명령은 `pm` 의 `desktop`). 쓴 경로를 [등록 파일, 아이콘 파일] 차례로 돌려준다(같은 내용이면
/// 빠진다).
pub fn register(icon_png: &[u8], name: &str, data_home: &Path, pm: &Path) -> Result<Vec<PathBuf>, FsError> {
    let icon = icon_path(data_home);
    let text = entry_text(utf8_path(pm)?, name, utf8_path(&icon)?);
    let targets = [(entry_path(data_home), text.into_bytes()), (icon, icon_png.to_vec())];
    let mut written = Vec::new();
    for (path, content) in targets {
        if write_if_changed(&path, &content)? {
            written.push(path);
        }
    }
    Ok(written)
}

/// 창 실행의 등록 — 이 실행 파일 옆 `pm` 으로 등록한다. 실패(자료 폴더, 실행 파일 자리, 옆 `pm` 없음, 쓰기)는 경고 한 줄을 돌려주고
/// 등록하지 않으며 창은 연다(K3 명시 예외).
pub fn register_for_window(data_home: Result<PathBuf, DataDirError>) -> Option<String> {
    let outcome = data_home.map_err(|error| error.to_string()).and_then(|home| {
        let executable = std::env::current_exe().map_err(|error| FsError::Io { error, path: None, path2: None }.to_string())?;
        register_beside(&home, &executable)
    });
    outcome.err().map(|reason| format!("{WARNING_HEAD}{reason}"))
}

/// `executable` 옆 `pm` 으로 등록한다. 그 자리가 파일이 아니면 쓰지 않고 까닭 글.
fn register_beside(home: &Path, executable: &Path) -> Result<Vec<PathBuf>, String> {
    let pm = pm_manager_backend::pm_beside(executable);
    if !pm.is_file() {
        return Err(format!("{} 가 없다", pm.display()));
    }
    register(ICON_PNG_256, WINDOW_TITLE, home, &pm).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SCRATCH_COUNT: AtomicUsize = AtomicUsize::new(0);

    /// 시험마다 새 임시 폴더. 끝나면(실패 길 포함) 지운다.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            let number = SCRATCH_COUNT.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!("pm-manager-desktop-entry-{}-{number}", std::process::id()));
            std::fs::create_dir_all(&path).expect("임시 폴더");
            Scratch(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _cleanup_is_best_effort = std::fs::remove_dir_all(&self.0);
        }
    }

    const EXECUTABLE: &str = "/opt/My Apps/pm";

    /// 본문 8줄 — 옆 `pm` 을 큰따옴표로 감싸 `desktop` 으로 부르고 `Path=` 가 없다
    /// (Python `test_the_entry_text_runs_the_manager_module_from_its_tree` 바꿔 옮김).
    #[test]
    fn the_entry_text_runs_pm_desktop() {
        let text = entry_text(EXECUTABLE, "Project Manager", "/d/icons/hicolor/256x256/apps/pm-manager.png");
        assert_eq!(
            text,
            "[Desktop Entry]\nType=Application\nName=Project Manager\nExec=\"/opt/My Apps/pm\" desktop\n\
             Icon=/d/icons/hicolor/256x256/apps/pm-manager.png\nStartupWMClass=pm-manager\nTerminal=false\n\
             Categories=Development;\n"
        );
        assert_eq!(icon_path(Path::new("/d")), PathBuf::from("/d/icons/hicolor/256x256/apps/pm-manager.png"));
    }

    /// GLib 가 등록 파일에서 읽은 실행 명령이 `pm` 경로와 `desktop` 둘이다(Python `test_gio_reads_back_the_command_from_the_entry` 바꿔
    /// 옮김: gio 0.22 에 `DesktopAppInfo` 가 없어 GLib 의 KeyFile 과 셸 인자 풀기로 읽는다).
    #[test]
    fn glib_reads_back_the_command_from_the_entry() {
        let programs = ["/opt/My Apps/pm", "/opt/a \"q\" $HOME `tick` back\\slash/pm", "/opt/50%done/pm"];
        for program in programs {
            let keyfile = gtk::glib::KeyFile::new();
            keyfile.load_from_data(&entry_text(program, "Project Manager", "/d/pm-manager.png"), gtk::glib::KeyFileFlags::NONE)
                .expect("등록 파일 읽기");
            let exec = keyfile.string("Desktop Entry", "Exec").expect("Exec").replace("%%", "%");
            let argv = gtk::glib::shell_parse_argv(exec.as_str()).expect("셸 인자 풀기");
            assert_eq!(argv.iter().map(|part| part.to_str().expect("UTF-8")).collect::<Vec<_>>(), [program, "desktop"], "{exec}");
            assert_eq!(keyfile.string("Desktop Entry", "Icon").expect("Icon"), "/d/pm-manager.png");
            assert_eq!(keyfile.string("Desktop Entry", "StartupWMClass").expect("창 이름"), "pm-manager");
        }
    }

    /// 실행 파일 경로의 `%` 는 `Exec` 줄에 `%%` 로 적힌다(런처가 짝 없는 `%d` 같은 글을 필드 코드로 읽지 않게).
    #[test]
    fn a_percent_in_the_executable_path_is_doubled_in_exec() {
        let text = entry_text("/opt/50%done/pm", "Project Manager", "/d/pm-manager.png");
        assert!(text.lines().any(|line| line == "Exec=\"/opt/50%%done/pm\" desktop"), "{text}");
    }

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).expect("파일")
    }

    fn modified(path: &Path) -> std::time::SystemTime {
        std::fs::metadata(path).expect("정보").modified().expect("시각")
    }

    /// 첫 실행은 둘 다 쓰고, 같은 내용이면 다시 쓰지 않고, 바뀐 것만 다시 쓴다
    /// (Python `test_register_writes_once_and_rewrites_only_on_change`).
    #[test]
    fn register_writes_once_and_rewrites_only_on_change() {
        let temp = Scratch::new();
        let home = temp.path().join("data");
        let executable = Path::new(EXECUTABLE);
        let written = register(b"png-1", "Project Manager", &home, executable).expect("등록");
        let entry = home.join("applications").join("pm-manager.desktop");
        let icon = icon_path(&home);
        assert_eq!(written, [entry.clone(), icon.clone()]);
        assert_eq!(read(&icon), b"png-1");
        assert!(String::from_utf8(read(&entry)).expect("UTF-8").contains("Exec=\"/opt/My Apps/pm\" desktop\n"));
        assert_eq!(std::fs::metadata(&entry).expect("정보").permissions().mode() & 0o777, 0o644);
        assert_eq!(std::fs::metadata(&icon).expect("정보").permissions().mode() & 0o777, 0o644);
        let before = modified(&entry);
        assert_eq!(register(b"png-1", "Project Manager", &home, executable).expect("다시 등록"), Vec::<PathBuf>::new());
        assert_eq!(modified(&entry), before);
        assert_eq!(register(b"png-2", "Project Manager", &home, executable).expect("아이콘만"), [icon.clone()]);
        assert_eq!(read(&icon), b"png-2");
        let names: Vec<_> = std::fs::read_dir(home.join("applications")).expect("폴더").map(|entry| entry.expect("항목").file_name()).collect();
        assert_eq!(names, ["pm-manager.desktop"]);
    }

    /// 이름 바꾸기가 실패하면(대상 자리에 비지 않은 폴더) 오류이고 임시 파일이 남지 않는다
    /// (Python `test_a_failed_replace_leaves_no_temporary_file`).
    #[test]
    fn a_failed_replace_leaves_no_temporary_file() {
        let temp = Scratch::new();
        let home = temp.path().join("data");
        let entry = home.join("applications").join("pm-manager.desktop");
        std::fs::create_dir_all(entry.join("occupied")).expect("막는 폴더");
        let error = register(b"png", "Project Manager", &home, Path::new(EXECUTABLE)).expect_err("이름 바꾸기 실패");
        assert!(error.to_string().contains("pm-manager.desktop"), "{error}");
        let names: Vec<_> = std::fs::read_dir(home.join("applications")).expect("폴더").map(|entry| entry.expect("항목").file_name()).collect();
        assert_eq!(names, ["pm-manager.desktop"]);
        assert!(!icon_path(&home).exists(), "앞 파일이 실패하면 뒤 파일을 쓰지 않는다");
    }

    /// 창 실행의 등록 실패는 경고 한 줄이고 그 경로가 들어 있다(Python `test_a_registration_failure_warns_and_still_opens_the_window`,
    /// K3). 자료 폴더를 정하지 못한 것도 같은 경고다. 성공이면 경고가 없다(Python `test_the_window_run_registers_on_linux_only` 의
    /// Linux 몫).
    #[test]
    fn a_registration_failure_is_one_warning_line_with_the_path() {
        let temp = Scratch::new();
        let bin = temp.path().join("bin");
        std::fs::create_dir_all(&bin).expect("폴더");
        let desktop = bin.join("pm-desktop");
        let pm = pm_manager_backend::pm_beside(&desktop);
        std::fs::write(&pm, b"pm").expect("옆 pm");
        let blocked = temp.path().join("data");
        std::fs::write(&blocked, b"not a folder").expect("막는 파일");
        let reason = register_beside(&blocked, &desktop).expect_err("막힘");
        assert!(reason.contains(&blocked.join("applications").display().to_string()), "{reason}");
        let no_home = register_for_window(Err(DataDirError::NoHome("까닭".to_string()))).expect("경고");
        assert!(no_home.starts_with("[경고] 독 아이콘용 .desktop 파일을 쓰지 못해 독에는 기본 아이콘이 나온다: "), "{no_home}");
        assert!(no_home.ends_with("홈 폴더를 정하지 못해 웹뷰 자료 폴더를 정하지 못했다: 까닭"), "{no_home}");
        assert_eq!(no_home.lines().count(), 1);
        std::fs::remove_file(&pm).expect("옆 pm 지우기");
        let home = temp.path().join("ok");
        assert_eq!(register_beside(&home, &desktop), Err(format!("{} 가 없다", pm.display())));
        assert!(!home.exists(), "옆 pm 이 없으면 등록하지 않는다");
        std::fs::write(&pm, b"pm").expect("옆 pm");
        assert_eq!(register_beside(&home, &desktop).expect("등록").len(), 2);
        assert_eq!(read(&icon_path(&home)), ICON_PNG_256);
        let text = String::from_utf8(read(&home.join("applications").join("pm-manager.desktop"))).expect("UTF-8");
        assert!(text.contains(&format!("Exec={} desktop\n", escape_value(&quote_exec_program(pm.to_str().expect("UTF-8"))))), "{text}");
    }
}
