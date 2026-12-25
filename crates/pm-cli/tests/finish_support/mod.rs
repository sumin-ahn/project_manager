//! 종결 시험의 도구. 고정한 시계, 받아 두는 출력, 정한 호출에만 합성 실패를 답하는 git.
#![allow(dead_code)]

use pm_core::exit::EngineError;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use pm_infra::out::{Encoding, Sink};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// 2026-12-10T00:00:00Z.
pub const NOW_SECS: i64 = 1_796_860_800;

/// 고정 순간과 오프셋 0 의 시계.
pub struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: NOW_SECS, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 받아 두는 출력.
#[derive(Clone, Default)]
pub struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    pub fn sink(&self) -> Sink {
        Sink { writer: Box::new(self.clone()), terminal: false, encoding: Encoding::Utf8 }
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// 합성 실패 규칙 — 인자 앞부분이 같고(`contains` 가 있으면 그 인자도 들고) 작업 폴더가 `cwd` 아래면(있으면) 그 종료 코드로 답한다.
/// `after_add` 면 `git add` 가 한 번 돈 뒤의 호출만 맞춘다.
pub struct Rule {
    pub prefix: Vec<String>,
    pub contains: Option<String>,
    pub cwd: Option<PathBuf>,
    pub code: i32,
    pub after_add: bool,
}

impl Rule {
    pub fn new(prefix: &[&str], code: i32) -> Rule {
        Rule { prefix: prefix.iter().map(|arg| arg.to_string()).collect(), contains: None, cwd: None, code, after_add: false }
    }
    pub fn containing(mut self, arg: &str) -> Rule {
        self.contains = Some(arg.to_string());
        self
    }
    pub fn at(mut self, cwd: &Path) -> Rule {
        self.cwd = Some(cwd.to_path_buf());
        self
    }
    pub fn after_add(mut self) -> Rule {
        self.after_add = true;
        self
    }
}

/// 실제 git 을 감싸 호출을 기록하고 규칙에 맞는 호출에 합성 실패를 답한다.
pub struct Probe<'a> {
    inner: RealGit<'a>,
    pub calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
    rules: Vec<Rule>,
    added: Cell<bool>,
}

impl<'a> Probe<'a> {
    pub fn new(env: &'a Env, rules: Vec<Rule>) -> Probe<'a> {
        Probe { inner: RealGit::new(env).unwrap(), calls: RefCell::new(Vec::new()), rules, added: Cell::new(false) }
    }

    /// 작업 폴더가 `folder` 이거나 그 아래인 호출 수.
    pub fn calls_under(&self, folder: &Path) -> usize {
        self.calls.borrow().iter().filter(|(cwd, _)| cwd.starts_with(folder)).count()
    }

    pub fn calls_named(&self, subcommand: &str) -> usize {
        self.calls.borrow().iter().filter(|(_, args)| args.first().map(String::as_str) == Some(subcommand)).count()
    }
}

impl GitRunner for Probe<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|arg| arg.to_string()).collect()));
        let matched = self.rules.iter().find(|rule| {
            rule.prefix.len() <= args.len()
                && rule.prefix.iter().zip(args).all(|(want, got)| want == got)
                && rule.contains.as_ref().is_none_or(|needle| args.contains(&needle.as_str()))
                && rule.cwd.as_ref().is_none_or(|folder| cwd.starts_with(folder))
                && (!rule.after_add || self.added.get())
        });
        if let Some(rule) = matched {
            return Ok(GitOutput { code: rule.code, stdout: String::new(), stderr: "fatal: 합성 관측 실패\n".into() });
        }
        let output = self.inner.run(cwd, args, env_add, timeout);
        if args.first() == Some(&"add") {
            self.added.set(true);
        }
        output
    }
}
