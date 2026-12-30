//! Графики и статистика сервера (#320): модель точки и расчёт скоростей.
//!
//! Данные берутся читающей пробой по SSH (`probe`), без агента на сервере.
//! Счётчики (процессор, сеть) растут, поэтому скорость считается ядром по
//! разнице двух проб; первая проба скорости не даёт. Всё, что пришло с
//! сервера, недоверенно: проверено и ограничено в `probe`.

pub mod history;
pub mod probe;

use probe::{CpuTimes, Raw};
use serde::Serialize;
use std::collections::HashMap;

/// Сколько интерфейсов, дисков и процессов отдаём окну.
pub const MAX_IFACES: usize = 12;
pub const MAX_DISKS: usize = 12;
pub const MAX_PROCS: usize = 8;

/// Счётчики одной пробы: то, с чем сравнивается следующая.
#[derive(Debug, Clone, Default)]
pub struct Counters {
    /// Момент пробы, миллисекунды.
    pub at_ms: i64,
    pub cpu: Option<CpuTimes>,
    /// Принято и отправлено по каждому интерфейсу.
    pub net: HashMap<String, (u64, u64)>,
}

impl Counters {
    pub fn of(raw: &Raw, at_ms: i64) -> Self {
        Self {
            at_ms,
            cpu: raw.cpu,
            net: raw
                .net
                .iter()
                .map(|i| (i.name.clone(), (i.rx_bytes, i.tx_bytes)))
                .collect(),
        }
    }
}

/// Одна точка графика. Это же строка истории (без процессов и дисков).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    /// Секунды Unix.
    pub ts: i64,
    /// Загрузка процессора, % (0–100). `None` — первая проба или сброс счётчика.
    pub cpu_pct: Option<f32>,
    pub mem_used_kb: u64,
    pub mem_total_kb: u64,
    pub swap_used_kb: u64,
    pub swap_total_kb: u64,
    /// Средняя нагрузка за 1, 5 и 15 минут.
    pub load: Option<[f32; 3]>,
    pub uptime_secs: Option<u64>,
    pub cores: Option<u32>,
    /// Скорость сети в сумме по интерфейсам, байт/с.
    pub net_rx_bps: Option<u64>,
    pub net_tx_bps: Option<u64>,
    /// Занятость корневого диска `/`, %.
    pub disk_root_pct: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskView {
    pub mount: String,
    pub device: String,
    pub total_kb: u64,
    pub used_kb: u64,
    pub pct: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IfaceView {
    pub name: String,
    pub rx_bps: Option<u64>,
    pub tx_bps: Option<u64>,
}

/// Что окно получает на каждую пробу.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub point: Point,
    pub disks: Vec<DiskView>,
    pub ifaces: Vec<IfaceView>,
    /// Ядро и дистрибутив одной строкой (`Linux 6.1.0`), очищено.
    pub os: Option<String>,
    pub procs_cpu: ProcsView,
    pub procs_mem: ProcsView,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "list", rename_all = "camelCase")]
pub enum ProcsView {
    Ok(Vec<probe::Proc>),
    /// На сервере нет `ps` из procps (busybox и т. п.).
    NoTool,
}

fn pct(part: u64, whole: u64) -> Option<f32> {
    if whole == 0 {
        return None;
    }
    let value = part as f64 * 100.0 / whole as f64;
    Some(((value.clamp(0.0, 100.0) * 10.0).round() / 10.0) as f32)
}

/// Загрузка процессора между двумя пробами.
pub fn cpu_pct(prev: &CpuTimes, cur: &CpuTimes) -> Option<f32> {
    // Счётчики только растут: уменьшились — сервер перезагружался или
    // процессоры меняли; точку пропускаем.
    if cur.total < prev.total || cur.idle < prev.idle {
        return None;
    }
    let total = cur.total - prev.total;
    let idle = cur.idle - prev.idle;
    if total == 0 || idle > total {
        return None;
    }
    pct(total - idle, total)
}

fn rate(prev: u64, cur: u64, dt_ms: i64) -> Option<u64> {
    if cur < prev || dt_ms <= 0 {
        return None;
    }
    let delta = u128::from(cur - prev);
    u64::try_from(delta * 1000 / dt_ms as u128).ok()
}

/// Собрать выборку: сырые данные пробы и счётчики предыдущей.
pub fn build(raw: &Raw, prev: Option<&Counters>, at_ms: i64) -> Sample {
    let dt_ms = prev.map_or(0, |p| at_ms - p.at_ms);
    let cpu = match (prev.and_then(|p| p.cpu.as_ref()), raw.cpu.as_ref()) {
        (Some(p), Some(c)) if dt_ms > 0 => cpu_pct(p, c),
        _ => None,
    };

    let mut ifaces = Vec::new();
    let (mut rx_sum, mut tx_sum, mut any) = (0u64, 0u64, false);
    for iface in raw.net.iter().take(MAX_IFACES) {
        let before = prev.and_then(|p| p.net.get(&iface.name));
        let (rx, tx) = match before {
            Some(&(prx, ptx)) => (
                rate(prx, iface.rx_bytes, dt_ms),
                rate(ptx, iface.tx_bytes, dt_ms),
            ),
            None => (None, None),
        };
        if let (Some(r), Some(t)) = (rx, tx) {
            rx_sum = rx_sum.saturating_add(r);
            tx_sum = tx_sum.saturating_add(t);
            any = true;
        }
        ifaces.push(IfaceView {
            name: iface.name.clone(),
            rx_bps: rx,
            tx_bps: tx,
        });
    }

    let disks: Vec<DiskView> = raw
        .disks
        .iter()
        .take(MAX_DISKS)
        .map(|d| DiskView {
            mount: d.mount.clone(),
            device: d.device.clone(),
            total_kb: d.total_kb,
            used_kb: d.used_kb.min(d.total_kb),
            pct: pct(d.used_kb.min(d.total_kb), d.total_kb).map_or(0, |p| p.round() as u8),
        })
        .collect();
    let root = disks.iter().find(|d| d.mount == "/").map(|d| d.pct);

    let mem = &raw.mem;
    let used = mem.total_kb.saturating_sub(mem.available_kb);
    let point = Point {
        ts: at_ms.div_euclid(1000),
        cpu_pct: cpu,
        mem_used_kb: used.min(mem.total_kb),
        mem_total_kb: mem.total_kb,
        swap_used_kb: mem.swap_total_kb.saturating_sub(mem.swap_free_kb),
        swap_total_kb: mem.swap_total_kb,
        load: raw.load,
        uptime_secs: raw.uptime_secs,
        cores: raw.cores,
        net_rx_bps: any.then_some(rx_sum),
        net_tx_bps: any.then_some(tx_sum),
        disk_root_pct: root,
    };
    Sample {
        point,
        disks,
        ifaces,
        os: raw.os.clone(),
        procs_cpu: raw
            .procs_cpu
            .clone()
            .map_or(ProcsView::NoTool, ProcsView::Ok),
        procs_mem: raw
            .procs_mem
            .clone()
            .map_or(ProcsView::NoTool, ProcsView::Ok),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(total: u64, idle: u64) -> CpuTimes {
        CpuTimes { total, idle }
    }

    #[test]
    fn cpu_load_comes_from_the_difference_of_counters() {
        assert_eq!(cpu_pct(&times(1000, 900), &times(1200, 1000)), Some(50.0));
        assert_eq!(cpu_pct(&times(1000, 900), &times(1100, 1000)), Some(0.0));
    }

    #[test]
    fn a_reset_or_a_stalled_counter_gives_no_point() {
        assert_eq!(cpu_pct(&times(1000, 900), &times(500, 400)), None);
        assert_eq!(cpu_pct(&times(1000, 900), &times(1000, 900)), None);
        // Простоя прибавилось больше, чем всего времени: данные неверны.
        assert_eq!(cpu_pct(&times(1000, 100), &times(1010, 200)), None);
    }

    #[test]
    fn network_rates_use_the_elapsed_time_and_skip_resets() {
        assert_eq!(rate(1000, 6000, 5000), Some(1000));
        assert_eq!(rate(6000, 1000, 5000), None);
        assert_eq!(rate(1, 2, 0), None);
        assert_eq!(rate(0, u64::MAX, 1000), Some(u64::MAX));
    }
}
