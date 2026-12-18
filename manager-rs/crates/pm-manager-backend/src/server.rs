//! 서버 시작·멈춤과 선택지 (Python `ManagerServer`). 듣는 주소는 127.0.0.1 하나이고 바꾸는 인자·설정·환경 변수가 없다. 연결마다
//! 스레드 하나라 폴더 대화가 열린 동안에도 다른 호출과 알림 스트림이 막히지 않는다. 주소 줄은 실행 파일이 찍는다.

use crate::assets::Assets;
use crate::calls::Backend;
use crate::http::{handle, log_line, HttpLimits, Shared, HTTP_LIMITS};
use pm_infra::env::Env;
use std::fmt;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use pm_core::engine_pin::binary_name;
use pm_core::manager_launch_rules::MANAGER_READY_PREFIX;
use pm_core::platform::Os;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const HOST: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// 연결 받기가 실패했을 때 다시 받기 전 쉬는 시간(파일 핸들이 모자란 동안 같은 실패를 쉬지 않고 되풀이하지 않는다).
const ACCEPT_RETRY: Duration = Duration::from_millis(50);

/// 홈의 pm 부르기의 시간 상한 — 읽기와 설정 호출(`status`, `conf_keys`, `conf_save`, `delegate_models`, `adapter_accept`,
/// `upstream_set` 등), `run`, 갱신 두 호출, 새 프로젝트의 단계 하나.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub read: Duration,
    pub run: Duration,
    pub update: Duration,
    pub apply: Duration,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        read: Duration::from_secs(60),
        run: Duration::from_secs(600),
        update: Duration::from_secs(900),
        apply: Duration::from_secs(300),
    };
}

/// 관리자 실행 파일과 같은 폴더의 pm(`pm`, Windows `pm.exe`) — 새 프로젝트를 만드는 실행 파일이다.
pub fn pm_beside(manager_exe: &Path) -> PathBuf {
    let folder = manager_exe.parent().unwrap_or(Path::new(""));
    folder.join(binary_name(Os::CURRENT))
}

/// 창의 OS 폴더 고르기. 요청 스레드가 부른다. `Ok(None)` 은 취소다.
pub trait FolderPicker: Send + Sync {
    fn pick(&self) -> Result<Option<PathBuf>, String>;
}

/// 답한 `/api` 호출 하나를 지켜보는 쪽(창 확인 실행). 응답을 다 쓴 뒤 같은 요청 스레드에서 한 번 부른다. `client` 는 손님 표시 머리의
/// 첫 값이다.
pub trait CallObserver: Send + Sync {
    fn answered(&self, name: &str, client: Option<&str>, reply: &serde_json::Value);
}

pub struct ServerOptions {
    /// 0 이면 OS 가 고른 빈 자리.
    pub port: u16,
    /// `--registry` 값 그대로. 없으면 사용자 설정 폴더.
    pub registry: Option<PathBuf>,
    pub assets: Assets,
    /// 없으면 창 손님의 폴더 고르기도 거절한다.
    pub folder_picker: Option<Arc<dyn FolderPicker>>,
    /// 홈의 pm 이 받는 환경 전체(실행은 `Env::capture()`).
    pub env: Env,
    /// 실행은 `Limits::DEFAULT`.
    pub limits: Limits,
    /// 창 확인 실행만 준다.
    pub observer: Option<Arc<dyn CallObserver>>,
    /// 새 프로젝트를 만드는 pm(실행은 `pm_beside(관리자 실행 파일)`).
    pub new_home_pm: PathBuf,
}

#[derive(Debug)]
pub struct StartError {
    port: u16,
    error: std::io::Error,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "관리자 서버를 {HOST}:{} 에 열지 못했다 ({})", self.port, self.error)
    }
}

impl std::error::Error for StartError {}

pub struct Server {
    shared: Arc<Shared>,
    stopping: Arc<AtomicBool>,
    accept: JoinHandle<()>,
}

impl Server {
    /// 127.0.0.1 의 그 포트에 묶고 받기를 백그라운드에서 시작한다.
    pub fn start(options: ServerOptions) -> Result<Server, StartError> {
        start_with(options, HTTP_LIMITS)
    }

    pub fn port(&self) -> u16 {
        self.shared.port
    }

    pub fn url(&self) -> String {
        format!("http://{HOST}:{}", self.shared.port)
    }

    /// `관리자 주소: http://127.0.0.1:<포트>` — 실행 파일이 표준 출력에 한 번 쓴다.
    pub fn address_line(&self) -> String {
        format!("{MANAGER_READY_PREFIX}{}", self.url())
    }

    /// 열린 알림 스트림 수.
    pub fn listeners(&self) -> usize {
        self.shared.backend.events.listeners()
    }

    /// 받기를 멈추고 열린 알림 스트림을 끝낸다. 도는 호출은 기다리지 않는다.
    pub fn stop(self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.shared.backend.events.close();
        match TcpStream::connect((HOST, self.shared.port)) {
            Ok(_wake) => {
                if self.accept.join().is_err() {
                    log_line("연결 받기 스레드가 비정상으로 끝났다");
                }
            }
            Err(error) => log_line(&format!("연결 받기를 깨우지 못해 받기 스레드를 기다리지 않는다 ({error})")),
        }
    }
}

/// 요청 시간·머리 상한을 정해 시작한다(시험이 상한을 줄인다).
pub(crate) fn start_with(options: ServerOptions, limits: HttpLimits) -> Result<Server, StartError> {
    // 올바르지 않은 실행 파일(홈의 깨진 pm 등)을 띄우면 오류 창 없이 바로 띄우기 실패로 돌아오게 한다(같은 프로세스 시험도 이 길을 지난다).
    #[cfg(windows)]
    pm_infra::windows_system::fail_fast_error_mode();
    let listener =
        TcpListener::bind((HOST, options.port)).map_err(|error| StartError { port: options.port, error })?;
    let port = listener.local_addr().map_err(|error| StartError { port: options.port, error })?.port();
    let backend = Backend::new(options.registry, options.env, options.limits, options.folder_picker, options.new_home_pm);
    let shared = Arc::new(Shared { backend, assets: options.assets, port, limits, observer: options.observer });
    let stopping = Arc::new(AtomicBool::new(false));
    let accept = {
        let (shared, stopping) = (Arc::clone(&shared), Arc::clone(&stopping));
        std::thread::Builder::new()
            .name("manager-accept".to_string())
            .spawn(move || accept_loop(&listener, &shared, &stopping))
            .map_err(|error| StartError { port, error })?
    };
    Ok(Server { shared, stopping, accept })
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>, stopping: &AtomicBool) {
    for stream in listener.incoming() {
        if stopping.load(Ordering::SeqCst) {
            return;
        }
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                log_line(&format!("연결을 받지 못했다 ({error})"));
                std::thread::sleep(ACCEPT_RETRY);
                continue;
            }
        };
        let shared = Arc::clone(shared);
        let spawned = std::thread::Builder::new().name("manager-request".to_string()).spawn(move || handle(&shared, stream));
        if let Err(error) = spawned {
            log_line(&format!("요청 스레드를 만들지 못해 연결을 닫았다 ({error})"));
        }
    }
}
