-- CI в терминале (#180, этап 1): токены доступа и связи «сервер ↔ репозиторий».
--
-- Сам токен лежит в хранилище секретов (системный keyring или vault под
-- мастер-паролем), здесь только то, что нужно для показа и для привязки к
-- адресу. Токен ищется по записи, и отправляется только на её `host`.

CREATE TABLE IF NOT EXISTS ci_tokens (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    provider    TEXT    NOT NULL CHECK (provider IN ('github')),
    label       TEXT    NOT NULL,
    -- Адрес, на который токен можно отправлять (хост из закрытого списка
    -- ядра). Запрос с другим адресом токена не получает.
    host        TEXT    NOT NULL,
    login       TEXT,
    -- JSON-массив прав так, как их называет сервис (`read:org`, `repo`);
    -- пусто — сервис их не сообщает (тонкий токен).
    rights      TEXT    NOT NULL DEFAULT '[]',
    wide        INTEGER NOT NULL DEFAULT 0,
    expires_at  INTEGER,
    created_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ci_links (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id   INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    provider  TEXT    NOT NULL CHECK (provider IN ('github')),
    repo      TEXT    NOT NULL,
    token_id  INTEGER REFERENCES ci_tokens(id) ON DELETE SET NULL,
    branch    TEXT,
    workflow  TEXT
);
CREATE INDEX IF NOT EXISTS idx_ci_links_host ON ci_links(host_id);
