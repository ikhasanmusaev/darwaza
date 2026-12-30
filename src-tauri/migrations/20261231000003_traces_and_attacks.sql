-- «Следы взлома» и «Атаки на сервер»: прошлый снимок сервера и известные
-- успешные входы. Только это устройство: ни одна таблица не входит в SYNCABLE,
-- триггеров журнала синхронизации на них нет. Всё уходит вместе с хостом.
--
-- В снимке нет текстов: ни содержимого файлов, ни комментариев ключей, ни
-- строк cron (в них бывают пароли). Только виды, имена, отпечатки и хеши.

CREATE TABLE host_snapshots (
    host_id       INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    -- Под кем входили: под root и под обычным пользователем видно разное.
    login_user    TEXT NOT NULL,
    -- Отпечаток ключа сервера на момент снимка: сменился — не сверяем.
    server_key_fp TEXT NOT NULL,
    taken_at      INTEGER NOT NULL,
    -- 0 — снят первым и человек его не смотрел.
    reviewed      INTEGER NOT NULL DEFAULT 0,
    -- Какие виды в снимке не проверены (нет прав): через запятую.
    not_checked   TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (host_id, login_user)
);

CREATE TABLE host_snapshot_items (
    host_id    INTEGER NOT NULL,
    login_user TEXT NOT NULL,
    kind       TEXT NOT NULL,
    subject    TEXT NOT NULL,
    digest     TEXT NOT NULL,
    -- Только тип, признаки, uid, оболочка, порт; текстов нет.
    extra      TEXT NOT NULL DEFAULT '',
    first_seen INTEGER NOT NULL,
    PRIMARY KEY (host_id, login_user, kind, subject),
    FOREIGN KEY (host_id, login_user)
        REFERENCES host_snapshots(host_id, login_user) ON DELETE CASCADE
);

CREATE TABLE known_logins (
    host_id    INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    user       TEXT NOT NULL,
    ip         TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    PRIMARY KEY (host_id, user, ip)
);

-- Выключатель сверки у сервера. Нет строки — как общий (`traces.check`).
-- Отдельная таблица, а не колонка в `hosts`: `hosts` синхронизируется.
CREATE TABLE host_trace_prefs (
    host_id INTEGER PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL
);
