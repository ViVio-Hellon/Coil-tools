@echo off
rem  --- keep this file in CP932 (Shift-JIS) with CRLF line endings ---
chcp 932 >nul 2>&1
rem  コイル梱包ツール  終了の入口(ランチャー用)。0 = 止めた / 3 = 処理中・未保存なので止めなかった / 1 = 失敗。--force で強制
rem  中身は exe の呼び出しだけ。exe の終了コードをそのまま返す(質問も一時停止もしない。連携契約 v1 §8)
setlocal
set "EXE=%~dp0コイル梱包ツール.exe"
if not exist "%EXE%" set "EXE=%~dp0CoilPackingTools.exe"
if not exist "%EXE%" (
    echo コイル梱包ツール.exe が見つかりません: "%~dp0"
    exit /b 1
)
start "" /b /wait "%EXE%" --stop %*
exit /b %errorlevel%
