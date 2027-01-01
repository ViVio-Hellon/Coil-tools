//! 資材計算(元: `modules/packing_material_calculation/`)。
//!
//! パレット種類 → パレット → 積数・台数 → リプラ の**順番がすべて**。前の段が書いた値を次の段が読む。

pub mod admin_session;
pub mod api;
pub mod burr_split;
pub mod calc_service;
pub mod checklist;
pub mod coil_results;
pub mod config;
pub mod data_sync;
pub mod distribution;
pub mod door;
pub mod import_specs;
pub mod jobs;
pub mod lot;
pub mod master_admin;
pub mod models;
pub mod order;
pub mod order_sheet;
pub mod outer_condition;
pub mod pallet_service;
pub mod reports;
pub mod ripla_service;
pub mod settings;
pub mod special_rules;
pub mod stack_service;
pub mod staff;

/// 手元DB・計算の予期しない失敗。呼び手(Rust の口)が 500 とエラー番号にする
pub(crate) fn must<T, E: std::fmt::Display>(got: Result<T, E>) -> T {
    got.unwrap_or_else(|e| panic!("{e}"))
}
