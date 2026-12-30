-- Хосты: ОС сервера и аватарка; ключи: «создано формой хоста».
--
-- `hosts.os_id` и `hosts.avatar` — только на этом устройстве: ОС узнаётся при
-- подключении и у каждого устройства своя, аватарка пока не уезжает в облако
-- (решение владельца). `hosts.last_connected_at` тоже остаётся здесь.
--
-- `identities.made_by_host_form` — запись создана полем «Пароль» в форме хоста,
-- а не руками в «Ключах». Раньше каждое сохранение хоста с введённым паролем
-- заводило новую запись «пользователь@адрес», и осиротевшие копии копились.
ALTER TABLE hosts ADD COLUMN os_id TEXT;
ALTER TABLE hosts ADD COLUMN avatar TEXT;
ALTER TABLE identities ADD COLUMN made_by_host_form INTEGER NOT NULL DEFAULT 0
    CHECK (made_by_host_form IN (0, 1));

-- Триггеры синхронизации срабатывали на ЛЮБУЮ правку строки. Теперь запись
-- подключения (`last_connected_at`), ОС и аватарка журнал не пачкают: иначе
-- каждое подключение отправляло бы хост на сервер, а чужая правка с версией
-- на единицу выше считалась бы эхом. Список — ровно то, что уходит в блоб
-- (`sync/mod.rs`, вид «hosts» и «identities»), плюс `sync_id`: перенос записи
-- под новое имя (`keep_losing_version`) обязан завести строку журнала.
DROP TRIGGER IF EXISTS hosts_sync_update;
CREATE TRIGGER hosts_sync_update AFTER UPDATE OF
    sync_id, group_id, name, hostname, port, username, identity_id, auth_method, color, icon,
    jump_host_id, forward_agent, keep_alive_interval, description
ON hosts
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('hosts', NEW.sync_id, NEW.id, 1, 1, 0, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NEW.id, dirty = 1, deleted = 0, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS identities_sync_update;
CREATE TRIGGER identities_sync_update AFTER UPDATE OF
    sync_id, label, kind, key_path, keyring_ref, has_passphrase, public_key
ON identities
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('identities', NEW.sync_id, NEW.id, 1, 1, 0, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NEW.id, dirty = 1, deleted = 0, updated_at = CURRENT_TIMESTAMP;
END;

-- Разовая оценка: старые пароли, созданные формой, опознаются по метке
-- «пользователь@адрес» (без пробелов, без ключа и TOTP). Дальше метку никто не
-- угадывает: признак хранится явно. Триггер выше на эту колонку не реагирует.
UPDATE identities SET made_by_host_form = 1
 WHERE kind = 'password'
   AND key_path IS NULL AND keyring_ref IS NULL AND has_totp = 0
   AND label LIKE '%_@_%' AND label NOT LIKE '% %';
