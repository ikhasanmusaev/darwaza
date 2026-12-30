-- «Защита» (#321, К8): журнал прогонов и что стоит на сервере по версии Darwaza.
--
-- Журнал лежит на устройстве и не синхронизируется. Сырого вывода сервера в
-- нём нет: итог прогона, коды, хеши своих файлов до и после.

CREATE TABLE IF NOT EXISTS protect_runs (
    id          TEXT PRIMARY KEY,
    host_id     INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    protocol_id TEXT    NOT NULL,
    started_at  INTEGER NOT NULL,
    finished_at INTEGER NOT NULL,
    -- done | nothingChanged | rolledBack | rollbackFailed | serverWillRollBack | failed
    outcome     TEXT    NOT NULL,
    error_code  TEXT,
    -- Хеш показанного текста, который подтвердил человек.
    text_hash   TEXT    NOT NULL,
    file_path   TEXT    NOT NULL,
    -- SHA-256 нашего файла на сервере до и после; NULL — файла не было.
    hash_before TEXT,
    hash_after  TEXT,
    -- JSON: идентификаторы мер прогона.
    measures    TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_protect_runs_host ON protect_runs (host_id, started_at DESC);

-- Меры, которые поставила Darwaza и которые считаются стоящими, пока не
-- снимут или не обнаружат дрейф (этап 3).
CREATE TABLE IF NOT EXISTS protect_state (
    host_id    INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    measure_id TEXT    NOT NULL,
    applied_at INTEGER NOT NULL,
    run_id     TEXT    NOT NULL,
    file_hash  TEXT    NOT NULL,
    PRIMARY KEY (host_id, measure_id)
);
