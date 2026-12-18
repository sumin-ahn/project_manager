//! 창 이름 확인 (Python `test_the_window_name_is_fixed_before_gtk_starts` 바꿔 옮김). 시험 틀 없이 돈다: 부모가 자기를 화면 없는 격리
//! 환경(빈 런타임 폴더, 화면·D-Bus 변수 없음)으로 다시 띄우고, 자식은 `renderer::prepare_linux_display()`(GTK 시작은 실패한다) 뒤의
//! GLib 프로그램 이름과 GDK 프로그램 갈래 이름을 찍는다. 시험 실행 파일 이름이 `program_name-<해시>` 라 이름을 GTK 시작 뒤에 정하거나
//! 정하지 않으면 다른 값이 나온다. 통과하면 `창 이름 확인: pm-manager Pm-manager` 와 0.

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CStr;
    use std::path::PathBuf;
    use std::process::Command;

    const CHILD_MARK: &str = "--program-name-child";
    const EXPECTED: &str = "pm-manager Pm-manager";
    const RUNTIME_MODE: u32 = 0o700;

    fn child() -> i32 {
        let started = pm_manager::renderer::prepare_linux_display().is_ok();
        let name = gtk::glib::prgname().map(|name| name.to_string()).unwrap_or_default();
        // SAFETY: GDK 가 가진 정적 글을 읽기만 한다(없으면 null).
        let class = unsafe {
            let raw = gtk::gdk::ffi::gdk_get_program_class();
            if raw.is_null() { String::new() } else { CStr::from_ptr(raw).to_string_lossy().into_owned() }
        };
        println!("{started} {name} {class}");
        0
    }

    fn parent() -> i32 {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("pm-manager-program-name-{}", std::process::id()));
        let runtime = root.join("runtime");
        let prepared = std::fs::create_dir_all(&runtime)
            .and_then(|()| std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(RUNTIME_MODE)));
        let output = prepared.and_then(|()| {
            let folder = |name: &str| -> PathBuf { root.join(name) };
            Command::new(std::env::current_exe()?)
                .arg(CHILD_MARK)
                .env_clear()
                .env("HOME", folder("home"))
                .env("XDG_CONFIG_HOME", folder("config"))
                .env("XDG_CACHE_HOME", folder("cache"))
                .env("XDG_DATA_HOME", folder("data"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("LANG", "C.UTF-8")
                .output()
        });
        let _cleanup_is_best_effort = std::fs::remove_dir_all(&root);
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                println!("창 이름 확인 실패: 자식을 띄우지 못했다 ({error})");
                return 1;
            }
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end();
        match line.strip_prefix("false ") {
            Some(names) if output.status.success() && names == EXPECTED => {
                println!("창 이름 확인: {names}");
                0
            }
            _ => {
                println!("창 이름 확인 실패: 기대 'false {EXPECTED}', 받은 '{line}' ({})", output.status);
                println!("{}", String::from_utf8_lossy(&output.stderr));
                1
            }
        }
    }

    pub fn main() -> i32 {
        if std::env::args().nth(1).as_deref() == Some(CHILD_MARK) {
            child()
        } else {
            parent()
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    std::process::exit(linux::main());
    #[cfg(not(target_os = "linux"))]
    println!("창 이름 확인: Linux 전용");
}
