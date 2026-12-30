-- Счётчик изменений записи в журнале синхронизации (#315).
--
-- Отправка читает запись, шлёт её серверу и после ответа снимает отметку
-- «нужно отправить». Если за это время человек правил запись или удалил её,
-- отметка снималась зря, и правка не уезжала никогда. `updated_at` для
-- проверки не годится: он с точностью до секунды.
--
-- `seq` растёт при каждом изменении, помеченном к отправке. Отправка
-- запоминает его до чтения записи и снимает отметку, только если он тот же.

ALTER TABLE sync_journal ADD COLUMN seq INTEGER NOT NULL DEFAULT 0;

-- Срабатывает на отметку «нужно отправить» (триггеры таблиц делают её
-- вставкой с обновлением). Собственное обновление `seq` на `dirty`, `deleted`
-- и `updated_at` не влияет, так что повторно триггер не запускается.
CREATE TRIGGER IF NOT EXISTS sync_journal_seq
AFTER UPDATE OF dirty, deleted, updated_at ON sync_journal
WHEN NEW.dirty = 1
BEGIN
    UPDATE sync_journal SET seq = seq + 1
    WHERE kind = NEW.kind AND sync_id = NEW.sync_id;
END;
