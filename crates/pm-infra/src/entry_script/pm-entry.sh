#!/bin/sh
# PM 진입 스크립트 — 엔진(pm)이 쓰는 파일이다. 고치지 않는다(pm update 가 새 판 본문으로 바꾼다).
# .project_manager/bin/pm 을 이 홈의 고정 판(.project_manager/engine.pin)과 맞춘 뒤
# `pm --home <이 폴더> @SUB@ <인자…>` 로 넘긴다. 실행 파일이 없거나 판이 다르면 고정 판을 받는다(묻지 않는다).
set -eu
sub=@SUB@
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
pin="$here/.project_manager/engine.pin"
bin_dir="$here/.project_manager/bin"
fail() { printf '[중단] %s\n' "$*" >&2; exit 1; }
os=$(uname -s) arch=$(uname -m) exe='' target=''
case $os/$arch in
    Linux/x86_64|Linux/amd64) target=x86_64-unknown-linux-musl ;;
    MINGW*/x86_64|MSYS*/x86_64|CYGWIN*/x86_64) target=x86_64-pc-windows-msvc exe=.exe ;;
esac
pm="$bin_dir/pm$exe"
if [ "$sub" = update ] && [ -x "$pm" ]; then
    exec "$pm" --home "$here" update "$@"
fi
[ -f "$pin" ] || fail "판 고정 파일이 없다: $pin"
cr=$(printf '\r')
version='' commit='' release=''
while IFS='=' read -r key value || [ -n "$key" ]; do
    value=${value%"$cr"}
    case $key in
        version) version=$value ;;
        commit) commit=$value ;;
        release) release=$value ;;
    esac
done < "$pin"
[ -n "$version" ] && [ -n "$commit" ] || fail "판 고정 파일에 version·commit 줄이 없다: $pin"
want="pm $version ($commit)"
if [ -x "$pm" ] && [ "$("$pm" --version 2>/dev/null || true)" = "$want" ]; then
    exec "$pm" --home "$here" "$sub" "$@"
fi
[ -n "$target" ] || fail "이 OS·아키텍처($os $arch)용 pm 은 릴리즈에 없다 — $want 을 빌드해 $pm 에 둔다"
asset="pm-$target$exe"
[ -n "$release" ] || fail "판 고정에 받을 곳(release)이 없다(개발 판 고정) — $want 을 빌드해 $pm 에 둔다"
bad_release="판 고정 파일 꼴이 틀렸다: $pin (release 값 '$release' 이 맞지 않는다 — https:// 나 file:// 주소이고 영문자·숫자와 ._~/:@+=,- 만 쓰며 / 로 끝나지 않는다)"
case $release in
    https://?*|file://?*) ;;
    *) fail "$bad_release" ;;
esac
case $release in
    */|*[!ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._~/:@+=,-]*) fail "$bad_release" ;;
esac
base="$release/download/$version"
command -v curl >/dev/null 2>&1 || fail "curl 을 찾지 못했다 — curl 을 설치하거나 $base/$asset 을 받아 $pm 에 둔다"
if command -v sha256sum >/dev/null 2>&1; then hasher='sha256sum'
elif command -v shasum >/dev/null 2>&1; then hasher='shasum -a 256'
else fail "sha256sum·shasum 이 없어 받은 파일을 확인하지 못한다"; fi
mkdir -p "$bin_dir"
part="$bin_dir/.pm-fetch-$$"
trap 'rm -f "$part.sums" "$part$exe"' EXIT
trap 'exit 130' INT
fetch() {
    rc=0
    curl -q --fail --location --silent --show-error --proto =https,file --proto-redir =https \
        --connect-timeout 30 --speed-limit 1024 --speed-time 60 --output "$2" "$1" || rc=$?
    [ "$rc" -eq 0 ] && return 0
    [ "$rc" -le 128 ] || exit "$rc"
    fail "받지 못했다: $1 (curl 종료 코드 $rc) — 릴리즈에 없는 판(개발 판)이면 $want 을 빌드해 $pm 에 둔다"
}
fetch "$base/SHA256SUMS" "$part.sums"
expect='' found=0
while read -r sum name || [ -n "$sum" ]; do
    name=${name%"$cr"}
    if [ "$name" = "$asset" ] || [ "$name" = "*$asset" ]; then found=$((found + 1)); expect=$sum; fi
done < "$part.sums"
[ "$found" -eq 1 ] && [ ${#expect} -eq 64 ] || fail "SHA256SUMS 에 $asset 줄이 하나가 아니다: $base/SHA256SUMS"
fetch "$base/$asset" "$part$exe"
got=$($hasher "$part$exe")
got=${got%% *}
[ "$got" = "$expect" ] || fail "받은 $asset 의 sha256($got)이 SHA256SUMS($expect)와 다르다"
chmod +x "$part$exe"
have=$("$part$exe" --version 2>/dev/null || true)
[ "$have" = "$want" ] || fail "받은 실행 파일이 고정 판과 다르다(받은 것: ${have:-판 없음}, 고정: $want)"
if [ -n "$exe" ] && [ -e "$pm" ]; then
    mv -f "$pm" "$bin_dir/pm.old-$$$exe" || fail "$pm 을 옮기지 못했다 — 돌고 있는 pm 을 끝내고 다시 실행한다"
fi
mv -f "$part$exe" "$pm"
trap - EXIT INT
rm -f "$part.sums"
exec "$pm" --home "$here" "$sub" "$@"
