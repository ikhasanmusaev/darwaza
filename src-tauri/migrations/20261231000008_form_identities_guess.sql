-- «Создана формой хоста» — отдельно то, что известно, и то, что угадано.
--
-- Миграция 20261231000001 пометила старые пароли по виду метки
-- «пользователь@адрес». Так же мог назвать запись и человек, заводя её руками, а
-- помеченную запись форма хоста вправе перезаписать новым паролем. Угаданному
-- такого права быть не должно.
--
-- `made_by_host_form` остаётся только у записей, созданных самой формой, — они
-- появились уже после той миграции. Угаданное переезжает в `maybe_host_form`: по
-- нему запись, которой никто не пользуется, лишь предлагается удалить, поимённо
-- и с подтверждением. Обе колонки живут только на этом устройстве.
ALTER TABLE identities ADD COLUMN maybe_host_form INTEGER NOT NULL DEFAULT 0
    CHECK (maybe_host_form IN (0, 1));

UPDATE identities SET made_by_host_form = 0, maybe_host_form = 1
 WHERE made_by_host_form = 1
   AND created_at <= COALESCE(
       (SELECT installed_on FROM _sqlx_migrations WHERE version = 20261231000001),
       CURRENT_TIMESTAMP);
