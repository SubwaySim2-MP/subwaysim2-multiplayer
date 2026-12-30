@echo off
rem Builds a mod's release pak in the SubwaySim 2 modding kit.
rem
rem   tools\BuildMod.bat                                 SWS2_Multiplayer
rem   tools\BuildMod.bat SWS2_MultiplayerServerExport
rem
rem Needs the kit with this repository's mods linked into it (README, "Building the mods")
rem and MODDING_KIT set to the kit's folder, here or in tools\BuildMod.local.bat (not in git).
rem The pak ends up in the kit's Output folder. Set NO_PAUSE to run it without the key press.
rem
rem Adapted from the kit's Binaries\Win64\BuildMod.bat. The difference that matters: the
rem cook runs with -NoGameAlwaysCook. The kit's SubwaySim2_Modding plugin asks for all of its
rem content to be cooked, which put 155 MB of shared assets into every mod's pak. With the
rem switch a pak holds the mod's own content and what that content refers to.
setlocal

set "DLC_NAME=%~1"
if "%DLC_NAME%"=="" set "DLC_NAME=SWS2_Multiplayer"
set "SOURCE=%~dp0..\mods\%DLC_NAME%"
set "OUTPUT_PAK="
set SUCCESS=0

if not exist "%SOURCE%\%DLC_NAME%.uplugin" echo There is no mod "%DLC_NAME%" in mods\.& goto :done
if exist "%~dp0BuildMod.local.bat" call "%~dp0BuildMod.local.bat"
if not defined MODDING_KIT echo Set MODDING_KIT to the folder of the modding kit, the one with SubwaySim2.uproject.& goto :done
if not defined ENGINE_ROOT set "ENGINE_ROOT=C:\Program Files\Epic Games\UE_5.7"
set "PROJECT=%MODDING_KIT%\SubwaySim2.uproject"
set "PLUGIN=%MODDING_KIT%\Plugins\SubwaySim_Extern\%DLC_NAME%"
if not exist "%PROJECT%" echo No SubwaySim2.uproject in "%MODDING_KIT%".& goto :done
if not exist "%ENGINE_ROOT%\Engine\Build\BatchFiles\RunUAT.bat" echo No engine in "%ENGINE_ROOT%": set ENGINE_ROOT.& goto :done
if not exist "%PLUGIN%\%DLC_NAME%.uplugin" echo "%DLC_NAME%" is not linked into the kit, see README, "Building the mods".& goto :done

rem the pak's version, which the game reads from its file name: "Version" in the .uplugin
if not defined PAK_VERSION for /f "usebackq delims=" %%V in (`powershell -NoProfile -Command "(Get-Content -Raw -LiteralPath $env:SOURCE\$env:DLC_NAME.uplugin | ConvertFrom-Json).Version"`) do set "PAK_VERSION=%%V"
if not defined PAK_VERSION echo No "Version" in %DLC_NAME%.uplugin.& goto :done
set "OUTPUT_PAK=%MODDING_KIT%\Output\%DLC_NAME%_v%PAK_VERSION%.pak"

cd /d "%MODDING_KIT%"

rem assets left in temporary mount points would be missing from the pak
set DANGLING_ASSETS=0
for /r "%MODDING_KIT%\Mount" %%F in (*) do if not exist "%%F\" echo %%F& set DANGLING_ASSETS=1
if %DANGLING_ASSETS% equ 1 echo Move the assets above into your mod's plugin, or remove them.& goto :done

echo === Building "%DLC_NAME%" v%PAK_VERSION% with "%ENGINE_ROOT%"...

rem nothing from an earlier build (PLUGIN is a link into this repository: only generated folders)
call :clean
if exist "%OUTPUT_PAK%" del "%OUTPUT_PAK%"

rem import the Lua scripts as assets
"%MODDING_KIT%\Binaries\Win64\LuaImportSettings.exe"
"%ENGINE_ROOT%\Engine\Binaries\Win64\UnrealEditor-Cmd.exe" "%PROJECT%" -run=ImportAssets -AllowCommandletRendering -nosourcecontrol -replaceexisting -unattended -importSettings="%MODDING_KIT%\Plugins\UnrealLuaJIT\luaImport.json"
if not exist "%PLUGIN%\Content\Lua\mod.uasset" echo The Lua scripts were not imported.& goto :cleanup

rem cook
call "%ENGINE_ROOT%\Engine\Build\BatchFiles\RunUAT.bat" BuildCookRun -project="%PROJECT%" -platform=Win64 -configuration=Shipping -build -skipbuild -cook -stage -dlcname=%DLC_NAME% -basedonreleaseversion=1.0 -DLCIncludeEngineContent -AdditionalCookerOptions="-NoGameAlwaysCook"
if errorlevel 1 goto :cleanup

rem package
call "%ENGINE_ROOT%\Engine\Build\BatchFiles\RunUAT.bat" BuildCookRun -project="%PROJECT%" -platform=Win64 -configuration=Shipping -build -skipbuild -cook -skipcook -stage -skipstage -pak -package -archive -archivedirectory="%MODDING_KIT%\Output" -dlcname=%DLC_NAME% -basedonreleaseversion=1.0 -DLCIncludeEngineContent
if errorlevel 1 goto :cleanup

set "ARCHIVE_PAK=%MODDING_KIT%\Output\Windows\SubwaySim2\Plugins\SubwaySim_Extern\%DLC_NAME%\Content\Paks\Windows\%DLC_NAME%SubwaySim2-Windows.pak"
if not exist "%ARCHIVE_PAK%" goto :cleanup
move "%ARCHIVE_PAK%" "%OUTPUT_PAK%" >nul
if exist "%OUTPUT_PAK%" set SUCCESS=1

:cleanup
call :clean
if exist "%MODDING_KIT%\Plugins\UnrealLuaJIT\luaImport.json" del "%MODDING_KIT%\Plugins\UnrealLuaJIT\luaImport.json"

:done
echo:
if %SUCCESS% equ 0 echo === Error while building "%DLC_NAME%". ===
if %SUCCESS% equ 1 for %%F in ("%OUTPUT_PAK%") do echo === Built "%%~fF", %%~zF bytes ===
echo:
if not defined NO_PAUSE pause
if %SUCCESS% equ 0 exit /b 1
exit /b 0

:clean
if exist "%MODDING_KIT%\Output\Windows" rmdir /s /q "%MODDING_KIT%\Output\Windows"
if exist "%PLUGIN%\Content\Lua" rmdir /s /q "%PLUGIN%\Content\Lua"
if exist "%PLUGIN%\Saved" rmdir /s /q "%PLUGIN%\Saved"
exit /b 0
