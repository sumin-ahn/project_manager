//! `pm log`·`pm adr`·`pm domain`·`pm board verified-at-repin` 명령 시험의 공통 틀(R5-02).
//!
//! 시험 홈은 `<임시>/proj` 에 `.project_manager/install.json`·`wiki/log/current.md` 를 둔다. 출력·파일 바이트를 보는 시험은 프로세스 안
//! `pm_cli::main_with` 에 고정 시계를 넣어 돌리고(언제나 `--home <임시 홈>`), 시간대 시험만 실행 파일을 `TZ` 를 바꿔 띄운다. git 은
//! 작업 폴더 안 설정만 읽는다(`common::engine_env`). 경로 글은 마디마다 `join` 해 만든다(Windows 구분자).
#![allow(dead_code)]

use crate::common::{engine_env, hermetic, git, Run, Tmp};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 측정 시각 2026-12-10T20:00:00Z(서울 2026-12-11 05:00, UTC+14 2026-12-11 10:00, UTC−11 2026-12-10 09:00).
pub const MEASURED_AT: UtcInstant = UtcInstant { secs: 1_796_932_800, micros: 0 };
pub const SEOUL: i32 = 9 * 3600;
pub const KIRITIMATI: i32 = 14 * 3600;
pub const PAGO_PAGO: i32 = -11 * 3600;
/// 측정 홈의 log 머리(출하 템플릿 꼴).
pub const LOG_HEADER: &str = "# Project Log\n\n> 프로젝트 운영 작업의 시간순 기록.\n\n";

/// 고정 시계.
pub struct Fixed {
    pub at: UtcInstant,
    pub offset: i32,
}

impl Clock for Fixed {
    fn now(&self) -> UtcInstant {
        self.at
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, pm_core::exit::EngineError> {
        Ok(self.offset)
    }
}

pub const CLOCK: Fixed = Fixed { at: MEASURED_AT, offset: SEOUL };

/// 여러 곳에서 같은 버퍼에 쓰는 출력.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn real_git(real: RealGit<'_>) -> Box<dyn GitRunner + '_> {
    Box::new(real)
}

/// 시험 PM 홈.
pub struct LHome {
    pub tmp: Tmp,
    pub root: PathBuf,
}

impl LHome {
    /// 홈 표지·log(`LOG_HEADER` 만)·`.local` 을 둔 홈.
    pub fn new(tag: &str) -> LHome {
        let tmp = Tmp::new(tag);
        let root = tmp.0.join("proj");
        let home = LHome { tmp, root };
        home.write(".project_manager/install.json", "{}");
        crate::common::write_engine_pin(&home.root);
        home.write(".project_manager/wiki/log/current.md", LOG_HEADER);
        std::fs::create_dir_all(home.path(".project_manager/.local")).unwrap();
        home.write(".project_manager/.gitignore", ".local/\nlocal.conf\nwiki/board.md\n");
        home.git_init();
        home
    }

    /// 홈 아래 `relative`(`/` 로 나눈 상대 경로) — 마디마다 붙인다.
    pub fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    pub fn write_bytes(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
    }

    pub fn exists(&self, relative: &str) -> bool {
        self.path(relative).exists()
    }

    pub fn log(&self) -> String {
        self.read(".project_manager/wiki/log/current.md")
    }

    pub fn set_log(&self, text: &str) {
        self.write(".project_manager/wiki/log/current.md", text);
    }

    /// 홈 아래 모든 파일(상대 `/` 경로)과 바이트 — 쓰기 0 단언용.
    pub fn tree(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            let mut entries: Vec<_> = entries.map(|entry| entry.unwrap()).collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == ".git" {
                    continue;
                }
                let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    walk(&entry.path(), &rel, out);
                } else if kind.is_file() {
                    out.push((rel, std::fs::read(entry.path()).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, "", &mut out);
        out
    }

    /// `.local`(잠금 파일이 생긴다) 밖의 모든 파일.
    pub fn documents(&self) -> Vec<(String, Vec<u8>)> {
        self.tree().into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local/")).collect()
    }

    /// 홈 뿌리를 git 저장소로(커밋 하나).
    pub fn git_init(&self) -> String {
        git(&self.tmp, &self.root, &["init", "-q"]);
        git(&self.tmp, &self.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        self.commit("init")
    }

    pub fn commit(&self, message: &str) -> String {
        git(&self.tmp, &self.root, &["add", "-A"]);
        git(&self.tmp, &self.root, &["commit", "-q", "--allow-empty", "-m", message]);
        git(&self.tmp, &self.root, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// 원격 `<임시>/remote.git` 을 달고 지금 커밋을 올린다.
    pub fn with_remote(&self) {
        let bare = self.tmp.0.join("remote.git");
        let bare = bare.to_str().unwrap();
        git(&self.tmp, &self.tmp.0, &["init", "-q", "--bare", bare]);
        git(&self.tmp, &self.tmp.0, &["--git-dir", bare, "symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&self.tmp, &self.root, &["remote", "add", "origin", bare]);
        git(&self.tmp, &self.root, &["push", "-q", "-u", "origin", "main"]);
    }

    /// 원격 main 의 파일 글.
    pub fn on_remote(&self, relative: &str) -> String {
        git(&self.tmp, &self.tmp.0.join("remote.git"), &["show", &format!("main:{relative}")])
    }

    /// 다른 PC 의 clone 이 파일 하나를 써서 올린다.
    pub fn other_clone_writes(&self, relative: &str, text: &str) {
        let other = self.tmp.0.join("other");
        if !other.exists() {
            git(&self.tmp, &self.tmp.0, &["clone", "-q", self.tmp.0.join("remote.git").to_str().unwrap(), other.to_str().unwrap()]);
        }
        std::fs::write(other.join(relative), text).unwrap();
        git(&self.tmp, &other, &["add", "-A"]);
        git(&self.tmp, &other, &["commit", "-q", "-m", "other"]);
        git(&self.tmp, &other, &["push", "-q"]);
    }

    pub fn env(&self, extra: &[(&str, &str)]) -> Env {
        // 표는 앞의 같은 이름이 이긴다 — 더한 값을 먼저 둔다.
        let mut pairs: Vec<(String, OsString)> = extra.iter().map(|(k, v)| (k.to_string(), OsString::from(v))).collect();
        pairs.extend(engine_env(&self.tmp).iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_os_string())));
        Env::from_pairs(pairs)
    }

    /// 프로세스 안 `pm --home <홈> <args…>`(고정 시계, 홈 뿌리 cwd).
    pub fn run(&self, args: &[&str]) -> Run {
        self.run_with(&self.root, args, &CLOCK)
    }

    /// 시계와 cwd 를 고른 실행.
    pub fn run_with(&self, cwd: &Path, args: &[&str], clock: &dyn Clock) -> Run {
        self.run_full(cwd, args, clock, &[])
    }

    /// 환경 값을 더하거나 바꾼 실행(같은 이름은 뒤 값이 이긴다).
    pub fn run_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Run {
        self.run_full(&self.root, args, &CLOCK, extra)
    }

    fn run_full(&self, cwd: &Path, args: &[&str], clock: &dyn Clock, extra: &[(&str, &str)]) -> Run {
        let (stdout, stderr) = (Shared::default(), Shared::default());
        let sink = |shared: &Shared| Sink { writer: Box::new(shared.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&stdout), sink(&stderr));
        let mut argv: Vec<OsString> = vec!["pm".into(), "--home".into(), self.root.as_os_str().to_os_string()];
        argv.extend(args.iter().map(OsString::from));
        let env = self.env(extra);
        let code = pm_cli::main_with(argv, cwd, &env, &out, pm_cli::Input::closed(), clock, &real_git);
        out.flush();
        // `ExitCode` 는 값을 내주지 않는다 — 디버그 글의 숫자만 읽는다.
        let code = format!("{code:?}").chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
        Run { code, out: stdout.text(), err: stderr.text() }
    }

    /// 실행 파일 `pm --home <홈> <args…>` 를 환경 값을 더해 띄운다(표준 입력 `stdin`).
    pub fn run_bin(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&[u8]>) -> Run {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(&self.root).args(args).current_dir(&self.root);
        for (key, value) in env {
            cmd.env(key, value);
        }
        let output = match stdin {
            None => cmd.output().unwrap(),
            Some(bytes) => {
                cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
                let mut child = cmd.spawn().unwrap();
                // 읽지 않고 끝나는 명령이면 관이 먼저 닫힌다.
                let _ = child.stdin.take().unwrap().write_all(bytes);
                child.wait_with_output().unwrap()
            }
        };
        Run {
            code: output.status.code().expect("종료 코드"),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// 종료 코드 0 이어야 하는 실행.
    pub fn ok(&self, args: &[&str]) -> Run {
        let run = self.run(args);
        assert_eq!(run.code, 0, "pm {args:?}\n{}{}", run.out, run.err);
        run
    }
}

/// 지금 UTC 에 `hours` 시간을 더한 날짜(실행 파일 시간대 시험 — 앞뒤로 재어 자정 경계를 견딘다).
pub fn today_shifted(hours: i64) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + hours * 3600;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// clap 해석 오류 꼴(종료 코드 2, `error: …` 와 `--help` 안내).
pub fn assert_usage_error(run: &Run) {
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.err.starts_with("error: ") && run.err.contains("For more information, try '--help'."), "{run:?}");
}
