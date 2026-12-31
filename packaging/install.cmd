@echo off
rem Installs the Dope plugins for the current user. No administrator needed.
rem   install.cmd [/uninstall]
setlocal
set "to=%LOCALAPPDATA%\Programs\Common\CLAP"
if /i "%~1"=="/uninstall" goto remove
if not exist "%~dp0Dope.clap" (
    echo Dope.clap is not next to this file. Unzip everything first.
    goto failed
)
if not exist "%to%" mkdir "%to%"
copy /y "%~dp0Dope.clap" "%to%\Dope.clap" >nul
if errorlevel 1 (
    echo Could not copy to %to%. Close your DAW and try again.
    goto failed
)
echo Installed the Dope plugins to %to%
echo Rescan plugins in your DAW to see them.
if not defined DOPE_QUIET pause
exit /b 0

:remove
if exist "%to%\Dope.clap" del "%to%\Dope.clap"
if exist "%to%\Dope.clap" (
    echo Could not remove it. Close your DAW and try again.
    goto failed
)
echo Removed the Dope plugins. Your presets are still in %APPDATA%\Dope\Presets
if not defined DOPE_QUIET pause
exit /b 0

:failed
if not defined DOPE_QUIET pause
exit /b 1
