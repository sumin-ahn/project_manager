//! 실행 맥락 — 명령 함수가 받는 값 여섯. `main` 이 가진 값을 빌린다.

use crate::clock::Clock;
use crate::env::Env;
use crate::git::GitRunner;
use crate::out::Out;
use pm_core::home::Home;
use std::path::Path;

pub struct Ctx<'a> {
    /// 찾은 홈 뿌리로 만든 기본 홈(읽기 명령의 PM 홈 대체는 명령이 정한다).
    pub home: Home,
    /// `main` 이 한 번 읽은 현재 폴더(절대 경로).
    pub cwd: &'a Path,
    pub env: &'a Env,
    pub git: &'a dyn GitRunner,
    pub out: &'a Out,
    /// 시각(시험은 정해 둔 순간과 오프셋의 시계를 넘긴다).
    pub clock: &'a dyn Clock,
}
