-- История метрик сервера (#320): точка в минуту, пока открыт экран «Состояние».
-- Хранится локально, в синхронизацию не попадает. Список процессов, диски и
-- интерфейсы не пишутся вовсе: имена и нагрузка процессов чувствительны.

CREATE TABLE IF NOT EXISTS metrics_samples (
    host_id        INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    ts             INTEGER NOT NULL,
    cpu_pct        REAL,
    mem_used_kb    INTEGER NOT NULL,
    mem_total_kb   INTEGER NOT NULL,
    swap_used_kb   INTEGER NOT NULL,
    swap_total_kb  INTEGER NOT NULL,
    load1          REAL,
    disk_root_pct  INTEGER,
    net_rx_bps     INTEGER,
    net_tx_bps     INTEGER,
    -- `probe` — проба по SSH; позже `agent` (агент нагрузки, #287).
    source         TEXT NOT NULL DEFAULT 'probe',
    PRIMARY KEY (host_id, ts)
) WITHOUT ROWID;
