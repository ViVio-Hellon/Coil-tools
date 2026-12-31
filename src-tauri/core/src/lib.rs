//! コイル梱包ツールの外枠のうち、窓と関係の無い部分。
//!
//! ```text
//! cli      … 引数を読み、入口(窓 / --browser / --status / --stop / --check)へ振り分ける
//! control  … 連携契約 v1 の通知・状態・停止(別に起こした exe とのやりとりは runtime\ のファイル)
//! instance … 1台で1つだけ動かす錠
//! router   … 画面の要求の振り分け(Axum)。Rust にある機能は Rust、無ければ Python へ中継
//! features … Rust に切り替えた機能(区切りごと。docs/Rust移行台帳.md)
//! web      … ブラウザ版の待ち受け(127.0.0.1・OS が選んだポート)
//! bridge   … Python(bridge.py)を子として起こし、標準入出力で話す
//! ```
pub mod bridge;
pub mod cli;
pub mod config;
pub mod control;
pub mod features;
pub mod instance;
pub mod logs;
pub mod pages;
pub mod process;
pub mod router;
pub mod web;
