# SESSION_STATE — 作業の引き継ぎメモ

> 圧縮・再開のあとに Claude が最初に読むファイル。会話の全文は書かない。
> 完了した細かい話は消して、決定事項と未完了を優先して残す。

## 現在の作業目的
- 利用者の依頼(2026-12-31): **修正の依頼を待たず、全部の業務機能を順番に Rust へ切り替える。** 決まりは docs/Rust移行台帳.md の1章(書き直し済み)。
  区切りごとに 見本→移植→Windows の Actions 合格→台帳・版上げ・push→確認を待たずに次へ。直しと切り替えは別のコミット。
- 止まって聞くのは: 仕様・既存データの形を変えないと進めない / 残りが現場の結果待ちと撤1だけ。
- 途切れるときの報告は4つだけ: 終わった区切り / 残っている区切り / 残っている Python の行数(試験を除く) / 決めてほしいこと。

## 完了した作業
- 土1〜土5・資1 の部品(src-tauri/biz)。before-switch(9cd642c)・before-rust-stage1(d307cd7)送信ずみ。
- `ready` が早すぎる問題の直し(Linux の窓版・ブラウザ版で20回ずつ 0。Windows は Actions で確かめる)。
- 切り替えずみ: 統1・明1〜明5・ペ1〜ペ4・資2〜資4・統2・統3・土4(1.4.0〜1.4.6)。画面とボタンの道は全部 Rust が答える。

## 未完了の作業
- 1.4.5・1.4.6 の Windows / Linux の Actions の合格を確かめる(落ちたら直す)。進み具合は台帳の3章・7章。
- **残りは撤1(Python を取り除く)だけ。利用者が現場で使って問題が無いと返事をしてから。** それまで Python の側は消さない。
- 実機待ち: 台帳の7章「実機待ち」。
- 決定: 未保存・処理中なら --stop は 3。stop.bat だけが Y/N(既定 N)。現場の版の入れ替えはしない。

## 重要な仕様・設計上の決定
- 返答は必ず日本語。
- パスワードの値はリポジトリ・文書・コードに一切書かない(管理パスワードは明細側に一本化済み)。
- リポジトリにモデル名を書かない。PR は頼まれたときだけ。
- 開発ブランチ: claude/pensive-keller-gkodmu。push 先は ViVio-Hellon/coil-tools。
- 版上げはローカルの E2E 全通過のあと。E2E は写しで回す。
- 版の書き換え箇所: config/app.json, src-tauri/tauri.conf.json, Cargo.toml, Cargo.lock, 各モジュールの版, docs(ツール文書 3 行目, README, 4M変化点, 変更履歴, 各モジュール変更履歴)。
- 読めない≠無い: 参照元が読めないときは手元のデータを消さない。
- 第1パス→第2パスは「届くが3回とも無い」ときだけ(1.2.83・現場の指示)。試験は各 tests/__init__.py で待ち0。
- E2E は約30分超かかる。timeout を付けずに回す(1700秒で切れた)。新しいコンテナでは requirements と playwright を入れ直す。
- Python は標準ライブラリだけ。ACE へは cscript 経由。
- pytest はモジュールごとに別プロセスで回す(同一プロセスだと干渉する)。

## 発生した不具合と解決状況
- 放置e の E2E フレーク → 離脱合図の二重送信で解決(1.2.79)。
- all-size の E2E フレーク → 入力途中の欄の引き継ぎで解決(1.2.81)。
- `--only alternate` / `multitab` 単独実行は 1.2.69 以降落ちる(試験側の制約・不具合ではない)。

## 次に実行する作業
- 上の未完了を順に。
- 1.2.83 以前へ戻すときは launcher_check.bat・launcher_stop.bat を消す(その exe は引数を読まず窓が開く)。
- 見本は all-lines-graph-analysis 66825d5、excel-layout-csv-converter 32025eb、python-business-tools-launcher の contract/(読むだけ)。

<!-- AUTO:GIT START (圧縮のたびに hook が書き換える。手で書かない) -->
## 自動記録(最後の圧縮の直前)
- 日時: 2027-01-01 04:19:54 / 圧縮: auto / ブランチ: claude/pensive-keller-gkodmu

未コミットの変更:
```
M .github/workflows/desktop-windows.yml
 M .github/workflows/e2e-linux.yml
 M src-tauri/biz/src/distribution.rs
 M src-tauri/biz/src/incidents.rs
 M src-tauri/biz/src/local_settings.rs
 M src-tauri/biz/src/log_distribution.rs
 M src-tauri/biz/src/logs.rs
 M src-tauri/biz/src/material/distribution.rs
 M src-tauri/biz/src/material/jobs.rs
 M src-tauri/biz/src/material/settings.rs
 M src-tauri/biz/src/pena/config.rs
 M src-tauri/biz/src/pena/distribution.rs
 M src-tauri/biz/src/pena/store.rs
 M src-tauri/biz/src/pyos.rs
 M src-tauri/biz/src/shared_lock.rs
 M src-tauri/biz/src/shared_settings.rs
 M src-tauri/biz/src/shared_store.rs
 M src-tauri/biz/src/shell/remote_stop.rs
 M src-tauri/biz/src/shell/stop_keep.rs
 M src-tauri/biz/src/slip_history.rs
 M src-tauri/biz/src/source_copy.rs
 M src-tauri/biz/src/source_db.rs
 M src-tauri/biz/src/user_settings.rs
 M src-tauri/core/src/features/details_settings.rs
 M tools/rust_routes.py
?? src-tauri/biz/tests/os_words.rs
?? "tools/trial/\346\211\213\351\240\206.md"
```
直近のコミット:
```
c926d23 直し: Windows で資材計算の帳票の改行と、記録の保存先の理由の文を Python と同じにする。並べ比べの残り秒のずれと、共有が切れる試験の競り合いを無くす
da29206 1.4.6 統2・統3・土4 を Rust へ切り替え(統合画面・自動終了・止めてよいかの判断・打ちかけの控え・ログの画面・管理者以外停止)。画面とボタンの道は全部 Rust が答える。設定で Python に戻せる
e87c298 直し: Windows の書き込み先の確かめと理由の文を Python と同じにする。並べ比べの時刻の変わり目のずれを無くす
ca43b49 1.4.5 資2・資3・資4 を Rust へ切り替え(資材計算の全部: 取り込み・計算・チェックリスト・発注票・帳票・マスタ管理・設定)。これで3機能の業務の処理は全部 Rust が答える。設定で Python に戻せる
029d5e9 直し: Windows でフォルダを作れないときの理由の文を Python と同じにする(明5 の書き出し先・記録の保存先)
abcc458 1.4.4 ペ3・ペ4 を Rust へ切り替え(ペナラベルの画面・計算・ラベル・印刷・設定)。ペナラベルは全部 Rust が答える。設定で Python に戻せる
81439c6 試験の直し: Windows がファイルを離す前に名前を変えて断られる件を、少し待って繰り返す
139c8a7 1.4.3 ペ1 を Rust へ切り替え(ペナラベルの資材重量のマスタ管理)。計算とラベルの部品(ペ2)も作った。設定で Python に戻せる
```
<!-- AUTO:GIT END -->
