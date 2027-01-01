//! コイル梱包ツールの業務の処理(Rust 版)。
//!
//! 画面につながっているのは、切り替えた区切りの分だけ(`docs/Rust移行台帳.md`)。つなぐ所は `core/src/features`。
//! 同じかどうかは、Python の答えを固めた見本(`tests/golden/`。`tools/rust_golden.py` が作る)と全件比べて確かめる。
//!
//! 名前(欄・関数)は、読み比べやすいように Python の元と同じにしてある。
#![allow(non_snake_case, uncommon_codepoints, mixed_script_confusables, confusable_idents)]

// 土1 丸め・文字
pub mod pynum;
pub mod vba;
pub mod vba_compat;
mod nd_table;
// 土2 取り込み元の読み方
pub mod lot_lookup;
pub mod ls4_source;
pub mod source_copy;
pub mod query;
pub mod source_db;
pub mod storage_places;
// 土3 手元DB・記録ファイル
pub mod db_recover;
pub mod pyjson;
pub mod record_file;
pub mod sqlite_toolkit;
// 土4 ログ
pub mod incidents;
pub mod log;
pub mod log_distribution;
pub mod logs;
pub mod pyos;
// 土5 設定・管理パスワードの照合
pub mod admin_password;
pub mod local_settings;
pub mod shared_settings;
pub mod user_settings;
// 明1 マスタを見る・説明の文書
pub mod markdown;
pub mod master_browse;
pub mod sql_sort;
// 明2 履歴・記録
pub mod edit_history;
pub mod records;
pub mod report;
pub mod shared_lock;
pub mod slip_history;
// 明3 取り込み
pub mod data_sync;
pub mod import_specs;
// 明4 作業と明細表
pub mod local_db;
pub mod lot_repo;
pub mod strand;
pub mod work;
// 明5 設定・右上の文字・記録を書く・配布設定
pub mod details;
pub mod distribution;
pub mod qa_mark;
pub mod shared_store;
pub mod work_record;
// 資1 員数の計算
pub mod material;
// ペ2〜 ペナラベル
pub mod pena;
// 起動の用意・前の版のデータの引き継ぎ
pub mod startup;
// 統合画面の裏側(統2・統3)
pub mod shell;
