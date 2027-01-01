# SESSION_STATE — 作業の引き継ぎメモ

> 圧縮・再開のあとに Claude が最初に読むファイル。会話の全文は書かない。
> 完了した細かい話は消して、決定事項と未完了を優先して残す。

## 現在の作業目的
- 利用者の方針(2027-01-01): **現場の試験を待たず、現場に触らずにできることを全部進める。** 「実機待ち」は台帳に書くだけで止まらない。
- 既定ブランチ(claude/pensive-keller-gkodmu・1.4.x)は Python に戻せる形で残す。**Python を取り除いた版はブランチ `rust-only`(2.0.0)**。既定に入れるのは利用者の返事のあと。
- 両方の版の zip を Actions で作る(既定 = CoilPackingTools-trial、rust-only = CoilPackingTools-rust-only)。以後の直しは両方へ。
- 残りが利用者の現場での確かめだけになったら止まる。報告は「できたこと・残りの確認項目(1行ずつ)・zip のある Actions の URL」だけ。

## 未完了の作業
- **現場に触らずにできることは全部終わった(2027-01-01)。** 残りは利用者が現場で確かめること(台帳7章「実機待ち」)。返事を待つ。
- 合格した最新の回: 既定 1.4.6 = Windows #205・Linux #69(zip: actions/runs/53103168764)/ rust-only 2.0.0 = Windows #207・Linux #71(zip: actions/runs/53106994761)。
- 返事が「問題なし」なら、rust-only を既定ブランチへ入れる(利用者の返事の前には入れない)。

## 重要な仕様・設計上の決定
- 返答は必ず日本語。パスワードの値・作業者名・納入先は、リポジトリ・文書・ログ・報告に一切書かない。モデル名もリポジトリに書かない。
- PR は頼まれたときだけ。強制 push・履歴の書き換えはしない。ほかのリポジトリは変えない。現場の版の入れ替えはしない。
- 読めない≠無い。第1→第2パスは「届くが3回とも無い」ときだけ。Access は cscript 経由のまま。
- rust-only の確かめ方: `tools/rust_routes.py --before <既定の木>`(並べ比べ)・`tools/carry.js`(データの引き継ぎ・Python なし)・`tools/check_trial.py`(一式の欠け)。
- 見本や試験を都合よく変えない。違いは原因を調べて台帳(docs/Rust移行台帳.md)の7章に書く。

## 発生した不具合と解決状況
- `--only alternate` / `multitab` / `idle` の単独実行は落ちる(試験側の制約・通しの1本で確かめる)。

## 次に実行する作業
- 現場の結果を聞いて、不具合があれば両方のブランチで直す。1.2.83 以前へ戻すときは launcher_check.bat・launcher_stop.bat を消す。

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
