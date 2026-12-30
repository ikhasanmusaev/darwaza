-- Запись сеансов у сервера: как в общей настройке, всегда или никогда.
-- Пока устройство-локальная: на другие устройства не синхронизируется, как и
-- сама общая настройка «Записывать все сеансы» (`settings`).
ALTER TABLE hosts ADD COLUMN record_mode TEXT NOT NULL DEFAULT 'inherit'
    CHECK (record_mode IN ('inherit', 'always', 'never'));
