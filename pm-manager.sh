#!/bin/sh
# 관리자 실행 (Linux 소스 묶음): 압축을 푼 이 폴더의 관리자를 배포판의 Python 으로 띄운다.
#
# 이 스크립트가 보는 것은 /usr/bin/python3 이 있고 엔진 하한(python_floor.py) 이상인지 하나다.
# 창에 필요한 시스템 패키지(PyGObject, GTK, WebKit)와 pywebview 부재의 판정과 안내는
# manager/deps.py 가 한다. 릴리즈 묶음에는 pywebview 와 그 의존이 manager/_vendor/ 에 함께 들어
# 있어 가상 환경과 pip 가 필요 없다.
# PATH 의 python3 가 아니라 /usr/bin/python3 를 쓴다(배포판 PyGObject 는 배포판 Python 에만 깔린다).
# 묻지 않고, sudo 를 부르지 않고, 파일을 쓰지 않는다. 안내는 표준 출력으로 낸다(manager 와 같다).
# 인자는 그대로 넘기고(exec) 종료 코드는 관리자 것이다. 이 스크립트가 직접 내는 rc 는 3 하나다.
set -eu
# 심볼릭 링크로 불려도(예: ~/.local/bin/pm-manager) 압축을 푼 폴더를 찾도록 링크를 끝까지 따라간다.
self=$0
while [ -L "$self" ]; do
    target=$(readlink -- "$self")
    case $target in
        /*) self=$target ;;
        *) self=$(dirname -- "$self")/$target ;;
    esac
done
here=$(CDPATH='' cd -- "$(dirname -- "$self")" && pwd -P)
python=/usr/bin/python3

if [ ! -x "$python" ]; then
    echo "[중단] 배포판 Python($python)이 없다. 이 배포판의 패키지 관리자에 맞는 한 줄로 설치한 뒤 다시 실행하라:"
    echo "  sudo apt install -y python3"
    echo "  sudo dnf install -y python3"
    exit 3
fi
# python_floor.py: 하한 이상이면 rc 0, 낮으면 rc 1. 그 밖의 rc(파일이 없는 등)는 파이썬의 출력 그대로 끝낸다.
# 안내 문장의 3.11 은 pm_engine.MIN_PYTHON 미러다(tests/test_manager_linux_launcher.py 가 맞춘다).
rc=0
found=$("$python" "$here/.project_manager/tools/python_floor.py") || rc=$?
if [ "$rc" -eq 1 ]; then
    echo "[중단] $python 이 $found 이다. 관리자는 Python 3.11 이상이 필요하다(배포판 Python 이 3.11 이상인 배포판에서 실행하라)."
    exit 3
fi
if [ "$rc" -ne 0 ]; then
    exit "$rc"
fi

# -P: 지금 폴더를 import 경로에 넣지 않는다. 이 폴더를 맨 앞에 넣고 `python3 -m manager` 와 같이 돈다
# (작업 폴더를 옮기지 않아 상대 경로 인자의 뜻이 바뀌지 않는다. PYTHONPATH 를 쓰지 않아 자식 프로세스로 새지 않는다).
exec "$python" -P -c 'import runpy, sys; sys.path.insert(0, sys.argv.pop(1)); runpy.run_module("manager", run_name="__main__", alter_sys=True)' "$here" "$@"
