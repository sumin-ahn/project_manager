이 PC 에 project_manager vX.Y.Z 의 관리자 앱(프로젝트 관리 창)만 설치한다. PM 홈은 만들지 않는다. 지원은 Linux x86_64(Ubuntu 22.04 이상)와 Windows x86_64 다. 그 밖이면 멈추고 알린다.
1. https://github.com/sumin-ahn/project_manager/blob/vX.Y.Z/ADOPT.md 의 설치 1번(이 PC 에 pm 설치)만 한다.
2. pm desktop 을 실행한다. 같은 판의 앱을 받아 sha256 을 맞춘 뒤 띄운다. 다른 길로 받거나 확인을 건너뛰지 않는다.
3. 종료 코드가 3 이면 출력의 설치 명령을 사용자에게 넘기고, 사용자가 설치를 끝내면 같은 명령을 다시 실행한다. sudo 를 실행하지 않고 파일을 지우지 않는다.
4. 0 이면 관리자 창을 띄웠다는 줄을 그대로 보고하고, 다음부터 pm desktop 으로 띄운다고 알린다. 실패하면 우회하지 않고 출력을 그대로 보고한다.
