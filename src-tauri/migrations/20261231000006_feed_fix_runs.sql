-- «Исправить» в ленте угроз: что Darwaza обновляла на сервере и чем кончилось.
-- Пишется до начала установки: если связь пропадёт, по незакрытой строке
-- (finished_at IS NULL) итог узнают при следующем подключении. Вывода apt здесь
-- нет. Только это устройство: не в синхронизации, агенту не отдаётся.
CREATE TABLE feed_fix_runs (
    id TEXT PRIMARY KEY,
    host_id INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('fix', 'lists')),
    source TEXT,
    -- JSON: [{package, from, to, added}]
    changes TEXT NOT NULL,
    text_hash TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    outcome TEXT
);
CREATE INDEX idx_feed_fix_runs_host ON feed_fix_runs(host_id, started_at);
