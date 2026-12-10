"""Python 판 board git 동기 드라이버 (Rust 쪽은 `crates/pm-infra/examples/board_sync_drive.rs`, 출력이 같다).

사용: python3 tools/twoway/board_sync_drive.py <엔진 tools 폴더> <홈 뿌리> claim <ID> <claimed_by> <claimed_at>
      python3 tools/twoway/board_sync_drive.py <엔진 tools 폴더> <홈 뿌리> sync <메시지> <옛 경로> <새 경로>
      python3 tools/twoway/board_sync_drive.py <엔진 tools 폴더> <홈 뿌리> freshness

claim 은 `cmd_claim` 의 board git 조립(board git 잠금 → board 잠금 → 미리 받기 → 티켓 이동·머리말 쓰기 → 확인)에서 사용자
이름·claimed_rev·대시보드 갱신을 뺀 것이다. sync 는 티켓 하나를 옮긴 뒤 best-effort 동기를 돌린다. freshness 는 받기 줄을
표준 오류에 찍는다. 잡지 않은 예외는 traceback 과 종료 코드 1 이다.
"""
import sys
from pathlib import Path


def claim(home, ticket_id: str, claimed_by: str, claimed_at: str) -> int:
    from pm_engine.app import board_claim
    from pm_engine.domain import board_git_rules
    from pm_engine.infra import board_git, fs, ticket_store

    with board_git.board_git_lock(home):
        with fs.board_lock(home):
            prefetch = board_claim._board_git_claim_prefetch(home, ticket_id)
            if prefetch.block is not None:
                print(board_claim._claim_block_message(ticket_id, prefetch), file=sys.stderr)
                return 1
            try:
                try:
                    status, path = ticket_store.find_ticket_for_mutation(home, ticket_id)
                except FileNotFoundError as error:
                    print(error, file=sys.stderr)
                    return 2
                if status != "open":
                    print(f"cannot claim {ticket_id}: currently in {status}/", file=sys.stderr)
                    return 1
                fm, body = ticket_store.load_ticket(path)
                original = fs.read_bytes_shared(path)
                new_path = ticket_store.move_ticket(home, path, "claimed")
                fm["status"] = "claimed"
                fm["claimed_by"] = claimed_by
                fm["claimed_at"] = claimed_at
                ticket_store.dump_ticket(new_path, fm, body)
            except FileNotFoundError:
                print(f"claim race lost on {ticket_id}", file=sys.stderr)
                return 1
            files = board_git_rules._ClaimFiles(old=path, new=new_path, original=original)
            if not board_claim._board_git_claim_confirm(home, prefetch.orig_head, files):
                print(f"claim race lost on {ticket_id} (board push 충돌·소유 미확정·롤백됨)", file=sys.stderr)
                return 1
            print(f"claimed {ticket_id} as {claimed_by}")
            return 0


def sync(home, message: str, old: Path, new: Path) -> int:
    from pm_engine.app import board_sync
    from pm_engine.infra import board_git

    new.parent.mkdir(parents=True, exist_ok=True)
    old.rename(new)
    ready = board_sync._board_git_sync_best_effort(home, message, (old, new))
    print(f"synced{board_git._board_git_mutation_state_suffix(ready)}")
    return 0


def freshness(home) -> int:
    from pm_engine.infra import board_git

    line = board_git._board_git_freshness(home).line
    if line is not None:
        print(line, file=sys.stderr)
    return 0


def main(argv: list[str]) -> int:
    sys.path.insert(0, argv[0])
    from pm_engine.infra import pm_paths

    home = pm_paths.home_at(Path(argv[1]))
    action = argv[2]
    if action == "claim":
        return claim(home, argv[3], argv[4], argv[5])
    if action == "sync":
        return sync(home, argv[3], Path(argv[4]), Path(argv[5]))
    if action == "freshness":
        return freshness(home)
    raise SystemExit(f"모르는 동작: {action}")


if __name__ == "__main__":
    # 표준 출력·오류를 UTF-8·LF 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.stderr.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
