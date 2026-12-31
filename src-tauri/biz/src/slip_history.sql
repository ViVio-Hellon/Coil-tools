CREATE TABLE IF NOT EXISTS 明細履歴 (
    送信ID            TEXT    PRIMARY KEY,
    ロット番号         TEXT    NOT NULL,
    No                INTEGER NOT NULL,
    出力日時           TEXT    NOT NULL,
    本数              INTEGER NOT NULL DEFAULT 0,
    重量合計           REAL    NOT NULL DEFAULT 0,
    用途名            TEXT    NOT NULL DEFAULT '',
    製造材質           TEXT    NOT NULL DEFAULT '',
    製造調質           TEXT    NOT NULL DEFAULT '',
    製造板厚           REAL    NOT NULL DEFAULT 0,
    製造板幅           REAL    NOT NULL DEFAULT 0,
    設計_設備コース     TEXT    NOT NULL DEFAULT '',
    実績_設備コース     TEXT    NOT NULL DEFAULT '',
    受注番号           TEXT    NOT NULL DEFAULT '',
    包装仕様NO         TEXT    NOT NULL DEFAULT '',
    手入力サイズ        TEXT    NOT NULL DEFAULT '',
    手入力ロット番号     TEXT    NOT NULL DEFAULT '',
    右上の文字          TEXT    NOT NULL DEFAULT '',
    状態              TEXT    NOT NULL DEFAULT '有効',
    作り直し日時        TEXT    NOT NULL DEFAULT '',
    紙面を開いた回数     INTEGER NOT NULL DEFAULT 0,
    最後に紙面を開いた日時 TEXT   NOT NULL DEFAULT '',
    出力PC            TEXT    NOT NULL DEFAULT '',
    ログインID         TEXT    NOT NULL DEFAULT '',
    版                TEXT    NOT NULL DEFAULT '',
    更新日時           TEXT    NOT NULL DEFAULT '',
    モード            TEXT    NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_rireki_lot ON 明細履歴(ロット番号);
CREATE INDEX IF NOT EXISTS idx_rireki_date ON 明細履歴(出力日時);
CREATE TABLE IF NOT EXISTS 明細履歴_副番 (
    送信ID     TEXT    NOT NULL,
    順         INTEGER NOT NULL,
    ロット番号  TEXT    NOT NULL,
    副番       TEXT    NOT NULL,
    丈         INTEGER NOT NULL DEFAULT 0,
    条         INTEGER NOT NULL DEFAULT 0,
    重量       REAL    NOT NULL DEFAULT 0,
    PRIMARY KEY (送信ID, 順)
);
CREATE INDEX IF NOT EXISTS idx_rireki_fuban ON 明細履歴_副番(ロット番号, 副番);
CREATE TABLE IF NOT EXISTS 整理記録 (
    項目  TEXT PRIMARY KEY,
    値    TEXT NOT NULL DEFAULT ''
);
