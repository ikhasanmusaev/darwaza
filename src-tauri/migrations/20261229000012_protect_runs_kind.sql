-- «Защита»: вид прогона — установка мер (apply) или «Снять меры Darwaza» (remove).
-- Записи до этой миграции — установка.
ALTER TABLE protect_runs ADD COLUMN kind TEXT NOT NULL DEFAULT 'apply';
