//! 資1 員数の計算の中身(元: `modules/packing_material_calculation/coil_tool/`)。
//!
//! パレット種類 → パレット → 積数・台数 → リプラ の**順番がすべて**。前の段が書いた値を次の段が読む。

pub mod burr_split;
pub mod calc_service;
pub mod models;
pub mod order;
pub mod outer_condition;
pub mod pallet_service;
pub mod ripla_service;
pub mod special_rules;
pub mod stack_service;
