# SESSION_STATE — 作業の引き継ぎメモ

> 圧縮・再開のあとに Claude が最初に読むファイル。会話の全文は書かない。
> 完了した細かい話は消して、決定事項と未完了を優先して残す。

## 現在の作業目的
- 利用者の依頼(2026-12-29): ①Windows の最終確認を合格まで直す・「試しに起動.bat」の日本語表示を確かめる ②before-rust-stage1 ブランチと戻し方
  ③土1〜土5 と 資1 を Rust で作る(src-tauri/biz。**画面につながない**。Python の答えを見本に全件照合。資1 は VBA 実績とも)。
  ③が終わったら、試験の結果と「実機待ち」を短く報告(全体像はアーティファクト)。画面への切り替え(明1〜)は頼まれてから。
- 台帳の区切りと順番の案は承認ずみ。Python と VBA の答えが違う所は直さず報告。同じ表へ Python と Rust の両方から書かない。

## 完了した作業
- ② before-rust-stage1(d307cd7)送信ずみ・docs/ランチャー連携.md に戻し方。
- ③のうち 土1・資1(8b87c18)、土2・土3(5f10e51)。見本は tools/rust_golden.py(--check / --many)、試験は src-tauri/biz/tests。

## 未完了の作業
- ① CI: 2adf658 以降の Windows(trial.py が exe に書き先を渡す直し・日本語表示の確かめ)と Linux(大きい照合)を合格まで。
- ③ 土4(logs/incidents/log_distribution)・土5(local_settings/dist_settings/user_settings/admin_password/shared_settings の読み・security/app_config)。
- 終わったら docs/Rust移行台帳.md の状態を更新。
- 実機待ち: 本物のランチャーから起動・確認・停止、ラインPCの共有と ACE、実プリンターの位置、日本語名の exe を Start.vbs から起動、
  日本語版 Windows での「試しに起動.bat」の見た目、共有が遅いときの起動。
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
- 日時: 2026-12-29 04:24:03 / 圧縮: auto / ブランチ: claude/pensive-keller-gkodmu

未コミットの変更:
```
M .claude/SESSION_STATE.md
 M src-tauri/Cargo.lock
 M src-tauri/Cargo.toml
?? src-tauri/biz/
?? tools/rust_golden.py
```
直近のコミット:
```
b0190b9 統合 1.3.0 / 梱包明細 0.13.50 / ペナラベル 1.5.63 / 資材計算 0.2.43: 第1段(入口を exe 1つに・連携契約 v1)の版・変更履歴
23f71d6 Windows の確かめの直し: Python の記録だけを読む・英語版 Windows の Start.vbs・起こす exe を渡す・履歴の試験の待ち
3edd162 取り込み中のロット検索の確かめがエラーになるのと、取り込み後に帯の日時が出ないのを直す(1.3.0 の作業中に入れた不具合)
62a45fc 第2段: Rust 移行台帳を作る(コードは変えない)。試しの起動の確認用の道で写しを作らない・README から新しい文書へつなぐ
16166c7 第1段(途中): 文書を新しい入口・停止・早い準備完了に合わせる。本体のフォルダを探す深さを足す
ef161be 第1段(途中): 配布は exe を必須に。Windows の Actions で契約の確認・ランチャーの手順・試しの一式・ブラウザ版の画面を確かめる
da00686 第1段(途中): 入口を外枠 exe 1つに。窓もブラウザ版も同じ Router・Python はポートを開かない
7e3bda2 SESSION_STATE: 第1段の実装に入る(照合の決定を記録)
```
<!-- AUTO:GIT END -->
