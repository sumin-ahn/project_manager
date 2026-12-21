# Linux/macOS 환경 명령 문법

부트스트랩이 `현재 환경: linux` 또는 `현재 환경: macos`를 표시할 때 이 문서를 따른다. 이 판정은
실제 셸 감지가 아니라 POSIX 계열 OS에서 쓰는 안전한 표기 정책이다.

## 실행 파일 자리

문서의 명령은 모두 `pm <명령>` 한 꼴로 적는다. 이 경로는 PM 홈 뿌리 기준이다.

## 명령 연결과 facade

Linux/macOS 표기 정책은 and-if(`&&`) 연결을 허용한다. 현재 부트스트랩 카드의 실행 행은 각기 단일
명령이라 연결을 새로 합성하지 않는다. `./pm-config.sh`와 `./pm-update.sh`는 bash facade이며,
Windows PowerShell/cmd의 `.\pm-config.cmd`와 `.\pm-update.cmd` 대응은 Windows 안내를 따른다.

## 인코딩

엔진은 실행 파일 하나이고 출력을 UTF-8 로 쓰므로 환경 변수 없이 호출한다.

## 출하 경로

파생 목적지와 OpenCode 평면 command의 상대 링크 계약은 `environment-windows.md`의
"출하 경로" 절을 단일 진실로 따른다.
