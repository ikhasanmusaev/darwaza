-- Закладки папок в панелях SFTP (#135).
--
-- Хранятся только на этом устройстве и не синхронизируются: закладки
-- компьютера (host_id NULL) — пути этой машины. Закладки хоста уходят вместе
-- с ним (ON DELETE CASCADE): записей-сирот не остаётся.
CREATE TABLE IF NOT EXISTS file_bookmarks (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id    INTEGER REFERENCES hosts(id) ON DELETE CASCADE,
    path       TEXT    NOT NULL,
    label      TEXT,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- NULL в уникальном индексе SQLite считает разными, поэтому у компьютера
-- (host_id NULL) значение подменяется нулём: настоящий id хоста всегда > 0.
CREATE UNIQUE INDEX IF NOT EXISTS file_bookmarks_unique
    ON file_bookmarks (COALESCE(host_id, 0), path);
