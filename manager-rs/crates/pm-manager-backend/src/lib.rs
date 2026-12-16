//! 관리자 뒤쪽 — 화면(창·브라우저)이 손님인 127.0.0.1 HTTP 서버 하나와 그 호출 처리.
//!
//! - `server`: 시작·멈춤·선택지(공개)
//! - `http`: 표준 라이브러리 HTTP 층 — Host 확인, 길 나누기, 본문 상한, 정적 파일, 알림 스트림
//! - `calls`: `/api` 호출의 차례(손님 표시, 본문, `Call`, 창 전용 판정, 프로젝트 키 잡기, 실행)
//! - `engine`: 홈의 pm 부르기와 출력 읽기(`status`, `conf_keys`, `conf_values`, `run`)
//! - `home`: 경로 풀기, PM 홈 표시, 홈의 pm 자리
//! - `run_rules`: `run` 의 허용 명령과 `--force` 거절
//! - `registry`: 프로젝트 등록부
//! - `events`: 쓰기가 끝났다는 알림
//! - `assets`: 화면 산출물 표(공개)
//! - `failure`: 오류 한 건과 그 JSON 꼴
//!
//! 뒤쪽은 프로젝트 폴더에 쓰지 않는다(쓰기는 홈의 pm 이 한다). 등록부만 직접 쓴다.

mod assets;
mod calls;
mod engine;
mod events;
mod failure;
mod home;
mod http;
mod registry;
mod run_rules;
mod server;

pub use assets::{Assets, AssetsError};
pub use server::{CallObserver, FolderPicker, Limits, Server, ServerOptions, StartError};
