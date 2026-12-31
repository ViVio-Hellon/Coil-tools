# Rust 移行台帳

最終目標は、コイル梱包ツールを全部 Rust にして、ラインPC の Python・Flask の有無に左右されなくすることです。
**全部の業務機能を、4章の順番で1区切りずつ切り替えます**(2026-12-31 に方針を変更。それまでは「直す用事のあった区切りから」)。
この台帳は、いま何が Python に残っているか、どの単位で切り替えるか、何をもって「同じ」と言うかを決めるものです。
切り替えを始める前の版は、ブランチ `before-switch`(9cd642c)に残してあります。

## 1. 切り替えの決まり

1. 振り分け(`src-tauri/core/src/router.rs`)は「Rust にある道は Rust、無ければ Python へ中継」。窓とブラウザ版で同じ
2. **作業状態の持ち主を2つにしない。** 下の表の「区切り」は、同じ状態(メモリ・手元DB の表)を読み書きする道をまとめたもの。区切りの中は一度に切り替える
3. **修正の依頼を待たずに、4章の順番で進める。** 作り終えた土台の部品は作り直さず、使う区切りで画面につなぐ
4. 1つの区切りの進め方
   1. いまの Python の答えを**見本**として固める(応答の本文・手元DB・CSV・帳票の HTML)
   2. Rust に移し、画面につなぐ
   3. 見本との比べ・画面の操作・連携契約の試験を Windows の Actions で通す
   4. この台帳に結果を書き、版を上げて push する
   5. 合格したら、確認を待たずに次の区切りへ。落ちたら、直してから進む
5. **Python と答えが違ったら、見本や試験を都合よく変えない。** 原因を調べ、Python の側の誤りと思うときは、いまの動きに合わせたうえで7章に記録する
6. **切り替えた機能は、設定で Python の処理に戻せる**(8章)。Python の側は、**利用者が現場で使って問題が無いと言うまで残す**(「1版だけ残して次の版で消す」はやめた)。取り除くのは最後の撤1で、利用者の返事のあと
7. app_id・保存先・DB の形・画面・計算の結果・帳票・印刷の位置は変えない。既存の機能を削らず、既存のデータを消さない。Access は cscript → VBScript → ADODB → ACE のまま(Rust から同じ `.vbs` を起こす)
8. 途中のどの版でも、ラインPC に追加の部品は要らない
9. 共有DB と実データを試験で書き換えない。**共有DB へ書く区切りは、試験用の DB で「途中で通信が切れる」「同じ物を2回送る」「2台が同時に書く」も確かめる**
10. パスワードの値や作業者名を、コード・文書・ログ・試験に書かない。現場の版の入れ替えは利用者が決める
11. 途中で修正の依頼が来たら、それを先に行う。直しと切り替えは別のコミットにする
12. 止まって聞くのは、仕様か既存のデータの形を変えないと進めないとき、または残りが現場の結果待ちと撤1だけになったとき。それ以外は自分で決めて、理由をここに書く

## 2. いまの大きさ(統合 1.3.0。試験を除く .py の行数)

| まとまり | 行数 | 主なもの |
|---|---|---|
| 共通・起動(直下・`common/`) | 約 12,000 | 統合画面・ログ・取り込み元の読み方(`source_db`)・管理者以外停止・起動の基盤 |
| 梱包明細 | 約 12,900 | 計算・取り込み・履歴・帳票・設定 |
| ペナラベル | 約 15,300 | 画面(`pages.py` に HTML と JS が入る)・風袋計算・ラベル・Access |
| 資材計算 | 約 12,200 | 員数の計算・チェックリスト・発注票・取り込み・マスタ管理 |

画面の JS・CSS・テンプレートの見た目は移しません(HTML を組み立てる側だけが Rust になる)。

## 3. 区切り(切り替える単位)

「重さ」は 小・中・大。「見本」は、同じ結果かを確かめるために今あるもの。

### 済んでいるもの(第1段)

| 番号 | 中身 | いまの場所 |
|---|---|---|
| 済1 | 窓・印刷プレビューの窓・起動・2つ目の判断・`--status`・`--stop`・通知 | `src-tauri/src/` `src-tauri/core/` |
| 済2 | ブラウザ版の待ち受け・Host と Origin の確認 | `web.rs` `router.rs` |
| 済3 | CSS・JS・画像・説明書の写真(`/static` `/details/static` `/pena/static` `/material/static`) | `router.rs` |
| 統1 | 説明書・画面の色(1.4.0・2026-12-31) | `core/src/features/manual.rs` `theme.rs` |
| 明1 | 梱包明細の文書・梱包資材マスタを見る・CSV(1.4.0・2026-12-31)。`source=history` は明2 と一緒に切り替え | `features/docs.rs` `details_master.rs`・`biz/src/master_browse.rs` `markdown.rs` |
| 明2 | 梱包明細の履歴(探す・作り直した紙面・CSV・共有へ送る)・作業の記録の画面・マスタ管理の「梱包明細履歴」(1.4.1・2026-12-31) | `features/details_history.rs`・`biz/src/slip_history.rs` `report.rs` `records.rs` `edit_history.rs` `shared_lock.rs` |
| 明3 | 仕掛台帳の取り込み(ボタン・起動のとき・15分おき)と「新しい台帳があります」(1.4.1・2026-12-31) | `features/details_import.rs`・`biz/src/data_sync.rs` `import_specs.rs` |
| 明4 | 作業(ロット → 重量 → 条 → 積み → 出力 → 修正 → 全クリア)・明細表・紙面の書き足し・右上の文字を聞き直す道・画面の持ち主(1.4.1・2026-12-31) | `features/details_work.rs` `details_page.rs` `details_screen.rs`・`biz/src/work.rs` `strand.rs` `local_db.rs` `lot_repo.rs` `report.rs` |
| 明5 | 設定の画面・右上の文字・管理者パスワードの変更・梱包明細の配布設定・作業の記録を書く(1.4.2・2026-12-31) | `features/details_settings.rs`・`biz/src/details.rs` `shared_store.rs` `qa_mark.rs` `work_record.rs` `distribution.rs` `admin_password.rs` `edit_history.rs` |

**切り替えた道の確かめ方**: `python tools/rust_routes.py`。同じ exe を「設定で Python に戻した形」と「Rust の形」で同時に起こし、
同じ要求を送って、応答の全部の文字・書き出したファイル・ログの行を比べる(Linux と Windows の Actions で毎回)。
業務の答えは見本(`tools/golden_routes/`)にも固めてあり、Python を取り除いたあとも残る。

### 土台(どの機能より先に要る)

**土1〜土5 と 資1 は、部品ができています(2026-12-29。`src-tauri/biz`)。使う区切りを切り替えるときに、画面につなぎます。**
Python の答えを見本(`src-tauri/biz/tests/golden`)にして、同じ入力の全件が同じことを試験で確かめています。

| 番号 | Rust | コミット | 大きい照合(`rust_golden.py --many`)の件数。違いはすべて 0 | つなぐときに移すもの |
|---|---|---|---|---|
| 土1 | `vba` `vba_compat` `pynum` | 8b87c18 | 丸め 560,808・値 1,042,331 | ― |
| 土2 | `source_copy` `source_db` `ls4_source` | 5f10e51 | 文字 60,128・中身 1,838・LS4 44,543・探し方 39・書き戻し 18 | ― |
| 土3 | `sqlite_toolkit` `db_recover` `record_file` `pyjson` | 5f10e51 | 記録 3,405・JSON と CSV 3,010・手元DB 28 | ― |
| 土4 | `logs` `incidents` `log_distribution` `pyos` | deee3aa | 行と記録の文 725・置き場所と片付け 84・配布設定 720 | 画面の道(`/log` ほか)。**Windows で Python と Rust が同時に同じログへ足しても行が欠けないかの確かめ** |
| 土5 | `local_settings` `user_settings` `admin_password` `shared_settings` | deee3aa | 設定 205・照合 90・共有の読み 264 | ―(書く側は 明5 で移した。`shared_store`) |
| 資1 | `material` | 8b87c18 | 計算 68,567・受注 38・**VBA の実績 28** | ―(VBA の実績で、まだ書き写していない行が 3) |

- Python と VBA の答えの違いは、見つかっていません。
- 元の Python の癖(直していない・Rust も同じ): 配布設定の「はじめに読む.txt」は、Windows で行の終わりが二重(CR CR LF)になる。中身の文字は変わらない。
- 比べていない所: JSON が壊れているときの、理由の言い方(読み手が違うため。「壊れている」と断ることは同じ)。

| 番号 | 中身 | 道 | Python の元 | 状態の持ち主 | 見本 | 重さ |
|---|---|---|---|---|---|---|
| 土1 | 数の丸め・文字の扱い(VBA の決まり) | なし(部品) | `coil_tool/vba.py` `vba_compat.py`・`docs/数の丸め点検.md` | なし | `test_vba` `test_vba_compat` `test_rounding_*` | 小 |
| 土2 | 取り込み元の読み方(第1・第2パス・3回見る・写してから読む・WAL の目印) | なし(部品) | `common/source_db.py` `source_copy.py` `ls4_source.py` `unreadable.py` | `%TEMP%` の写し | `test_first_path_three_tries` `test_lot_second_dir` ほか | 中 |
| 土3 | 手元DB の開き方・壊れたときの戻し方・記録ファイルの書き方 | なし(部品) | `sqlite_toolkit.py` `db_recover.py` `record_file.py` | 手元DB | `test_db_*` | 中 |
| 土4 | ログ・エラーの記録(1つのファイルに Python と Rust の両方が書く) | `/log` `/api/log/*` `/api/client-log` | `logging_utils.py` `incidents.py` `log_distribution.py` | ログのファイル | `test_log_distribution` ほか | 中 |
| 土5 | 設定・配布設定・管理パスワードの照合(値は文書・コードに書かない) | なし(部品) | `local_settings.py` `dist_settings.py` `admin_password.py` `user_settings.py` | 各 JSON・共有の資材マスタ | `test_settings*` `test_admin_password_shared` | 中 |

### 梱包明細

明1〜明5 は全部切り替えずみ(上の「済んでいるもの」)。

### ペナラベル

| 番号 | 中身 | 道(`/pena` の下) | Python の元 | 状態の持ち主 | 見本 | 重さ |
|---|---|---|---|---|---|---|
| ペ1 | 資材重量の読み方(sqlite・CSV・Access)とマスタ管理 | `api/materials` `api/reload-materials` `api/master/*` | `material_repo.py` `access_bridge.py`(`query_accdb.vbs` はそのまま)`master_admin.py` | 共有の資材マスタ | `test_access_bridge` `test_master_admin` | 大 |
| ペ2 | 風袋計算の中身・バーコード・ラベルの割り付け | なし(部品) | `tare_calc.py` `list_calc.py` `barcode39.py` `label_*.py` `tare_figure.py` `size_*.py` | なし | `tests/golden` `test_tare_golden` `test_label_*` | 中 |
| ペ3 | 作業(サイズ → 重量反映 → 計算 → 印刷)・全サイズ・小ラベル・印刷ビュー | `/` `labels*` `tare*` `list*` `all-size*` と `api/state` `api/select-*` `api/apply-weight` `api/lot-lookup` `api/calc-*` `api/all-size/*` `api/print-*` `api/clear` `api/screen/*` | `workflow.py` `pages.py` `screen_guard.py` `all_size.py` | メモリと状態DB | `test_workflow` `test_http` `test_print_margins`・`tools/print_edge_check.py` | 大 |
| ペ4 | 設定・位置合わせ・配布用フォルダ | `settings` `api/settings/*` `api/label/align` | `settings.py` `label_align.py` `distribution.py` `dist_folder.py` | 設定 JSON | `test_settings` `test_dist_folder` | 中 |

`lot-lookup` は梱包明細の `lot_lookup.py` を使います(明3 の台帳の表を読むだけ)。

### 資材計算

| 番号 | 中身 | 道(`/material` の下) | Python の元 | 状態の持ち主 | 見本 | 重さ |
|---|---|---|---|---|---|---|
| 資1 | 員数の計算の中身(パレット・リプラ・緩衝材・特例・バリ揃え) | なし(部品) | `calc_service.py` `pallet_service.py` `ripla_service.py` `stack_service.py` `special_rules.py` `burr_split.py` `outer_condition.py` | なし | **`test_vba照合`(VBA の実績との照合)**・`test_calc_chain` `test_ripla` | 中 |
| 資2 | 取り込み・リボンの鮮度 | `api/ribbon*` `api/settings/import` | `data_sync.py` `jobs.py` `import_specs.py` | 手元DB の台帳・マスタの表 | `test_import_duplicates` `test_stale` `test_schema_contract` | 大 |
| 資3 | 作業(計算 → チェックリスト → 発注票)と帳票 | `calc` `checklist` `order` `report/*` `api/calc*` `api/checklist*` `api/order*` `api/screen*` | `lot_service.py` `checklist_service.py` `order_sheet_service.py` `order_history.py` `reports.py` `printing.py` | **メモリ**(計算・発注票)と手元DB | `test_checklist_and_order` `test_web_flow` `test_printing_margin` | 大 |
| 資4 | マスタ管理・設定・担当者 | `settings` `api/master/*` `api/settings*` | `master_admin.py` `staff.py` `admin_session.py` `settings.py` | 共有の資材マスタ・設定 JSON | `test_web_master` `test_web_settings` `test_staff` | 中 |

### 統合画面と、最後に残るもの

| 番号 | 中身 | 道 | Python の元 | 重さ |
|---|---|---|---|---|
| 統2 | 統合画面・心拍・自動終了・止めてよいかの判断・控え | `/` `/api/health` `/api/alive` `/api/close-*` `/api/shutdown` `/api/control/stop` | `app.py` `idle_exit.py` `control_state.py` `stop_keep.py` | 中(3機能の「処理中」「未保存」を集めるので**最後**) |
| 統3 | 管理者以外停止モード | `/api/remote-stop/*` | `remote_stop.py` `shared_clock.py` | 中 |
| 撤1 | Python の起動の基盤・`bridge.py`・Flask・waitress を消す | ― | `start_app.py` `boot_server.py` `server.py` `launch_guard.py` `process_manager.py` | 小(全部切り替わってから) |

`process_manager.py` は「1.2.83 以前のブラウザ版を止める」ためにも使っています。全 PC が 1.3.0 以上になったと確かめてから消します。

## 4. 順番(決定)

| 回 | 区切り | 理由 |
|---|---|---|
| 1 | 土1 → 資1 | 状態を持たず、**VBA の実績と照合する試験が既にある**。答えが違えばすぐ分かる。まだ画面からは使わず、試験の中で Python と並べて比べる |
| 2 | 土2・土3 → 明1・統1 | 読むだけの道。共有の台帳の読み方を Rust で現場に慣らす(書く所は無い) |
| 3 | 土4・土5 → 明2 | ログと設定を、2つの言語から同じ形で扱えるようにする |
| 4 | 明3 → 明4 → 明5 | 取り込みは明細・ペナラベル(ロット引き)・資材計算の元。先に台帳の持ち主を決める |
| 5 | ペ2 → ペ1 → ペ3 → ペ4 | 印刷の位置が結果そのものなので、紙面の比べ方(1点ずつ)がそろってから |
| 6 | 資2 → 資3 → 資4 | 計算の中身は回1で済んでいるので、作業状態と帳票だけ |
| 7 | 統3 → 統2 → 撤1 | 3機能が全部 Rust になってから |

直しの依頼が来たら、その直しを先に行い(別のコミット)、終わったらこの順番に戻ります。

## 5. 1つの区切りが「済み」になる条件

- 見本の全件で、応答・手元DB・帳票の HTML が Python と同じ(違いがあれば、理由と現場の了承をここに書く)
- その機能の単体試験と同じ場面が Rust の試験にある。通し試験(Linux・Windows の窓)が通る
- 契約の確認(`contract_check.ps1 -Strict`)が通る
- 設定で Python に戻したときも、同じ通し試験が通る
- 処理中・保存していない入力の数え方が変わっていない(`--stop` が 3 を返す場面が同じ)
- この台帳の番号を「済んでいるもの」へ移し、版と日付を書く

## 6. 気をつけること

- **Microsoft Store の Python は、この端末のローカル領域(%LOCALAPPDATA%)を別の場所に置き換える。** 手元DB・設定の本当の場所は Rust が自分で決めず、起動時に Python が知らせた場所を使う

- **手元DB を Python と Rust が同時に書く期間がある**(回4〜6)。書く表が重ならないように区切ってあるが、WAL の扱いと待ち時間(busy timeout)は両方で同じにする
- 数の丸めは、Python の `round` でも Rust の `round` でもなく、**VBA の決まり**(`docs/数の丸め点検.md`)に合わせる
- 共有のファイルは、読めない ≠ 無い(1.2.83 の決まり)。Rust でも3回見てから決める
- 文字の見た目は同じでも、CP932 と UTF-8、全角の「−」「～」などで違うことがある。Access と CSV の区切りで見本に入れる

## 7. 切り替え中に決めたこと・見つけたこと

| 日付 | 区切り | 決めたこと・理由 |
|---|---|---|
| 2026-12-31 | (準備) | `ready` が早すぎる問題を直した。①状態ファイルを置き換えられなかったとき(ほかの exe が読んでいる最中)も知らせていた → **書けてから知らせる** ②窓は、まだ「起動しています」の画面のうちに知らせていた → **窓に業務画面を返してから知らせる**(返せたことを15秒確かめられなければ知らせる) ③`--status` が書き換えの最中に読めないと「準備中」と答えていた → 読み直す |
| 2026-12-31 | 全部 | **ログの行は、ログの持ち主(Python)に頼んで書く。** 1つのファイルに2つのプロセスが足すと、Windows の Python の追記は途中に割り込まれて行が欠けることがあるため。撤1 で Rust が持ち主になる |
| 2026-12-31 | 明4 | **画面の持ち主(2枚目の画面を断る)は Rust。** Python に残る道(設定など)へ渡す要求は、渡す前に Rust が確かめる。心拍(`api/alive`)は統合画面のものなので Python に渡し、「まだ持ち主か」を添える |
| 2026-12-31 | 統1 | 画面の色を**書く**のは Python に頼む(同じ `settings.json` にログの設定も入るため)。土4 をつなぐとき(ログの画面)に、まとめて Rust が持つ |
| 2026-12-31 | 明1 | 「梱包明細履歴」を見る前には、無ければ作る・送り残しを送る処理がある。履歴の持ち主を2つにしないため、明2 と一緒に切り替える |
| 2026-12-31 | 明1 | CSV の書き出し先は Python にたずねる(Microsoft Store の Python が置き換えた場所のこと・前の場所からの写しがあるため) |
| 2026-12-31 | 全部 | 切り替えただけの区切りでは、機能の版は上げず、統合ツールの版だけを上げる(機能の中身は変わらないため) |
| 2026-12-31 | 明2 | **共有の履歴DB の持ち主は Rust。** 手元DB(`明細履歴` の印と、手元の古い分の整理)は明4 の持ち物(明4 だけを戻したときは Python に頼む)。印を付けられなければ未送信のまま残り、送り直す(送信ID が主キーなので増えない) |
| 2026-12-31 | 明2 | 裏で送る役は1つだけ。Rust が持つときは、Python は「いま送って」と知らせるだけで、自分では送らない。Rust が持つかどうかは、exe が「答えられる」と言い、設定で戻していないときだけ(`rust_link.owns`)。古い exe と新しい Python の組み合わせでも、送る役が居なくなることは無い |
| 2026-12-31 | 明2 | 作業の記録(月ごとのファイル)を**書く**のは、明5 まで Python(Rust が中身を渡して頼む) が持ち主。見る画面だけ Rust にした |
| 2026-12-31 | 明2 | 共有へ書く試験(`biz/tests/slip_history.rs`。使い捨てのフォルダだけ): 途中で切れたら全部戻る・フォルダが見えない間は新しく作らない・印を付ける前に落ちて2回送っても増えない・送る間に変わった紙は送れたことにしない・3台が同時に書いて全部1回ずつ入る |
| 2026-12-31 | 明3 | 手元DB の台帳の表(仕掛ロット・仕掛ロット_実績・仕掛引当・仕掛受注・仕掛当工程)と `取り込み記録` の持ち主は Rust。起動のときと15分おきは、Python が合図だけを出し(ほかの機能の取り込みと順番をそろえるため)、見比べと取り込みは Rust がする |
| 2026-12-31 | 明3 | 取り込みの間も、梱包明細のほかの操作は待たずに通る(前は「取り込み」ボタンのときだけ、終わるまで順番待ちだった)。表の入れ替えは1つずつまとめて確定し、起動のとき・15分おきの取り込みは前からこの形なので、答えは変わらない |
| 2026-12-31 | 明3 | 見つけたこと(直していない・Python も同じ): 第2パスのファイルを「足す分」として取り込んだあと、第1パスのファイルが無くなって同じ第2パスのファイルへ移ると、「新しい台帳があります」と出るのに、ふつうの取り込みでは「変わっていない」と飛ばす。`取り込み記録` を場所だけで引くため。画面の「取り込み」ボタンは毎回読み直すので入る(起動のとき・15分おきだけの話) |
| 2026-12-31 | 明2〜明4 | **1つの版(1.4.1)にまとめた。** 3つは同じ手元DB を使い、別々に出すと「台帳は Rust、作業は Python」という、2つのプロセスが1つの DB に書く期間が現場にできるため。戻すのは区切りごとにできる |
| 2026-12-31 | 明4 | 明2 か 明3 を Python に戻すと、明4 も一緒に戻る(作業の中から履歴と取り込みを呼ぶため)。明4 だけを戻すことはできる |
| 2026-12-31 | 明4 | 作業状態(積みかけの盤面)はメモリにあり、持ち主は Rust。途中経過は前と同じく手元DB に書くので、開き直しても続けられる。Python で書いた途中経過を Rust が読め、逆もできる(同じ表・同じ形) |
| 2026-12-31 | 明4 | 見つけたこと(直していない・Python も同じ): 空の段を「下ろす」要求は、注釈には「何も起きない」とあるが、実際は「スロット番号が不正です。」と断る。画面の空の段は押せないので、利用者には見えない |
| 2026-12-31 | 明4 | 書く試験(`biz/tests/work.rs`): 出力の途中で書けなければ1行も残さず連番も進めない・2つの書き手が同時に出しても No が重ならない・送る間に変わった紙は送れたことにしない。条数の配分は、現場の写しから固めた期待値と全件同じ |
| 2026-12-31 | 明5 | この PC の梱包明細の設定(`user_config.json`)に書くのは Rust だけ。Python の側(ペナラベル・資材計算・管理者の停止の照合)は**読むだけ**にし、共有の写しも控えの合わせも Rust がする。資材計算の画面からの管理者パスワードの変更は、資4 まで Python が共有へ書く(ほかの PC が書くのと同じ扱い。同じ鍵で順番を待つ) |
| 2026-12-31 | 明5 | 管理者パスワードの既定の値は Rust に書かない。変えていない PC の照合だけ、打たれた文字が既定と同じかを Python に聞く(値は返さない・ログに出さない) |
| 2026-12-31 | 明5 | 配布設定は、起動のとき取り込みより先に Rust が読み、終わるまで Python が待つ(30秒まで。自動の取り込みをするかどうかも配布設定に入るため) |
| 2026-12-31 | 明5 | 明2〜明4 のどれかを Python に戻すと、明5 も一緒に戻る(作業の記録を2つのプロセスが書かないように) |
| 2026-12-31 | 明5 | 共有へ書く試験: `biz/tests/details.rs`(2台が同時に、パスワードと右上の文字を変えてどちらも残る・同じ物を2回送っても1回だけ・控えが見えない間は作り直さない・共有ごと切れたら断る)と、`rust_routes.py`(**Python の版の PC と Rust の版の PC が、1つの共有へ同時に10回ずつ**書いて、20件の編集履歴が全部残り、マスタと控えが同じ値で終わる) |

**Rust から Python にたずねているもの**(`common/rust_link.py`。撤1 までに無くす): ログの行・エラーの記録・CSV の書き出し先・管理者パスワードが既定のままか・`settings.json` への書き込み・置き場所と版(起動のとき1回)

### 実機待ち

本物のランチャーから起動・確認・停止 / ラインPC の共有と ACE / 実プリンターの位置 / 日本語名の exe を Start.vbs から起動 /
共有が遅いときの起動 / 取り込み中に閉じるときの確認の使い勝手 / 日本語版 Windows での「試しに起動.bat」の見た目 / VBA の実績でまだ書き写していない3行 /
切り替えた画面(説明書・画面の色・マスタ管理)が、本物の共有でも前と同じに見えるか /
梱包明細の一連の作業(本物の台帳・共有の履歴・印刷)が前と同じか /
本物の共有で、右上の文字・管理者パスワードを変えて、ほかのラインに届くか

## 8. Python の処理に戻す方法

1.4.0 から、切り替えた区切りごとに戻せます。**どちらも、書いたあとにアプリを開き直すと効きます。**

- この PC だけ: 統合アプリの設定ファイル(`settings.json`)に `"python_features": ["戻す区切りの名前"]` を書く
- 配る全部の PC: `config/app.json` に同じ項目を書いて配る

明2 か 明3 を戻すと明4 も、明4 を戻すと明5 も一緒に戻ります。確かめるときは `python tools/e2e_scenarios.py --python 明2,明4` のように、戻した形で通し試験を流せます。

名前は3章の「済んでいるもの」に書きます。`["all"]` なら全部戻ります。
