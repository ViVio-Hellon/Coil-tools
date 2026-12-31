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

## 未完了の作業
- 順番: 明1・統1 → 明2 → 明3 → 明4 → 明5 → ペ2 → ペ1 → ペ3 → ペ4 → 資2 → 資3 → 資4 → 統3 → 統2 → 撤1(利用者の返事のあと)。進み具合は台帳の3章。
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
- 日時: 2026-12-31 04:42:55 / 圧縮: auto / ブランチ: claude/pensive-keller-gkodmu

未コミットの変更:
```
M src-tauri/core/src/cli.rs
 M src-tauri/core/src/control.rs
 M src-tauri/core/src/router.rs
 M tools/check_windows.py
```
直近のコミット:
```
9cd642c 台帳と引き継ぎの更新(土1〜土5・資1 の部品は完了。Windows・Linux の確認に合格)
a4f5efa Windows の確かめの直し: 見本の比べ方(行の終わり・道具の行番号)、試しの確かめは開いたブラウザの画面から引き継いでからロットを引く
deee3aa Rust の土台(土4 ログ・エラーの記録・配布設定、土5 設定・管理パスワードの照合)。Python の答えと全件同じことを試験で確かめる(画面にはつないでいない)
76795ef 見本を Python の版によらず同じにする(単精度に入らない値)。試しの確かめは画面を名乗ってからロットを引く
5f10e51 Rust の土台(土2 取り込み元の読み方・土3 手元DB と記録ファイル)。Python の答えと全件同じことを試験で確かめる(画面にはつないでいない)
2adf658 試しに起動.bat --status/--stop の答えの行が Windows で出ないのを直す(窓用の exe に書き先を渡す)
8b87c18 Rust の土台(土1 丸め・文字)と 資1 員数の計算。Python の答えと VBA の実績に全件同じことを試験で確かめる(画面にはつないでいない)
9aac165 戻し方を文書に書く(before-rust-stage1)。「試しに起動.bat」が日本語版の Windows の文字コードで化けないかを窓の文字で確かめる
```
<!-- AUTO:GIT END -->
