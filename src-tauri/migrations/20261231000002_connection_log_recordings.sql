-- Записи сеансов становятся частью строки истории подключений: у строки
-- может быть несколько файлов (запись включали и выключали, а после
-- переподключения идёт новая строка с новым файлом).
--
-- Хранится только имя файла в каталоге записей. Удалили файл — строка и связь
-- остаются, окно покажет «файл удалён». Только на этом устройстве.
CREATE TABLE IF NOT EXISTS connection_log_recordings (
    id     INTEGER PRIMARY KEY,
    log_id INTEGER NOT NULL REFERENCES connection_log(id) ON DELETE CASCADE,
    name   TEXT NOT NULL,
    UNIQUE (log_id, name)
);

CREATE INDEX IF NOT EXISTS idx_connection_log_recordings_name
    ON connection_log_recordings (name);
