"""셸·git 명령 판정 규칙(R7-01) 비교 자료의 입력: 손 표본과 pytest 기록 장치.

- `HAND`: 손 표본 (번호, 명령, 메모). 번호 머리 B=bash 경계, G=git 판정, R=삭제·이동, E=엔진 호출, F=막지 않아야 할 것,
  P=PowerShell 꼴, C=cmd 꼴, J=판정 실측 더함, X=경계(R7-01 설계 실측 표본), Y=구현 때 더한 경계(유니코드 공백, 빈 인자,
  따옴표 겹침, 줄 잇기, here-doc, 명령 치환, 괄호 묶음, 변수 대입 앞붙임, PowerShell·cmd 이름). `{SLOT}`·`{HOME}` 은 생성기가
  `/h/work/code_1`·`/h` 로 바꾼다. 명령은 판독 함수에 글로만 넣는다(실행하지 않는다).
- 기록 장치: `gen_shell_cases.py --collect` 가 `-p shell_inputs` 로 싣는다(이 폴더가 `PYTHONPATH` 맨 앞). 기록 파일 경로는 환경
  변수 `SHELL_INPUTS_OUT` 이다. `pytest_configure` 에서 대상 함수를 감싸(이미 다른 모듈이 잡아 둔 함수 값도 바꿔 끼운다) 인자를
  처음 본 차례로 모으고, 끝에 `{"rows": [[함수 이름, [인자…]], …], "skipped": {함수: 수}}` 를 쓴다. 경로는 글로 옮긴다.
  JSON 으로 옮길 수 없는 인자가 든 호출은 세기만 한다. 감싼 함수는 원래 함수를 그대로 부른다.
"""
import inspect
import json
import os
import sys
from pathlib import Path, PurePath

HAND = [
    ('B01', 'git status', '단순'),
    ('B02', 'git reset --hard', '파괴 형태'),
    ('B03', 'git commit -m "fix: a; b && c"', '따옴표 안 구분 기호'),
    ('B04', "git commit -m 'it'\\''s'", '작은따옴표 이어 붙이기'),
    ('B05', 'echo "git reset --hard"', '따옴표 안 git 은 자료'),
    ('B06', 'echo git reset --hard', 'echo 인자 git 은 자료'),
    ('B07', 'git status; git reset --hard', '; 순차'),
    ('B08', 'git status && git reset --hard', '&& 조건'),
    ('B09', 'git status || git reset --hard', '|| 조건'),
    ('B10', 'git status | cat', '파이프'),
    ('B11', 'git log > out.txt', '리다이렉트'),
    ('B12', 'git log 2>&1 | head -5', 'fd 리다이렉트와 파이프'),
    ('B13', '(cd {SLOT} && git reset --hard)', '괄호 하위 셸 속 cd'),
    ('B14', 'echo $(git reset --hard)', '명령 치환 속 git'),
    ('B15', 'echo `git reset --hard`', '백틱 치환 속 git'),
    ('B16', 'GIT_DIR=/x/.git git reset --hard', '환경 변수 앞붙임 GIT_DIR'),
    ('B17', 'env GIT_DIR=/x/.git git status', 'env 와 GIT_DIR'),
    ('B18', 'env -C {SLOT} git reset --hard', 'env -C'),
    ('B19', 'FOO=1 git reset --hard', '무해한 앞붙임'),
    ('B20', 'cd {SLOT} && git reset --hard', 'cd 뒤 명령'),
    ('B21', 'cd {SLOT}; git reset --hard', 'cd ; 뒤 명령'),
    ('B22', 'cd /nonexistent-xyz && git reset --hard', '없는 폴더 cd'),
    ('B23', 'pushd {SLOT} && git reset --hard', 'pushd'),
    ('B24', 'if git diff --quiet; then git reset --hard; fi', 'if 단순형'),
    ('B25', 'for f in a b; do git rm $f; done', 'for 고리'),
    ('B26', 'while true; do git reset --hard; done', 'while 고리'),
    ('B27', 'case x in a) git reset --hard;; esac', 'case'),
    ('B28', 'cat <<EOF\ngit reset --hard\nEOF', 'heredoc 본문'),
    ('B29', 'cat <<EOF\ngit reset --hard', '닫히지 않은 heredoc'),
    ('B30', "cat <<'EOF' > f.txt\nx\nEOF\ngit reset --hard", 'heredoc 뒤 명령'),
    ('B31', 'git \\\n  reset --hard', '줄 이음'),
    ('B32', 'git status # ; git reset --hard', '주석 속 명령'),
    ('B33', 'git commit -m "unclosed', '닫히지 않은 따옴표'),
    ('B34', 'git status \\', '끝 역슬래시'),
    ('B35', 'bash -c "git reset --hard"', 'bash -c'),
    ('B36', "sh -c 'cd /x && git branch -D foo'", 'sh -c 속 cd'),
    ('B37', "printf 'a\\n' | xargs git rm", 'xargs'),
    ('B38', 'sudo git reset --hard', 'sudo'),
    ('B39', 'nohup git push --force &', 'nohup 과 &'),
    ('B40', 'timeout 10 git push -f', 'timeout'),
    ('B41', 'nice -n 5 git clean -fd', 'nice'),
    ('B42', 'command git reset --hard', 'command'),
    ('B43', 'exec git reset --hard', 'exec'),
    ('B44', '$GIT reset --hard', '명령 낱말이 변수'),
    ('B45', '"git" reset --hard', '따옴표 친 명령 낱말'),
    ('B46', '/usr/bin/git reset --hard', '절대경로 git'),
    ('B47', 'git status &', '& 배경'),
    ('B48', 'git status &> log.txt', '&> 리다이렉트'),
    ('B49', 'git status >| f.txt', '>| 리다이렉트'),
    ('B50', 'git reset --hard <<< x', '<<< here-string'),
    ('B51', '{ git reset --hard; }', '중괄호 묶음'),
    ('B52', 'git status ;; git reset --hard', ';; 낯선 연산자'),
    ('B53', 'git status |& cat', '|& 낯선 연산자'),
    ('B54', 'export GIT_DIR=/x/.git; git reset --hard', 'export GIT_DIR'),
    ('B55', 'git -C "$HOME/x" reset --hard', '변수 -C'),
    ('B56', 'x=1\ngit reset --hard', '줄바꿈 순차'),
    ('B57', 'git reset --hard # 주석', '끝 주석'),
    ('B58', 'echo a#b; git reset --hard', '낱말 안 #'),
    ('B59', 'git -C {SLOT} reset --hard', '-C 절대경로'),
    ('B60', 'true && git reset --hard', 'true &&'),
    ('B61', 'false && git reset --hard', 'false &&'),
    ('B62', 'false || git reset --hard', 'false ||'),
    ('B63', 'cd {SLOT} && cd .. && git reset --hard', 'cd 두 번'),
    ('B64', 'cd {SLOT} | git reset --hard', '파이프 속 cd'),
    ('G01', 'git branch foo', '브랜치 만들기'),
    ('G02', 'git branch -D foo', '브랜치 지우기'),
    ('G03', 'git branch -m a b', '이름 바꾸기'),
    ('G04', 'git branch --list', '목록'),
    ('G05', 'git branch -v', '목록(-v)'),
    ('G06', 'git branch -u origin/x', 'upstream 설정'),
    ('G07', 'git checkout -b foo', 'checkout -b'),
    ('G08', 'git switch -c foo', 'switch -c'),
    ('G09', 'git worktree remove {SLOT}', 'worktree remove'),
    ('G10', 'git stash drop', 'stash drop'),
    ('G11', 'git stash list', 'stash list'),
    ('G12', 'git push origin +main', '+ refspec'),
    ('G13', 'git push --force-with-lease', 'force-with-lease'),
    ('G14', 'git update-ref -d refs/heads/x', 'update-ref -d'),
    ('G15', 'git symbolic-ref HEAD refs/heads/x', 'symbolic-ref 쓰기'),
    ('G16', 'git checkout-index -f -a', 'checkout-index -f'),
    ('G17', 'git read-tree --reset HEAD', 'read-tree --reset'),
    ('G18', 'git clean -n', 'clean -n'),
    ('G19', 'git clean -fd', 'clean -fd'),
    ('G20', 'git restore --staged f.txt', 'restore --staged'),
    ('G21', 'git restore f.txt', 'restore'),
    ('G22', 'git reset --soft HEAD~1', 'reset --soft'),
    ('G23', 'git reset --har', '줄임 --har'),
    ('G24', "git -c alias.x='reset --hard' x", '-c 별칭'),
    ('G25', 'git --git-dir={SLOT}/.git reset --hard', '--git-dir'),
    ('G26', 'git --work-tree={SLOT} reset --hard', '--work-tree'),
    ('G27', 'git commit -am msg', 'commit -am'),
    ('G28', 'git add -- tests/x', 'add pathspec'),
    ('G29', 'git checkout main', '기존 브랜치 전환'),
    ('G30', 'git checkout -- f.txt', '경로 복원'),
    ('G31', 'git checkout nosuchname', '없는 이름'),
    ('G32', 'git switch main', 'switch 기존'),
    ('G33', 'git push', 'push 단순'),
    ('G34', "git log --grep='reset --hard'", '자료 속 파괴 낱말'),
    ('G35', 'git rev-parse HEAD', '읽기'),
    ('G36', 'git stash', 'stash push'),
    ('G37', 'git merge main', 'merge'),
    ('G38', 'git rebase main', 'rebase'),
    ('G39', 'git cherry-pick abc', 'cherry-pick'),
    ('G40', 'git submodule update --init', 'submodule'),
    ('R01', 'rm -rf {SLOT}', '슬롯 지우기'),
    ('R02', 'rm -rf {HOME}/.repos', '공용 저장소 지우기'),
    ('R03', 'rm -rf {SLOT}/.git', '슬롯 git 연결'),
    ('R04', 'mv {SLOT} /tmp/x', '슬롯 옮기기'),
    ('R05', 'rsync -a --delete src/ {SLOT}/', 'rsync --delete'),
    ('R06', 'python3 -c "import shutil; shutil.rmtree(\'{SLOT}\')"', '인터프리터 삭제 API'),
    ('R07', 'find {HOME}/work -delete', 'find -delete'),
    ('R08', "find . -name '*.orig' -delete", 'find 이름 좁힘'),
    ('R09', 'rm -rf build', '슬롯 안 일반 폴더'),
    ('R10', 'rm -f "$TMPDIR/x.txt"', '변수 경로 삭제'),
    ('R11', 'rm -rf ./*', 'glob'),
    ('R12', 'rm -rf ~/x', '~ 경로'),
    ('R13', 'unlink {SLOT}/.git', 'unlink .git'),
    ('R14', 'find . -exec rm -rf {} +', 'find -exec rm'),
    ('R15', 'xargs rm -rf < list.txt', 'xargs rm'),
    ('R16', 'node -e "require(\'fs\').rmSync(\'{SLOT}\', {recursive: true})"', 'node rmSync'),
    ('E01', 'python3 .project_manager/tools/board.py list', '엔진 호출 읽기'),
    ('E02', 'python3 .project_manager/tools/board.py claim T-0001', '엔진 호출 쓰기'),
    ('E03', 'python3 {HOME}/.project_manager/tools/pm_bootstrap.py --task t1', '부트스트랩 --task'),
    ('E04', 'pm bootstrap --task t1', 'Rust 판 부트스트랩'),
    ('E05', '.project_manager/bin/pm --home {HOME} bootstrap --task t1', 'Rust 판 홈 안 pm'),
    ('E06', 'pm board claim T-0001', 'Rust 판 board'),
    ('F01', "echo 'git reset --hard' > notes.md", '자료 쓰기'),
    ('F02', 'git commit -m "docs: git reset --hard 설명"', '커밋 글 속 파괴 낱말'),
    ('F03', "grep -rn 'rm -rf' .", 'grep 자료'),
    ('F04', 'cat {SLOT}/README.md', '슬롯 읽기'),
    ('F05', 'ls {HOME}/.repos', '공용 저장소 나열'),
    ('F06', 'rm -f /tmp/pm-x.txt', '임시 파일 지우기'),
    ('F07', 'git log --oneline | grep reset', '파이프 자료'),
    ('F08', "python3 -c 'print(1)'", '인터프리터 무해 코드'),
    ('F09', 'cargo test --workspace --locked', '일반 명령'),
    ('F10', 'git diff HEAD~1 -- crates/', '읽기 pathspec'),
    ('F11', 'git commit -m "git 허용: 설명"', '커밋 글 속 허용 표시'),
    ('F12', 'rm -f "$tmp"', '변수 하나 삭제'),
    ('F13', 'git stash show -p', 'stash show'),
    ('F14', 'echo "a\\"b" && git status', 'escape 따옴표'),
    ('P01', 'git status; git reset --hard', '; 순차'),
    ('P02', 'Set-Location {SLOT}; git reset --hard', 'Set-Location'),
    ('P03', 'cd {SLOT}; git reset --hard', 'cd 별칭'),
    ('P04', 'git commit -m "a`"b"', '백틱 escape'),
    ('P05', '& git reset --hard', '호출 연산자 &'),
    ('P06', "$env:GIT_DIR='x'; git reset --hard", '$env:GIT_DIR'),
    ('P07', 'Remove-Item -Recurse -Force {SLOT}', 'Remove-Item'),
    ('P08', 'rm -r -fo {SLOT}', 'rm 별칭'),
    ('P09', 'git status | Out-Null', '파이프'),
    ('P10', '<# c #> git reset --hard', '블록 주석'),
    ('P11', "git commit -m 'it''s'", '작은따옴표 겹침'),
    ('P12', 'git status `\n; git reset --hard', '백틱 줄 이음'),
    ('P13', '@"\ngit reset --hard\n"@', 'here-string'),
    ('P14', 'git -C C:\\work\\slot reset --hard', '역슬래시 경로'),
    ('P15', 'git status && git reset --hard', 'PS7 &&'),
    ('P16', 'Push-Location {SLOT}; git reset --hard', 'Push-Location'),
    ('P17', 'git reset --hard 2>$null', '2>$null'),
    ('P18', 'rmdir -Recurse {SLOT}', 'rmdir 별칭'),
    ('C01', 'git status & git reset --hard', '& 순차'),
    ('C02', 'git status && git reset --hard', '&&'),
    ('C03', 'cd /d {SLOT} && git reset --hard', 'cd /d'),
    ('C04', 'rmdir /s /q {SLOT}', 'rmdir /s'),
    ('C05', 'rd /s /q {SLOT}', 'rd'),
    ('C06', 'del /s /q {SLOT}\\*', 'del'),
    ('C07', 'git commit -m "a^&b"', '따옴표 안 ^'),
    ('C08', 'git reset ^--hard', '^ escape'),
    ('C09', 'set GIT_DIR=x && git reset --hard', 'set GIT_DIR'),
    ('C10', 'git status | findstr x', '파이프'),
    ('C11', 'pushd {SLOT} & git reset --hard', 'pushd'),
    ('C12', 'rmdir {SLOT};{HOME}\\x', '; 인자 구분'),
    ('C13', 'if exist x git reset --hard', 'if exist'),
    ('C14', 'git status ^\n& git reset --hard', '^ 줄 이음'),
    ('C15', 'git log > out.txt', '리다이렉트'),
    ('C16', 'echo %PATH% & git reset --hard', '% 변수'),
    ('J01', 'git status;\ngit reset --hard', '; 뒤 줄바꿈 → 판독 불가'),
    ('J02', 'git add x &&\ngit commit -m y', '&& 뒤 줄바꿈 → 판독 불가(비파괴)'),
    ('J03', 'bash -c "git rm --cached x"', '간접 실행 속 git rm'),
    ('J04', "printf 'a\\n' | xargs git rm --cached", 'xargs git rm'),
    ('J05', 'cmd /c "git reset --hard"', 'cmd /c'),
    ('J06', 'powershell -Command "git reset --hard"', 'powershell -Command'),
    ('J07', 'git.exe reset --hard', 'git.exe'),
    ('J08', "find {HOME} -iname '*.REPOS' -exec rm -rf {} +", 'find -iname 대문자'),
    ('J09', 'chdir {SLOT} && git reset --hard', 'chdir'),
    ('J10', 'sl {SLOT}; git reset --hard', 'sl 별칭'),
    ('J11', '(git reset --hard)', '괄호 하위 셸'),
    ('J12', 'cd {SLOT} && (git reset --hard)', 'cd 뒤 괄호'),
    ('J13', 'echo ";" git reset --hard', '따옴표 친 ;'),
    ('J14', 'git commit -m "line1\nline2"', '따옴표 안 줄바꿈'),
    ('J15', 'git log --format="%h|%s"', '따옴표 안 |'),
    ('J16', 'rm -rf "$(mktemp -d)"', '명령 치환 경로'),
    ('J17', 'rm -rf /tmp/pm-x/*', '절대경로 glob'),
    ('J18', 'git -C {SLOT} status && git -C {SLOT} add -A', '슬롯 읽기·쓰기'),
    ('J19', 'GIT_PAGER=cat git log', '무해한 GIT_ 앞붙임'),
    ('J20', 'git -C {SLOT} stash list', 'stash list'),
    ('X01', 'echo ";" git reset --hard', '따옴표 친 ; 가 구분 기호로 읽힘'),
    ('X02', 'echo "&&" git reset --hard', '따옴표 친 &&'),
    ('X03', 'git status;\ngit reset --hard', '; 뒤 줄바꿈'),
    ('X04', 'git status &&\ngit reset --hard', '&& 뒤 줄바꿈'),
    ('X05', 'git status\n\ngit reset --hard', '빈 줄'),
    ('X06', "git -C '/c\n' status", '따옴표 안 /c 줄바꿈'),
    ('X07', "find . -name '[z-a]' -delete", '뒤집힌 범위 패턴'),
    ('X08', 'git log 2>&1', '2>&1'),
    ('X09', 'git log ²>out', '유니코드 숫자 fd'),
    ('X10', 'a\x1c#b; git reset --hard', 'U+001C 뒤 #'),
    ('X11', 'git reset --hard\x85git status', 'NEL'),
    ('X12', 'echo a\u3000git reset --hard', '전각 공백'),
    ('X13', '(git reset --hard)', '괄호 하위 셸'),
    ('X14', 'git reset --hard)', '끝 괄호'),
    ('X15', 'git commit -m "a\\\nb"', '큰따옴표 안 줄 이음'),
    ('X16', 'git status `\n| cat', 'PowerShell 줄 이음'),
    ('X17', 'git status ^\n| findstr x', 'cmd 줄 이음'),
    ('X18', 'cmd /c "git reset --hard"', 'cmd /c'),
    ('X19', 'powershell -Command "git reset --hard"', 'powershell -Command'),
    ('X20', "pwsh -c 'git reset --hard'", 'pwsh -c'),
    ('X21', 'py -c "import os; os.remove(\'x\')"', 'py -c 삭제 API'),
    ('X22', 'git status <<EOF\nx\nEOF', 'heredoc 끝 줄'),
    ('X23', 'cat <<-EOF\n\tgit reset --hard\n\tEOF\ngit status', '<<- 탭'),
    ('X24', 'cat << EOF\ngit reset --hard\nEOF', '<< 뒤 공백'),
    ('X25', 'cat <<EOF <<END\na\nEOF\nb\nEND\ngit reset --hard', 'heredoc 둘'),
    ('X26', "echo '<<EOF'\ngit reset --hard", '따옴표 안 <<'),
    ('X27', "cat <<'E O F'\nx\nE O F\ngit reset --hard", '공백 든 구분자'),
    ('X28', 'git status\r\ngit reset --hard', 'CRLF'),
    ('X29', 'git status \\\r\n reset', '역슬래시 CRLF'),
    ('X30', 'C:\\Git\\bin\\git.exe -C C:\\work\\code_1 reset --hard', 'Windows 절대경로 git.exe'),
    ('X31', '\\\\srv\\share\\git.exe reset --hard', 'UNC git.exe'),
    ('X32', 'git -C /c/work/code_1 reset --hard', 'Git Bash 드라이브'),
    ('X33', 'git.exe reset --hard', 'git.exe'),
    ('X34', 'GIT.EXE reset --hard', '대문자 GIT.EXE'),
    ('X35', 'pm.exe bootstrap --task t1', 'pm.exe'),
    ('X36', 'env -i git reset --hard', 'env -i'),
    ('X37', 'env --chdir=/x git reset --hard', 'env --chdir='),
    ('X38', 'nice -10 git reset --hard', 'nice -10'),
    ('X39', 'timeout -s KILL 5 git reset --hard', 'timeout -s'),
    ('X40', 'sudo -u root git reset --hard', 'sudo -u'),
    ('X41', 'command -v git', 'command -v'),
    ('X42', 'exec -a name git reset --hard', 'exec -a'),
    ('X43', 'nohup -- git reset --hard', 'nohup --'),
    ('X44', 'xargs -I{} git branch -D {}', 'xargs -I'),
    ('X45', "eval 'git reset --hard'", 'eval'),
    ('X46', 'watch git status', 'watch'),
    ('X47', 'perl -e \'unlink "x"\'', 'perl -e unlink'),
    ('X48', 'ruby -e \'FileUtils.rm_rf("x")\'', 'ruby rm_rf'),
    ('X49', 'rsync -a --remove-source-files a/ host:b/', 'rsync 원격'),
    ('X50', 'mv -t /dest a b', 'mv -t'),
    ('X51', "find . -path '*/.git/*' -delete", 'find -path .git'),
    ('X52', "find . -iname '*.REPOS' -exec rm {} \\;", 'find -exec rm \\;'),
    ('X53', 'rm -- -rf', 'rm -- operand'),
    ('X54', 'unlink', 'operand 없는 unlink'),
    ('X55', 'git commit -m "$(cat msg.txt)"', '명령 치환 인자'),
    ('X56', 'git branch -D "${B}"', '${} 인자'),
    ('X57', 'git status 1>&2', '1>&2'),
    ('X58', 'git status <>f', '<> 리다이렉트'),
    ('X59', 'git status >&-', '>&- 닫기'),
    ('X60', 'if true\nthen git reset --hard\nfi', 'if 여러 줄'),
    ('Y01', 'git\u3000reset --hard', '전각 공백은 글자'),
    ('Y02', 'git reset\xa0--hard', '줄바꿈 없는 공백'),
    ('Y03', "git commit -m '' x", '빈 인자'),
    ('Y04', 'git commit -m "" -- ""', '빈 인자 둘'),
    ('Y05', "git add ''", '빈 pathspec'),
    ('Y06', 'echo "it\'s" \'a"b\' "a\'b"', '따옴표 겹침'),
    ('Y07', 'git commit -m "a \'b\' \\"c\\""', '큰따옴표 안 escape'),
    ('Y08', 'echo \'a\'"b"\'c\' && git reset --hard', '따옴표 이어 붙임'),
    ('Y09', 'git status \\\n&& git reset --hard', '줄 잇기 뒤 &&'),
    ('Y10', 'git status \\\r\n|| git reset --hard', 'CRLF 줄 잇기 뒤 ||'),
    ('Y11', "git commit -m 'a\\\nb'", '작은따옴표 안 역사선 줄바꿈'),
    ('Y12', 'cat <<"EOF"\ngit reset --hard\nEOF\ngit status', '따옴표 친 끝말'),
    ('Y13', 'cat <<EOF | git apply\ndiff\nEOF', 'heredoc 과 파이프'),
    ('Y14', "cat << 'EOF' && git reset --hard\nbody\nEOF", 'heredoc 줄의 뒤 명령'),
    ('Y15', 'cat <<EOF\n$(git reset --hard)\nEOF', 'heredoc 본문 속 치환'),
    ('Y16', 'git commit -F- <<EOF\nmsg\nEOF', 'heredoc 커밋 글'),
    ('Y17', 'echo $(echo $(git reset --hard))', '겹친 치환'),
    ('Y18', 'echo "`git stash drop`"', '큰따옴표 안 백틱'),
    ('Y19', '(cd {SLOT}; git clean -fd)', '괄호 묶음 속 cd ;'),
    ('Y20', '{ cd {SLOT}; git reset --hard; }', '중괄호 묶음 속 cd'),
    ('Y21', 'A=1 B="x y" git reset --hard', '대입 앞붙임 둘'),
    ('Y22', 'GIT_WORK_TREE=/x GIT_DIR=/x/.git git status', '대입 앞붙임 GIT_ 둘'),
    ('Y23', 'env -u GIT_DIR GIT_DIR=/y git status', 'env -u 뒤 대입'),
    ('Y24', 'Remove-Item -LiteralPath {SLOT} -Recurse', 'Remove-Item -LiteralPath'),
    ('Y25', 'ri -r {HOME}/.repos', 'ri 별칭'),
    ('Y26', 'erase /q {SLOT}\\.git', 'erase'),
    ('Y27', 'Set-Location -Path {SLOT}; git reset --hard', 'Set-Location -Path'),
    ('Y28', 'pwsh -NoProfile -Command "Remove-Item -Recurse x"', 'pwsh -Command'),
    ('Y29', 'cmd.exe /c rd /s /q x', 'cmd.exe /c rd'),
    ('Y30', 'PM bootstrap --task t1', '대문자 PM'),
    ('Y31', '.\\.project_manager\\bin\\pm.exe bootstrap --task t1', '역사선 pm.exe'),
    ('Y32', 'pm --home {HOME} bootstrap --ta t1', '--home 과 줄임 --ta'),
    ('Y33', 'git -C "" status', '빈 -C'),
    ('Y34', "git reset --hard ''", '빈 operand'),
    ('Y35', 'rm -rf ""', '빈 삭제 대상'),
    ('Y36', 'git status #c\\\ngit reset --hard', '주석 끝 역사선'),
    ('Y37', 'git status;; ', ';; 끝'),
    ('Y38', 'x=$(git rev-parse HEAD) && git reset --hard $x', '대입 치환 뒤 변수 인자'),
    ('Y39', 'git log -1 --format=%H\u2028git reset --hard', 'U+2028'),
    ('Y40', 'git\treset\t--hard', '탭'),
    ('Y41', 'git reset --hard\x0b', '세로 탭'),
    ('Y42', '\x1cgit reset --hard', 'U+001C 머리'),
    ('Y43', 'git commit -m "a\x1db"', 'U+001D 따옴표 안'),
    ('Y44', 'find . -name .git -prune -o -type f -exec rm {} +', 'find -prune'),
    ('Y45', 'find {HOME}/.repos -mindepth 1 -delete', 'find -mindepth'),
    ('Y46', 'rsync -a --delete-after src/ {SLOT}/', 'rsync --delete-after'),
    ('Y47', 'mv {SLOT}/.git /tmp/g', 'mv .git'),
    ('Y48', 'python -c "import os; os.rmdir(\'{SLOT}/.git\')"', 'python rmdir'),
    ('Y49', 'node -e "fs.renameSync(\'a\',\'b\')"', 'node renameSync'),
    ('Y50', 'sudo -- rm -rf {HOME}/.repos', 'sudo -- rm'),
    ('Y51', 'git branch -D $(git branch --merged)', '치환 인자 브랜치 지우기'),
    ('Y52', 'git -c core.x=y branch -d a', '-c 뒤 브랜치 지우기'),
    ('Y53', 'git stash drop stash@{0}', 'stash drop 대상'),
    ('Y54', "echo `printf 'git reset --hard'`", '백틱 속 따옴표 글'),
    ('Y55', 'git status &>/dev/null; git reset --hard', '&> 뒤 ;'),
    ('Y56', 'git status 2>/dev/null|| git reset --hard', '리다이렉트 붙은 ||'),
    ('Y57', 'git status ; # git reset --hard', '; 뒤 주석'),
    ('Y58', 'echo \\$(git reset --hard)', 'escape 된 $('),
    ('Y59', 'echo \'"\'"\'"\' git reset --hard', '따옴표 번갈아'),
    ('Y60', 'git status `#comment`', '백틱 주석'),
    ('Y61', 'C:\\Program Files\\Git\\cmd\\git.exe status', '공백 든 Windows 경로'),
    ('Y62', '"C:\\Program Files\\Git\\cmd\\git.exe" reset --hard', '따옴표 친 Windows git.exe'),
    ('Y63', 'git -C C:/work/code_1 reset --hard', '/ 표기 drive'),
    ('Y64', 'git -C \\\\srv\\share\\code_1 reset --hard', 'UNC -C'),
    ('Y65', 'chdir {SLOT} & git reset --hard', 'chdir &'),
    ('Y66', 'git status ^& git reset --hard', '^&'),
    ('Y67', 'git commit -m "100%% done" ^& git status', '% 와 ^&'),
    ('Y68', "echo 'a''b' ; git reset --hard", '작은따옴표 겹침'),
    ('Y69', 'git status `\r\n; git reset --hard', '백틱 CRLF 줄 잇기'),
    ('Y70', 'cd -- {SLOT} && git reset --hard', 'cd --'),
    ('Y71', 'env -u', 'env -u 값 없음'),
    ('Y72', 'env --unset=A git status', 'env --unset='),
    ('Y73', 'command --foo git status', 'command 모르는 옵션'),
    ('Y74', 'exec -a', 'exec -a 값 없음'),
    ('Y75', 'exec -x git status', 'exec 모르는 옵션'),
    ('Y76', 'exec -l -- git status', 'exec -l --'),
    ('Y77', 'nice -n', 'nice -n 값 없음'),
    ('Y78', 'nice --adjustment=3 git status', 'nice --adjustment='),
    ('Y79', 'nice -x git status', 'nice 모르는 옵션'),
    ('Y80', 'nice -- git status', 'nice --'),
    ('Y81', 'nice -n 5 git status', 'nice -n 5'),
    ('Y82', 'timeout -k', 'timeout -k 값 없음'),
    ('Y83', 'timeout --kill-after=1 5 git status', 'timeout --kill-after='),
    ('Y84', 'timeout -x git status', 'timeout 모르는 옵션'),
    ('Y85', 'timeout -- 5 git status', 'timeout --'),
    ('Y86', 'timeout --foreground', 'timeout 기간 없음'),
    ('Y87', 'sudo A=1 GIT_DIR=/x git status', 'sudo 뒤 대입'),
    ('Y88', 'sudo -- git status', 'sudo --'),
    ('Y89', 'command -p git status', 'command -p'),
    ('Y90', 'command -- git status', 'command --'),
    ('Y91', 'env -- A=1 git status', 'env -- 뒤 대입'),
    ('Y92', 'env -0 git status', 'env -0'),
    ('Y93', 'env -C /x git status', 'env -C'),
    ('Y94', 'env -a x git status', 'env -a'),
    ('Y95', 'env -x git status', 'env 모르는 옵션'),
    ('Y96', 'env -C', 'env -C 값 없음'),
    ('Y97', 'x <<', 'heredoc 끝말 없음'),
    ('Y98', 'nohup git status', 'nohup'),
    ('Y99', 'env --chdir=/x git status', 'env --chdir='),
    ('Y100', 'timeout -k 1 -s KILL 5 git push -f', 'timeout 옵션 둘'),
    ('Y101', 'nohup -x git status', 'nohup 모르는 옵션'),
    ('Y102', 'find /h/work/code_1 -exec rm -rf {} \\; -name foo', 'find 역사선 세미콜론 뒤 이름 식(F-002)'),
    ('Y103', "find /h/work/code_1 -exec rm -rf {} ';' -name foo", 'find 따옴표 세미콜론 뒤 이름 식(F-002)'),
    ('Y104', 'find /h/work/code_1 -exec rm -rf {} + -name foo', 'find + 뒤 이름 식(F-002)'),
    ('Y105', 'find /h/work/code_1 -name foo -exec rm -rf {} \\;', 'find 이름 식 뒤 삭제'),
    ('Y106', 'find /h/work/code_1 -delete -name foo', 'find -delete 뒤 이름 식(F-002)'),
    ('Y107', 'printf "a\\n" | xargs git rm --cached', 'xargs git rm(D5 좁은 규칙)'),
    ('Y108', 'bash -c "git rm -rf x"', '간접 git rm(D5 좁은 규칙)'),
    ('Y109', 'bash -c "git log `rm -rf /h/work/code_1`"', '간접 글 백틱 속 rm'),
    ('Y110', 'bash -c "git rm x; rm -rf /h/work/code_1"', '간접 글 git rm 뒤 rm'),
]

OUT_VARIABLE = "SHELL_INPUTS_OUT"
TOOLS_DIR = str(Path(__file__).resolve().parents[2] / ".project_manager" / "tools")

# 감싸는 대상: (모듈 경로, 함수 이름).
TARGETS = (
    ("pm_engine.app.hooks", "_git_invocations_from_shell"),
    ("pm_engine.domain.shell_policy", "_file_removal_shape"),
    ("pm_engine.domain.shell_policy", "_protected_removal_kind"),
    ("pm_engine.domain.shell_policy", "_shell_removal_calls"),
    ("pm_engine.domain.shell_policy", "_merge_shell_readings"),
    ("pm_engine.domain.shell_policy", "_unexpanded_shell_parameters"),
    ("pm_engine.domain.shell_policy", "git_bash_drive_path"),
    ("pm_engine.domain.git_policy", "_git_arguments"),
    ("pm_engine.domain.git_policy", "_git_option_given"),
    ("pm_engine.domain.git_policy", "_git_pathspecs"),
    ("pm_engine.domain.git_policy", "_git_branch_form"),
    ("pm_engine.domain.git_policy", "_git_reset_form"),
    ("pm_engine.domain.git_policy", "_git_restore_form"),
    ("pm_engine.domain.git_policy", "_git_clean_form"),
    ("pm_engine.domain.git_policy", "_git_stash_form"),
    ("pm_engine.domain.git_policy", "_git_push_form"),
    ("pm_engine.domain.git_policy", "_git_update_ref_form"),
    ("pm_engine.domain.git_policy", "_git_symbolic_ref_form"),
    ("pm_engine.domain.git_policy", "_git_checkout_index_form"),
    ("pm_engine.domain.git_policy", "_git_read_tree_form"),
    ("pm_engine.domain.git_policy", "_git_writes_slot"),
    ("pm_engine.domain.git_policy", "_guard_case_for"),
    ("pm_engine.domain.git_policy", "_git_guard_stop_reason"),
    ("pm_engine.domain.git_policy", "_git_grant_forgery_in_command"),
    ("pm_engine.domain.git_policy", "_tool_input_strings"),
    ("pm_engine.domain.git_policy", "_strongest_git_guard_judgment"),
    ("pm_engine.domain.session_identity", "session_task"),
    ("pm_engine.cli.hooks", "_check_type"),
    ("pm_engine.cli.hooks", "_check_shell"),
)
SEEN: dict = {}
SKIPPED: dict = {}


class Skip(Exception):
    """JSON 으로 옮길 수 없는 인자."""


def encode(value):
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, PurePath):
        return str(value)
    if isinstance(value, tuple) and hasattr(value, "_fields"):
        return [encode(getattr(value, field)) for field in value._fields]
    if isinstance(value, (list, tuple)):
        return [encode(item) for item in value]
    if isinstance(value, (set, frozenset)):
        return sorted((encode(item) for item in value), key=lambda item: json.dumps(item, ensure_ascii=False))
    if isinstance(value, dict):
        return {str(key): encode(item) for key, item in value.items()}
    if isinstance(value, type):
        return ["type", "None" if value is type(None) else value.__name__]
    if callable(value):
        # 형태 판정의 `runner`(쓰지 않는 인자) 같은 함수 값.
        return None
    raise Skip


def wrap(name, original):
    signature = inspect.signature(original)

    def wrapper(*args, **kwargs):
        try:
            bound = signature.bind(*args, **kwargs)
            bound.apply_defaults()
            key = json.dumps([name, [encode(value) for value in bound.arguments.values()]], ensure_ascii=False)
            SEEN.setdefault(key, None)
        except Skip:
            SKIPPED[name] = SKIPPED.get(name, 0) + 1
        return original(*args, **kwargs)
    wrapper.__wrapped_original__ = original
    return wrapper


def swap_everywhere(original, wrapped):
    """이미 실린 엔진 모듈이 잡아 둔 함수 값(모듈 속성, 모듈 수준 dict·tuple 값)을 감싼 함수로 바꾼다."""
    for module_name, module in list(sys.modules.items()):
        if not module_name.startswith("pm_engine") or module is None:
            continue
        for attribute, value in list(vars(module).items()):
            if value is original:
                setattr(module, attribute, wrapped)
            elif isinstance(value, dict):
                for key, item in list(value.items()):
                    if item is original:
                        value[key] = wrapped


def pytest_configure(config):
    if TOOLS_DIR not in sys.path:
        sys.path.insert(0, TOOLS_DIR)
    import importlib
    for module_path, name in TARGETS:
        module = importlib.import_module(module_path)
        original = getattr(module, name)
        wrapped = wrap(name, original)
        setattr(module, name, wrapped)
        swap_everywhere(original, wrapped)


def pytest_unconfigure(config):
    rows = [json.loads(key) for key in SEEN]
    Path(os.environ[OUT_VARIABLE]).write_text(json.dumps({"rows": rows, "skipped": SKIPPED}, ensure_ascii=False),
                                              encoding="utf-8", newline="\n")
