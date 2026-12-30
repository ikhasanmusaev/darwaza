-- Ссылки и записи, чьё место ещё не приехало (ревью cyber, С1), и «отложенные»
-- записи (М4).

-- Ссылка из пришедшей записи на запись, которой здесь ещё нет: хост пришёл
-- раньше своей группы. Когда цель приедет, ссылка проставится.
CREATE TABLE IF NOT EXISTS sync_deferred_refs (
    kind           TEXT NOT NULL,
    sync_id        TEXT NOT NULL,
    column_name    TEXT NOT NULL,
    target_table   TEXT NOT NULL,
    target_sync_id TEXT NOT NULL,
    PRIMARY KEY (kind, sync_id, column_name)
);
CREATE INDEX IF NOT EXISTS sync_deferred_refs_target
    ON sync_deferred_refs (target_table, target_sync_id);

-- Запись, без которой её нельзя применить вовсе (проброс без хоста): целиком,
-- как пришла, чтобы применить, когда хост приедет.
CREATE TABLE IF NOT EXISTS sync_deferred_records (
    kind           TEXT NOT NULL,
    sync_id        TEXT NOT NULL,
    revision       INTEGER NOT NULL,
    nonce          BLOB NOT NULL,
    blob           BLOB NOT NULL,
    target_table   TEXT NOT NULL,
    target_sync_id TEXT NOT NULL,
    PRIMARY KEY (kind, sync_id)
);
CREATE INDEX IF NOT EXISTS sync_deferred_records_target
    ON sync_deferred_records (target_table, target_sync_id);

-- Запись, которую сервер не знает: не уходит в очередь, пока человек не
-- решит (иначе расписание гоняло бы её каждую минуту, а двести таких
-- заняли бы всю пачку).
ALTER TABLE sync_journal ADD COLUMN parked INTEGER NOT NULL DEFAULT 0;
