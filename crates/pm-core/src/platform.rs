//! 운영체제 갈래. 판정 함수는 OS 를 인자로 받아 Linux 에서도 Windows 갈래를 시험한다.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Other,
}

impl Os {
    /// 이 실행 파일이 빌드된 OS.
    pub const CURRENT: Os = if cfg!(windows) { Os::Windows } else { Os::Other };
}
