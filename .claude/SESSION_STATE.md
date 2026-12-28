# SESSION_STATE — 作業の引き継ぎメモ

> 圧縮・再開のあとに Claude が最初に読むファイル。会話の全文は書かない。
> 完了した細かい話は消して、決定事項と未完了を優先して残す。

## 現在の作業目的
- 「指示3」Coil-tools を連携契約 v1 に合わせ、段階的に全部 Rust へ移す。照合は承認済み。**第1段を実装中**(途中で止まらず最後まで)。
  合格したら続けて第2段(docs/Rust移行台帳.md。コードは変えない)まで進め、短く報告して止まる。

## 完了した作業(直近のみ・古いものは消す)
- 1.2.83 第1パスは3回見てから「無い」と決める(common/source_db.locate)。届かない・読めないときはすぐ第2パスへ移らない
  (取り込みは手元を保つ、ロット引きは前に写した第1パスの中身 → 無ければ第2パスで引いて知らせる)。E2E 240/240。
- 1.2.82 梱包明細「見つかりません」表示をロット検索のたびにリセット。
- 圧縮対策(SESSION_STATE.md + PreCompact/SessionStart hook)導入済み。再開時の読み込みを確認済み。

## 未完了の作業(利用者の決定つき)
- 8: 未保存・処理中なら --stop は画面に確認を出さず 3。人が stop.bat で 3 を受けたら理由を見せ「強制終了しますか (Y/N)」(既定 N)、
  Y だけ --stop --force。キーを押せない状態なら質問せず 3。launcher_stop.bat は質問しない。
- 10: 管理者以外停止モード中、ふつうの --stop は 3 と理由1行で断る。--force は控えを残してから止める。控えを残せなければ止めず 1 と理由。
- 12: 違う版の立て直しは残す。古い版が処理中か未保存なら止めず ready(reused:true)。 16: 人用 stop.bat の pause は残す。
- 18: 表3分・裏12時間。原本はランチャー側で直す(触らない)。
- 追加: 準備中は10秒ごと以内に progress(message に今していること)。取り込みを待たずに業務画面を開けるなら先に ready を出し、
  取り込み中を画面に出す形を優先(古いデータの恐れでできないなら理由を報告)。いまの Python 版ランチャーからの起動が今より悪くならないこと。
- 進め方: 画面を押して動かす試験を Windows の Actions で自動。試す zip は「試しに起動.bat」ダブルクリックだけ、設定・データは写し。
  contract_check.ps1 を -Strict・-Modes 省略で Actions で通す。取り替える直前のコミットにタグ。現場の版の入れ替えはしない。
- 止まるのは、操作・データの形・保存先・今ある機能が照合の報告より変わるときだけ。
- 終わりの報告: 使う人から見て変わること / 試験の結果 / 実機待ち / 台帳の区切り方の案。

## 重要な仕様・設計上の決定
- 返答は必ず日本語。
- パスワードの値はリポジトリ・文書・コードに一切書かない(管理パスワードは明細側に一本化済み)。
- リポジトリにモデル名を書かない。PR は頼まれたときだけ。
- 開発ブランチ: claude/pensive-keller-gkodmu。push 先は ViVio-Hellon/coil-tools。
- 版上げはローカルの E2E 全通過のあと。E2E 実行中はファイルを編集しない。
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

## 変更したファイル(直近の作業分)
- common/source_db.py, common/source_copy.py, modules/packing_details/meisai/{data_sync,lot_lookup}.py,
  modules/packing_material_calculation/coil_tool/data_sync.py, 試験 test_first_path_three_tries.py ほか, 版・文書

## 次に実行する作業
- 上の5件の答えを受けて第1段を実装する。落とし穴:
  bridge.rs の call は合言葉を自動で付け、main.rs の handle は Host を app.localhost にする → ブラウザ版(Axum)ではしない /
  health の pid を exe に変えるなら心拍・画面の server_pid(app.py・明細)も同時に / BRIDGE の印は「窓」と「中継」を分ける /
  戻すときは launcher_check.bat・launcher_stop.bat を消す(1.2.83 の exe は引数を読まず窓が開く)
- 見本は all-lines-graph-analysis 66825d5、excel-layout-csv-converter 32025eb、python-business-tools-launcher の contract/(読むだけ)。

<!-- AUTO:GIT START (圧縮のたびに hook が書き換える。手で書かない) -->
## 自動記録(最後の圧縮の直前)
- 日時: 2026-12-28 07:27:31 / 圧縮: auto / ブランチ: claude/pensive-keller-gkodmu

未コミットの変更:
```
M .claude/SESSION_STATE.md
 M Start.vbs
 M app.py
 M boot_server.py
 M bridge.py
 M common/idle_exit.py
 M common/stop_keep.py
 M modules/packing_details/__init__.py
 M modules/packing_details/app/routes/health.py
 M modules/packing_details/app/routes/meisai.py
 M modules/packing_details/app/static/js/meisai.js
 M modules/packing_details/meisai/data_sync.py
 M modules/packing_material_calculation/__init__.py
 M modules/packing_material_calculation/app/static/js/core.js
 M modules/packing_pena_label/app/routes/api.py
 M modules/packing_pena_label/app/routes/pages.py
 M server.py
 M src-tauri/Cargo.lock
 M src-tauri/Cargo.toml
RM src-tauri/src/bridge.rs -> src-tauri/core/src/bridge.rs
RM src-tauri/src/pages.rs -> src-tauri/core/src/pages.rs
 M src-tauri/src/main.rs
 M start.bat
 M start_app.py
 M static/js/shell.js
 M stop.bat
 M templates/base.html
 M tests/test_bridge.py
 M tests/test_desktop.py
 M tests/test_launch_files.py
 M tests/test_remote_stop.py
 M tools/e2e_scenarios.py
 M tools/smoke_shell.py
?? common/control_state.py
?? common/shell.py
?? launcher_check.bat
?? launcher_stop.bat
?? src-tauri/core/Cargo.toml
?? src-tauri/core/src/bin/
?? src-tauri/core/src/cli.rs
... ほか 13 件
```
直近のコミット:
```
7e3bda2 SESSION_STATE: 第1段の実装に入る(照合の決定を記録)
d307cd7 SESSION_STATE: 指示3 第1段の照合を報告、利用者の答え待ち
715344a SESSION_STATE: 1.2.83 の CI 結果
1d24dd4 統合 1.2.83 / 梱包明細 0.13.49 / 資材計算 0.2.42: 第1パスを3回見てから第2パスへ(38a4e2f)の版・変更履歴
38a4e2f 第1パスは3回見てから「無い」と決める。届かない・読めないときはすぐ第2パスへ移らない
fd4d6b3 Claude Code: 圧縮前後の作業状態引き継ぎ(SESSION_STATE.md と PreCompact/SessionStart hook)
3c69d70 CI: ブラウザ版の通し試験の画面の写真は、落ちたときだけ残す
934dbe8 統合 1.2.82 / 梱包明細 0.13.48: ロットを引き直すとき、前の知らせ・前のロットの表示を残さない
```
<!-- AUTO:GIT END -->
