-- «Защита»: итог по каждой мере прогона (как в событии protect://done), чтобы
-- журнал показывал, что вернулось, а что нет. Старые записи — NULL.
ALTER TABLE protect_runs ADD COLUMN outcomes TEXT;
