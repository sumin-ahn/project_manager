"""관리자 Python 뒤쪽을 창 없이 띄워 Rust 화면을 붙이는 시험용 진입 (뒤쪽을 Rust 로 옮기는 티켓 BE-1 전까지).

사용 (저장소 뿌리에서):
    python3 tools/uidev/serve.py --dist <화면 산출물 폴더> --registry <등록부 파일> [--port <번호>]

manager/server.py 의 ManagerServer 와 manager/bridge.py 의 Api 를 그대로 쓰고 창과 폴더 고르기만 없다.
등록부는 --registry 로 준 파일만 쓴다(사용자 등록부를 쓰지 않는다). 표준 출력 첫 줄은 서버가 내는
`관리자 주소: http://127.0.0.1:<포트>` 다. SIGTERM·SIGINT 를 받으면 서버를 닫고 끝난다(Linux·macOS 전용).
"""
import argparse
import signal
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
STOP_SIGNALS = {signal.SIGTERM, signal.SIGINT}
# 0 이면 빈 자리를 고른다.
ANY_FREE_PORT = 0


def use_utf8_console() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="관리자 Python 뒤쪽을 창 없이 띄운다")
    parser.add_argument("--dist", type=Path, required=True, help="화면 산출물 폴더 (index.html 이 있는 자리)")
    parser.add_argument("--registry", type=Path, required=True, help="등록부 파일 (사용자 등록부가 아닌 자리)")
    parser.add_argument("--port", type=int, default=ANY_FREE_PORT, help="포트 (주지 않으면 빈 자리)")
    arguments = parser.parse_args(argv)
    if not (arguments.dist / "index.html").is_file():
        parser.error(f"화면 산출물에 index.html 이 없다: {arguments.dist}")
    return arguments


def no_folder_picker():
    raise RuntimeError("창 없는 시험 서버라 폴더 고르기 대화가 없다")


def main(argv: list[str]) -> int:
    use_utf8_console()
    arguments = parse_arguments(argv)
    sys.path.insert(0, str(REPO_ROOT))
    from manager.bridge import Api
    from manager.server import ManagerServer

    # 신호를 막아 두고 sigwait 로 받는다 — 서버 스레드가 신호를 가로채지 않는다.
    signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
    server = ManagerServer(Api(folder_picker=no_folder_picker, registry_file=arguments.registry),
                           port=arguments.port, dist=arguments.dist)
    server.start()
    try:
        signal.sigwait(STOP_SIGNALS)
    finally:
        server.stop()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
