-- Откат через блоб прежнего формата (ревью v2, С2): у блоба v1 внутри нет
-- версии, и сервер мог бы вернуть старый под новым номером. Запоминаем, что
-- запись уже видели в формате v2: после этого v1 для неё не принимается.
ALTER TABLE sync_journal ADD COLUMN v2 INTEGER NOT NULL DEFAULT 0;

-- Где перевод в v2 уже прошёл, отправленные записи лежат на сервере в v2.
UPDATE sync_journal SET v2 = 1
 WHERE dirty = 0
   AND EXISTS (SELECT 1 FROM settings WHERE key = 'sync.records_v2');
