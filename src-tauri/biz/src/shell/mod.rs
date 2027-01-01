//! 統合画面の裏側(統2・統3): 画面の生き死に・止めてよいかの判定・管理者以外停止モード・停止の控え。
//!
//! どれも時刻を引数で受け取る(試験で時計を進めるため)。`mono` は単調時計、`wall` はエポック秒

pub mod close_ask;
pub mod idle;
pub mod remote_stop;
pub mod screens;
pub mod stop_keep;
