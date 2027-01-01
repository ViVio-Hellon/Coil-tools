//! コイル梱包ツールの外枠のうち、窓と関係の無い部分。
//!
//! ```text
//! cli      … 引数を読み、入口(窓 / --browser / --status / --stop / --check)へ振り分ける
//! control  … 連携契約 v1 の通知・状態・停止(別に起こした exe とのやりとりは runtime\ のファイル)
//! instance … 1台で1つだけ動かす錠
//! router   … 画面の要求の振り分け(Axum)
//! features … 業務の機能(区切りごと。docs/Rust移行台帳.md)
//! web      … ブラウザ版の待ち受け(127.0.0.1・OS が選んだポート)
//! bridge   … 起動の様子・知らせ・置き場所(ほかの部品はここを通して互いを知る)
//! boot     … 起動の準備(置き場所・ログ・引き継ぎ・手元DB・取り込み)
//! owner    … ログ・エラーの記録・置き場所の一覧の持ち主
//! places   … この端末の置き場所と版
//! old_version … 前の版(Python)がまだ動いていないかの確かめと停止
//! dist_folder … 配布用フォルダを作る
//! trial    … 「試しに起動.bat」(写しだけで動かす)
//! ```
pub mod boot;
pub mod bridge;
pub mod cli;
pub mod config;
pub mod control;
pub mod dist_folder;
pub mod features;
pub mod instance;
pub mod logs;
pub mod old_version;
pub mod owner;
pub mod pages;
pub mod places;
pub mod process;
pub mod router;
pub mod trial;
pub mod web;
