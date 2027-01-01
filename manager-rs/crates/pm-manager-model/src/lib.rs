//! 관리자 화면의 자료형과 판정. 화면 프레임워크·파일·네트워크와 무관하다.
//!
//! - `api`: 뒤쪽 호출 이름·인자와 응답 자료형 (`api.ts`)
//! - `request`: 요청 이름·인자에서 `Call` 읽기(뒤쪽이 쓴다)
//! - `error_kind`: 뒤쪽 오류 종류의 닫힌 목록과 화면이 읽는 엔진 문서 판
//! - `app`: 등록·해제 뒤 조회 대상과 고른 프로젝트, 새 프로젝트 대화의 폴더명·prefix 확인 여부, 입력 글 앞뒤 공백 빼기
//!   (`App.tsx`, `NewProjectDialog.tsx`, 화면 칸의 `trim`)
//! - `config`: 구성 탭의 브랜치 줄·검증 칸·보존 브랜치 줄 (`ConfigTab.tsx`)
//! - `entry`: 영역별 마지막 값 (`App.tsx` 의 `Entry`·`merged`)
//! - `status`: 상태 점·슬롯 요약 (`lib/status.ts`, `lib/status-dots.json`)
//! - `slot_lines`: 슬롯 관계·원격 줄 (`SlotRemote.tsx`)
//! - `progress`: 일의 진행의 자료형, 시작한 일과 아닌 일 나누기
//! - `sessions`: 세션 목록의 자료형, 표의 차례와 색, 끝내기 전의 판정과 명령
//! - `fix`: 고치는 명령과 이름 바꾸기의 미리보기, 실행할 낱말, 답의 자료형
//! - `rename`: 이름 바꾸기 창의 명령
//! - `tickets`: 티켓 목록과 상세의 자료형, 거르기, task 마다의 묶음, 칸으로 만드는 명령
//! - `records`: 현황 탭의 기록 줄·보드 줄·보유자 줄과 행 동작 문구(비활성 사유·강제 닫기 설명·todo 줄)
//!   (`StatusTab.tsx`, `StatusRowActions.tsx` 의 `holderLabel`·`disabledReason`·`forceCloseNote`·`todoLine`)
//! - `settings`: 설정 탭의 행 만들기·접기·값 칸 꼴 판정과 질문형 순서 (`SettingsTab.tsx`, `QuestionMode.tsx`,
//!   `lib/settings-rows.ts`, `App.tsx` 의 설정 두 조회 합치기)
//! - `update`: 갱신 탭의 진행 중 세션 수·출력 줄 강조, 어댑터 절·전체 보기의 상태 이름·칸 글 (`UpdateTab.tsx`,
//!   `AdapterSection.tsx`, `AdapterMatrix.tsx`), 새 판 확인의 행 배지·탭 머리·머리글 글

pub mod api;
pub mod app;
pub mod config;
pub mod entry;
pub mod error_kind;
pub mod fix;
pub mod records;
pub mod rename;
pub mod request;
pub mod progress;
pub mod sessions;
pub mod settings;
pub mod slot_lines;
pub mod status;
pub mod tickets;
pub mod update;

pub use api::*;
pub use app::*;
pub use config::*;
pub use entry::*;
pub use error_kind::*;
pub use fix::*;
pub use records::*;
pub use rename::*;
pub use request::*;
pub use progress::*;
pub use sessions::*;
pub use settings::*;
pub use slot_lines::*;
pub use status::*;
pub use tickets::*;
pub use update::*;
