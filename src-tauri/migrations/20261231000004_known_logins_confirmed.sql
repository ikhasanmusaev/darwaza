-- Подтверждение входов: новый адрес остаётся «новым», пока человек не подтвердил.
-- Уже записанные входы считаются подтверждёнными.
ALTER TABLE known_logins ADD COLUMN confirmed INTEGER NOT NULL DEFAULT 1;
