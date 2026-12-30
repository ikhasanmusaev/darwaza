//! Проба метрик: закрытый набор читающих команд и разбор их вывода.
//!
//! Одна команда `sh -c` под `env -i`: функции и переменные из `.bashrc` не
//! мешают. Работает без root. Командная строка процессов (`args`) не
//! собирается вообще: в ней бывают пароли и токены, берётся только `comm`.
//! Вывод недоверенный: у числа, строки и списка есть предел, имена очищаются.

use serde::Serialize;

/// Метка в первой строке вывода: всё, что оболочка входа напечатала раньше,
/// отбрасывается.
const LABEL: &str = "DZMETRICS1";
/// Предел всего вывода и одной строки.
const MAX_LINES: usize = 600;
const MAX_LINE_CHARS: usize = 400;

/// Сценарий пробы. Без одинарных кавычек: он лежит внутри `sh -c '…'`.
pub const SCRIPT: &str = concat!(
    "echo DZMETRICS1; ",
    "echo @@stat; head -n 1 /proc/stat; ",
    "echo @@mem; grep -e \"^MemTotal:\" -e \"^MemAvailable:\" -e \"^MemFree:\" -e \"^Buffers:\" -e \"^Cached:\" -e \"^SwapTotal:\" -e \"^SwapFree:\" /proc/meminfo; ",
    "echo @@load; cat /proc/loadavg; ",
    "echo @@up; cat /proc/uptime; ",
    "echo @@cores; nproc; ",
    "echo @@net; cat /proc/net/dev | head -n 200; ",
    // Каждый раздел ограничен в самом сценарии: на узле с сотнями контейнеров
    // длинный раздел не вытеснит конец вывода (`@@end`). `df` под `timeout`,
    // если он есть: зависшая сетевая точка не держит всю пробу.
    "echo @@df; if command -v timeout >/dev/null 2>&1; then timeout 5 df -P -k -l | head -n 200; else df -P -k -l | head -n 200; fi; ",
    // Процессы читаются одним запуском `ps`, порядок — `sort`.
    "P=$(ps -eo pid=,pcpu=,pmem=,rss=,comm= 2>/dev/null | head -n 5000); ",
    // `printf`, а не `echo`: `echo` в dash разбирает `\c` и `\n` в имени
    // процесса, и чужое имя оборвало бы вывод или вписало поддельную строку.
    "echo @@psc; printf \"%s\\n\" \"$P\" | sort -k2 -rn | head -n 8; ",
    "echo @@psm; printf \"%s\\n\" \"$P\" | sort -k4 -rn | head -n 8; ",
    "echo @@os; uname -sr; ",
    "echo @@end"
);

/// Программы пробы. Своя константа: `READ_ONLY` агента этим не расширяется.
pub const PROGRAMS: &[&str] = &[
    "echo", "head", "grep", "cat", "nproc", "df", "ps", "uname", "if", "else", "fi", "command",
    "timeout", "sort", "printf",
];

/// Обёртка: те же правила, что у аудита.
pub fn wrap() -> String {
    format!("/usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C /bin/sh -c '{SCRIPT}'")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    /// Сумма всех состояний без `guest` (он уже входит в `user`).
    pub total: u64,
    /// `idle` и `iowait`.
    pub idle: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemInfo {
    pub total_kb: u64,
    pub available_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    pub device: String,
    pub mount: String,
    pub total_kb: u64,
    pub used_kb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub rss_kb: u64,
}

/// Разобранный вывод одной пробы.
#[derive(Debug, Clone)]
pub struct Raw {
    pub cpu: Option<CpuTimes>,
    pub mem: MemInfo,
    pub load: Option<[f32; 3]>,
    pub uptime_secs: Option<u64>,
    pub cores: Option<u32>,
    pub net: Vec<Iface>,
    pub disks: Vec<Disk>,
    /// `None` — на сервере нет `ps` из procps.
    pub procs_cpu: Option<Vec<Proc>>,
    pub procs_mem: Option<Vec<Proc>>,
    pub os: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Метки нет вовсе: сценарий не запускался (например, `command=` в
    /// `authorized_keys` подменяет команду). Повторять бесполезно.
    NoLabel,
    /// Нет конца: оболочка вела себя не так, как ждём.
    Incomplete,
    /// Нет `/proc` (не Linux): метрики недоступны.
    Unsupported,
}

fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// Строка с сервера для показа: управляющие и невидимые знаки заменены на `?`,
/// длина ограничена.
pub fn clean(text: &str, max: usize) -> String {
    let mut out: String = text
        .trim()
        .chars()
        .take(max)
        .map(|c| if is_hidden(c) { '?' } else { c })
        .collect();
    if text.trim().chars().count() > max {
        out.push('…');
    }
    out
}

/// Имя интерфейса: буквы, цифры и `. _ - :`, не длиннее 32.
fn iface_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'@'))
}

/// Виртуальные интерфейсы контейнеров и мостов в сумму не входят.
fn iface_is_virtual(name: &str) -> bool {
    name == "lo"
        || ["veth", "docker", "br-", "virbr", "cni", "flannel", "cali"]
            .iter()
            .any(|p| name.starts_with(p))
}

fn sections(stdout: &str) -> Result<Vec<(String, Vec<&str>)>, Failure> {
    let mut lines = stdout.lines().take(MAX_LINES).peekable();
    // До метки может быть что угодно (баннер оболочки).
    loop {
        match lines.next() {
            Some(line) if line.trim() == LABEL => break,
            Some(_) => continue,
            None => return Err(Failure::NoLabel),
        }
    }
    let mut out: Vec<(String, Vec<&str>)> = Vec::new();
    let mut ended = false;
    for line in lines {
        if line.chars().count() > MAX_LINE_CHARS {
            continue;
        }
        if let Some(name) = line.trim().strip_prefix("@@") {
            if name == "end" {
                ended = true;
                break;
            }
            out.push((name.to_string(), Vec::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push(line);
        }
    }
    if ended {
        Ok(out)
    } else {
        Err(Failure::Incomplete)
    }
}

fn find<'a>(parts: &'a [(String, Vec<&'a str>)], name: &str) -> &'a [&'a str] {
    parts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, b)| b.as_slice())
        .unwrap_or(&[])
}

fn parse_cpu(lines: &[&str]) -> Option<CpuTimes> {
    let line = lines.first()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest уже в user).
    let values: Vec<u64> = parts
        .take(8)
        .map(|v| v.parse().ok())
        .collect::<Option<_>>()?;
    if values.len() < 4 {
        return None;
    }
    let total = values.iter().fold(0u64, |a, v| a.saturating_add(*v));
    let idle = values[3].saturating_add(values.get(4).copied().unwrap_or(0));
    Some(CpuTimes { total, idle })
}

fn parse_mem(lines: &[&str]) -> MemInfo {
    let value = |key: &str| -> Option<u64> {
        lines.iter().find_map(|l| {
            let rest = l.strip_prefix(key)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse().ok()
        })
    };
    let total = value("MemTotal").unwrap_or(0);
    // Нет `MemAvailable` (старое ядро): свободная, буферы и кэш.
    let available = value("MemAvailable").unwrap_or_else(|| {
        value("MemFree")
            .unwrap_or(0)
            .saturating_add(value("Buffers").unwrap_or(0))
            .saturating_add(value("Cached").unwrap_or(0))
    });
    MemInfo {
        total_kb: total,
        available_kb: available.min(total),
        swap_total_kb: value("SwapTotal").unwrap_or(0),
        swap_free_kb: value("SwapFree").unwrap_or(0),
    }
}

fn parse_load(lines: &[&str]) -> Option<[f32; 3]> {
    let mut parts = lines.first()?.split_whitespace();
    let mut next = || -> Option<f32> {
        let v: f32 = parts.next()?.parse().ok()?;
        (v.is_finite() && (0.0..100_000.0).contains(&v)).then_some(v)
    };
    Some([next()?, next()?, next()?])
}

fn parse_uptime(lines: &[&str]) -> Option<u64> {
    let v: f64 = lines.first()?.split_whitespace().next()?.parse().ok()?;
    (v.is_finite() && v >= 0.0).then_some(v as u64)
}

fn parse_net(lines: &[&str]) -> Vec<Iface> {
    lines
        .iter()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let name = name.trim();
            if !iface_name_ok(name) || iface_is_virtual(name) {
                return None;
            }
            let cols: Vec<&str> = rest.split_whitespace().collect();
            // Принято — первая колонка, отправлено — девятая.
            let rx = cols.first()?.parse().ok()?;
            let tx = cols.get(8)?.parse().ok()?;
            Some(Iface {
                name: name.to_string(),
                rx_bytes: rx,
                tx_bytes: tx,
            })
        })
        .take(super::MAX_IFACES)
        .collect()
}

fn pseudo_fs(device: &str, mount: &str) -> bool {
    [
        "tmpfs", "devtmpfs", "overlay", "squashfs", "efivarfs", "none", "udev",
    ]
    .iter()
    .any(|p| device.starts_with(p))
        || [
            "/proc",
            "/sys",
            "/dev",
            "/run",
            "/snap",
            "/var/lib/docker",
            "/var/lib/containers",
        ]
        .iter()
        .any(|p| mount == *p || mount.starts_with(&format!("{p}/")))
}

fn parse_df(lines: &[&str]) -> Vec<Disk> {
    lines
        .iter()
        .skip(1) // заголовок
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 6 {
                return None;
            }
            let total: u64 = cols[1].parse().ok()?;
            let used: u64 = cols[2].parse().ok()?;
            // Точка монтирования может содержать пробелы.
            let mount = clean(&cols[5..].join(" "), 120);
            let device = clean(cols[0], 60);
            if total == 0 || pseudo_fs(cols[0], &mount) {
                return None;
            }
            Some(Disk {
                device,
                mount,
                total_kb: total,
                used_kb: used,
            })
        })
        .take(super::MAX_DISKS)
        .collect()
}

fn parse_procs(lines: &[&str]) -> Option<Vec<Proc>> {
    if lines.iter().all(|l| l.trim().is_empty()) || lines.first().map(|l| l.trim()) == Some("notool")
    {
        return None;
    }
    Some(
        lines
            .iter()
            .filter_map(|line| {
                let mut cols = line.split_whitespace();
                let pid: u32 = cols.next()?.parse().ok()?;
                let cpu: f32 = cols.next()?.parse().ok()?;
                let mem: f32 = cols.next()?.parse().ok()?;
                let rss: u64 = cols.next()?.parse().ok()?;
                // Имя — всё остальное (в `comm` бывают пробелы).
                let name = clean(&cols.collect::<Vec<_>>().join(" "), 32);
                (cpu.is_finite() && mem.is_finite() && !name.is_empty()).then(|| Proc {
                    pid,
                    name,
                    cpu_pct: cpu.clamp(0.0, 100_000.0),
                    mem_pct: mem.clamp(0.0, 100.0),
                    rss_kb: rss,
                })
            })
            .take(super::MAX_PROCS)
            .collect(),
    )
}

/// Разобрать вывод пробы. Нет `/proc` — `Unsupported`; нет метки или конца —
/// `Incomplete`. Отдельный раздел, который не разобрался, остаётся пустым.
pub fn parse(stdout: &str) -> Result<Raw, Failure> {
    let parts = sections(stdout)?;
    let cpu = parse_cpu(find(&parts, "stat"));
    let mem = parse_mem(find(&parts, "mem"));
    if cpu.is_none() && mem.total_kb == 0 {
        return Err(Failure::Unsupported);
    }
    let cores = find(&parts, "cores")
        .first()
        .and_then(|l| l.trim().parse::<u32>().ok())
        .filter(|n| (1..=4096).contains(n));
    let os = find(&parts, "os")
        .first()
        .map(|l| clean(l, 60))
        .filter(|s| !s.is_empty());
    Ok(Raw {
        cpu,
        mem,
        load: parse_load(find(&parts, "load")),
        uptime_secs: parse_uptime(find(&parts, "up")),
        cores,
        net: parse_net(find(&parts, "net")),
        disks: parse_df(find(&parts, "df")),
        procs_cpu: parse_procs(find(&parts, "psc")),
        procs_mem: parse_procs(find(&parts, "psm")),
        os,
    })
}

#[cfg(test)]
pub const DEBIAN: &str = "DZMETRICS1
@@stat
cpu  4705 150 3120 85000 400 0 120 0 0 0
@@mem
MemTotal:        8000000 kB
MemFree:          500000 kB
MemAvailable:    5000000 kB
Buffers:          200000 kB
Cached:          3000000 kB
SwapTotal:       2000000 kB
SwapFree:        1500000 kB
@@load
0.52 0.40 0.31 1/300 12345
@@up
86400.55 170000.10
@@cores
4
@@net
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:  100000     100    0    0    0     0          0         0   100000     100    0    0    0     0       0          0
  eth0: 5000000    4000    0    0    0     0          0         0  2500000    3000    0    0    0     0       0          0
 veth1:      10       1    0    0    0     0          0         0       10       1    0    0    0     0       0          0
@@df
Filesystem     1024-blocks     Used Available Capacity Mounted on
/dev/sda1         50000000 20000000  28000000      42% /
tmpfs              4000000        0   4000000       0% /dev/shm
/dev/sdb1        100000000 90000000   9000000      91% /mnt/big data
@@psc
  PID %CPU %MEM   RSS COMMAND
 1234 55.5  2.0 160000 python3
  999  1.0  0.5  40000 Web Content
@@psm
  PID %CPU %MEM   RSS COMMAND
 2000  0.1 20.0 1600000 postgres
@@os
Linux 6.1.0-18-amd64
@@end
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_output_is_parsed_whole() {
        let raw = parse(DEBIAN).unwrap();
        assert_eq!(
            raw.cpu,
            Some(CpuTimes {
                total: 93495,
                idle: 85400
            })
        );
        assert_eq!(raw.mem.total_kb, 8_000_000);
        assert_eq!(raw.mem.available_kb, 5_000_000);
        assert_eq!(raw.load, Some([0.52, 0.40, 0.31]));
        assert_eq!(raw.uptime_secs, Some(86400));
        assert_eq!(raw.cores, Some(4));
        // Только eth0: `lo` и `veth*` не входят.
        assert_eq!(raw.net.len(), 1);
        assert_eq!(
            (raw.net[0].rx_bytes, raw.net[0].tx_bytes),
            (5_000_000, 2_500_000)
        );
        // tmpfs пропущен, пробел в точке монтирования сохранён.
        assert_eq!(raw.disks.len(), 2);
        assert_eq!(raw.disks[1].mount, "/mnt/big data");
        let procs = raw.procs_cpu.unwrap();
        assert_eq!(procs[1].name, "Web Content");
        assert_eq!(procs[0].rss_kb, 160_000);
        assert_eq!(raw.os.as_deref(), Some("Linux 6.1.0-18-amd64"));
    }

    #[test]
    fn a_banner_before_the_label_is_ignored_and_a_missing_end_is_incomplete() {
        let with_banner = format!("Welcome!\nMOTD\n{DEBIAN}");
        assert!(parse(&with_banner).is_ok());
        let cut = DEBIAN.replace("@@end\n", "");
        assert_eq!(parse(&cut).unwrap_err(), Failure::Incomplete);
        // Без метки сценарий не запускался вовсе: отдельная причина, без повторов.
        assert_eq!(parse("nothing").unwrap_err(), Failure::NoLabel);
    }

    #[test]
    fn no_proc_means_unsupported() {
        let text = "DZMETRICS1\n@@stat\n@@mem\n@@end\n";
        assert_eq!(parse(text).unwrap_err(), Failure::Unsupported);
    }

    #[test]
    fn busybox_without_procps_gives_no_process_lists_but_the_rest() {
        let text = DEBIAN
            .replace(
                "@@psc\n  PID %CPU %MEM   RSS COMMAND\n 1234 55.5  2.0 160000 python3\n  999  1.0  0.5  40000 Web Content\n",
                "@@psc\nnotool\n",
            );
        let raw = parse(&text).unwrap();
        assert!(raw.procs_cpu.is_none());
        assert!(raw.procs_mem.is_some());
        assert!(raw.cpu.is_some());
    }

    #[test]
    fn garbage_in_a_section_drops_only_that_section() {
        let text = DEBIAN
            .replace("0.52 0.40 0.31 1/300 12345", "abc def")
            .replace("86400.55 170000.10", "NaN")
            .replace(" 1234 55.5  2.0 160000 python3", " x y z w q");
        let raw = parse(&text).unwrap();
        assert_eq!(raw.load, None);
        assert_eq!(raw.uptime_secs, None);
        assert_eq!(raw.procs_cpu.unwrap().len(), 1);
        assert!(raw.cpu.is_some());
    }

    #[test]
    fn names_from_the_server_are_cleaned_and_cut() {
        let text = DEBIAN.replace("python3", "evil\u{1b}[31m\u{202e}name");
        let raw = parse(&text).unwrap();
        let name = &raw.procs_cpu.unwrap()[0].name;
        assert!(!name.contains('\u{1b}') && !name.contains('\u{202e}'));
        assert_eq!(clean(&"x".repeat(100), 10).chars().count(), 11);
        assert!(!iface_name_ok("eth0;rm"));
        assert!(!iface_name_ok(&"a".repeat(40)));
    }

    #[test]
    fn the_script_calls_only_known_programs_and_never_reads_arguments() {
        for word in SCRIPT
            .split(['|', ';'])
            .flat_map(|part| part.split("then"))
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let first = word
                .trim_start_matches("P=$(")
                .trim_start_matches("else")
                .trim_start_matches("if")
                .trim()
                .split_whitespace()
                .next()
                .unwrap_or("");
            assert!(
                PROGRAMS.contains(&first) || first.is_empty(),
                "команда {first:?} вне набора пробы"
            );
        }
        // Командная строка процессов не читается: ни `args`, ни `cmd`.
        for banned in ["args", "cmd", "command=", "cmdline", "/proc/[0-9]"] {
            assert!(!SCRIPT.contains(banned), "{banned}");
        }
        assert!(!SCRIPT.contains('\''), "одинарная кавычка ломает sh -c");
        assert!(wrap().starts_with("/usr/bin/env -i"));
    }
}
