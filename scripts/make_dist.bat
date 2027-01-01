@echo off
rem  --- keep this file in CP932 (Shift-JIS) with CRLF line endings ---
chcp 932 >nul 2>&1
rem ===================================================================
rem  配布用フォルダを作る(アプリの隣に「機側用統合_VER版\機側ツール」)
rem
rem      --out D:\配布\今回    置き場所を指定
rem      --zip                zip も作る
rem      --no-settings        配布設定を入れない
rem      --force              前に作った配布用フォルダを消して作り直す
rem      --exe D:\受け取り\CoilPackingTools.exe   入れる exe を指定
rem  ペナラベルの設定画面の「配布設定」からも同じことができます。
rem ===================================================================
setlocal
set "EXE=%~dp0..\コイル梱包ツール.exe"
if not exist "%EXE%" set "EXE=%~dp0..\CoilPackingTools.exe"
if not exist "%EXE%" (
    echo コイル梱包ツール.exe が見つかりません: "%~dp0.."
    pause
    exit /b 1
)
start "" /b /wait "%EXE%" --make-dist %*
set "CODE=%errorlevel%"
pause
endlocal & exit /b %CODE%
