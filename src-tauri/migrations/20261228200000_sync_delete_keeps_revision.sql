-- Удаление больше не увеличивает `revision` (#316, ревью cyber, Б1).
--
-- Так же, как 20260826000001 сделала для вставки и правки: версия в журнале —
-- ровно то, что назвал сервер, а факт локального изменения держит `dirty`.
-- Триггеры удаления этого не знали и прибавляли единицу: надгробие несло
-- версию N+1, и ОДНА чужая правка (серверная версия тоже N+1) выглядела как
-- эхо собственной отправки и тихо пропускалась. Своё неотправленное удаление
-- тогда не отменялось, и чужая правка не доезжала. Только две чужие правки
-- проходили.
--
-- Сервер принимает удаление при любой версии (`routes/sync.ts`: «удаление
-- побеждает изменение»), так что отправка надгробия с известной версией
-- безопасна. Уже лежащие в журнале неотправленные надгробия остаются с
-- прежней прибавкой; пока они не уедут, чужая правка с версией ровно на
-- единицу выше известной по-прежнему считается эхом.

DROP TRIGGER IF EXISTS groups_sync_delete;

CREATE TRIGGER groups_sync_delete AFTER DELETE ON groups
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('groups', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS hosts_sync_delete;

CREATE TRIGGER hosts_sync_delete AFTER DELETE ON hosts
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('hosts', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS identities_sync_delete;

CREATE TRIGGER identities_sync_delete AFTER DELETE ON identities
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('identities', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS snippets_sync_delete;

CREATE TRIGGER snippets_sync_delete AFTER DELETE ON snippets
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('snippets', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS port_forwards_sync_delete;

CREATE TRIGGER port_forwards_sync_delete AFTER DELETE ON port_forwards
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('port_forwards', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

DROP TRIGGER IF EXISTS known_hosts_sync_delete;

CREATE TRIGGER known_hosts_sync_delete AFTER DELETE ON known_hosts
BEGIN
    INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at)
    VALUES ('known_hosts', OLD.sync_id, NULL, 1, 1, 1, CURRENT_TIMESTAMP)
    ON CONFLICT(kind, sync_id) DO UPDATE SET
        local_id = NULL, dirty = 1, deleted = 1, updated_at = CURRENT_TIMESTAMP;
END;

