-- О каких уязвимостях по этому серверу человеку уже сказано (лента угроз):
-- чтобы не повторять одно и то же. Только это устройство: не в синхронизации,
-- агенту не отдаётся. Версий и списка пакетов здесь нет. Выключение ленты
-- очищает обе таблицы.
--   said: 'fix'      — сказано об обычном исправлении;
--         'attacked' — используется в атаках, обычного исправления нет.
CREATE TABLE feed_told (
    host_id INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    cve TEXT NOT NULL,
    source TEXT NOT NULL,
    said TEXT NOT NULL CHECK (said IN ('fix', 'attacked')),
    kev INTEGER NOT NULL,
    told_at INTEGER NOT NULL,
    PRIMARY KEY (host_id, cve, source)
);

-- Раньше этого времени (unix-секунды) программа сама сервер с лентой не сверяет.
CREATE TABLE feed_host_checks (
    host_id INTEGER PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
    next_at INTEGER NOT NULL
);
