//! 관리자 창 실행 파일. Windows 는 창 하위 시스템이라 두 번 눌러 띄워도 콘솔 창이 없고, 출력은 부모가 넘긴 표준 핸들로만 나간다.
#![cfg_attr(not(test), windows_subsystem = "windows")]

fn main() {
    std::process::exit(pm_manager::run(std::env::args_os().skip(1).collect()));
}
