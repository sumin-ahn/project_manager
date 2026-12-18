@echo off
rem PM entry script - written by the engine (pm). Do not edit; pm update rewrites it.
rem Keeps .project_manager\bin\pm.exe at the version pinned in .project_manager\engine.pin
rem (downloads it when missing or different, without asking), then runs: pm --home <here> @SUB@ <args>
setlocal EnableExtensions DisableDelayedExpansion
set "sub=@SUB@"
set "here=%~dp0."
set "pin=%~dp0.project_manager\engine.pin"
set "bin=%~dp0.project_manager\bin"
set "pm=%~dp0.project_manager\bin\pm.exe"
if /i "%sub%"=="update" if exist "%pm%" goto run
if not exist "%pin%" goto no_pin
set "version="
set "commit="
set "release="
for /f "usebackq eol=# tokens=1,* delims==" %%a in ("%pin%") do (
  if "%%a"=="version" set "version=%%b"
  if "%%a"=="commit" set "commit=%%b"
  if "%%a"=="release" set "release=%%b"
)
if not defined version goto bad_pin
if not defined commit goto bad_pin
rem version and commit: only v, digits and . / digits and a-f (a value must not become a command below)
set "pin_ok=1"
setlocal EnableDelayedExpansion
for /f "delims=v0123456789." %%x in ("v!version!") do set "pin_ok="
for /f "delims=0123456789abcdef" %%x in ("0!commit!") do set "pin_ok="
endlocal & set "pin_ok=%pin_ok%"
if not defined pin_ok goto bad_pin_value
set "want=pm %version% (%commit%)"
set "have="
if exist "%pm%" for /f "usebackq delims=" %%v in (`call "%pm%" --version 2^>nul`) do set "have=%%v"
if "%have%"=="%want%" goto run
set "arch=%PROCESSOR_ARCHITECTURE%"
if defined PROCESSOR_ARCHITEW6432 set "arch=%PROCESSOR_ARCHITEW6432%"
if /i not "%arch%"=="AMD64" goto no_target
if not defined release goto dev_pin
rem release: https:// or file:// address, letters, digits and ._~/:@+=,- only, no trailing /
set "release_ok="
setlocal EnableDelayedExpansion
set "ok="
if "!release:~0,8!"=="https://" if not "!release:~8!"=="" set "ok=1"
if "!release:~0,7!"=="file://" if not "!release:~7!"=="" set "ok=1"
if "!release:~-1!"=="/" set "ok="
for /f "delims=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._~/:@+=,-" %%x in ("h!release!") do set "ok="
endlocal & set "release_ok=%ok%"
if not defined release_ok goto bad_release
set "asset=pm-x86_64-pc-windows-msvc.exe"
set "base=%release%/download/%version%"
where curl.exe >nul 2>nul || goto no_curl
if not exist "%bin%" mkdir "%bin%"
set "part=%bin%\.pm-fetch-%RANDOM%%RANDOM%"
curl.exe -q --fail --location --silent --show-error --proto =https,file --proto-redir =https --connect-timeout 30 --speed-limit 1024 --speed-time 60 --output "%part%.sums" "%base%/SHA256SUMS"
if errorlevel 1 goto fetch_failed
set "expect="
set /a found=0
for /f "usebackq tokens=1,2" %%a in ("%part%.sums") do (
  if "%%b"=="%asset%" (set "expect=%%a" & set /a found+=1)
  if "%%b"=="*%asset%" (set "expect=%%a" & set /a found+=1)
)
if not "%found%"=="1" goto bad_sums
curl.exe -q --fail --location --silent --show-error --proto =https,file --proto-redir =https --connect-timeout 30 --speed-limit 1024 --speed-time 60 --output "%part%.exe" "%base%/%asset%"
if errorlevel 1 goto fetch_failed
set "got="
for /f "skip=1 delims=" %%h in ('certutil -hashfile "%part%.exe" SHA256') do if not defined got set "got=%%h"
set "got=%got: =%"
if /i not "%got%"=="%expect%" goto bad_hash
set "have="
for /f "usebackq delims=" %%v in (`call "%part%.exe" --version 2^>nul`) do set "have=%%v"
if not "%have%"=="%want%" goto bad_identity
if not exist "%pm%" goto place
move /y "%pm%" "%bin%\pm.old-%RANDOM%%RANDOM%.exe" >nul
if errorlevel 1 goto cannot_move
:place
move /y "%part%.exe" "%pm%" >nul
if errorlevel 1 goto cannot_move
del /q "%part%.sums" 2>nul
:run
"%pm%" --home "%here%" %sub% %*
exit /b %ERRORLEVEL%
:no_pin
>&2 echo [stop] pin file not found: "%pin%"
exit /b 1
:bad_pin
>&2 echo [stop] pin file has no version/commit line: "%pin%"
exit /b 1
:bad_pin_value
>&2 echo [stop] pin file has a bad version/commit value: "%pin%"
exit /b 1
:bad_release
>&2 echo [stop] pin file has a bad release value (https:// or file:// address with letters, digits and ._~/:@+=,- only): "%pin%"
exit /b 1
:no_target
>&2 echo [stop] no released pm for this architecture "%arch%". Build "%want%" and put it at "%pm%"
exit /b 1
:dev_pin
>&2 echo [stop] the pin has no release address (development pin). Build "%want%" and put it at "%pm%"
exit /b 1
:no_curl
>&2 echo [stop] curl.exe not found. Download "%base%/%asset%" and put it at "%pm%"
exit /b 1
:fetch_failed
>&2 echo [stop] download failed from "%base%". If this version is not released, build "%want%" and put it at "%pm%"
goto cleanup_fail
:bad_sums
>&2 echo [stop] SHA256SUMS does not have exactly one line for %asset%: "%base%/SHA256SUMS"
goto cleanup_fail
:bad_hash
>&2 echo [stop] sha256 of %asset% "%got%" differs from SHA256SUMS "%expect%"
goto cleanup_fail
:bad_identity
>&2 echo [stop] downloaded pm reports "%have%", pinned "%want%"
goto cleanup_fail
:cannot_move
>&2 echo [stop] could not replace "%pm%". Close the running pm and run again
goto cleanup_fail
:cleanup_fail
del /q "%part%.sums" "%part%.exe" 2>nul
exit /b 1
