//! D. Параметры ядра (`/proc/sys`), одной командой с именем файла у каждого
//! значения: отсутствующий ключ (старое ядро) не сдвигает остальные и сам не
//! находка.
//!
//! Исправление общее: один файл `/etc/sysctl.d/90-darwaza-harden.conf` и
//! `sysctl -p` по этому файлу. `ip_forward` не исправляем никогда: он нужен Docker,
//! VPN и k8s, выключение ломает их молча.

use super::facts::Collected;
use super::{CheckRow, Level, Reason};
use std::collections::HashMap;

const FIX_ASLR: &str = "echo 'kernel.randomize_va_space = 2' | sudo tee -a /etc/sysctl.d/90-darwaza-harden.conf && sudo sysctl -p /etc/sysctl.d/90-darwaza-harden.conf";
const FIX_LINKS: &str = "printf 'fs.protected_symlinks = 1\\nfs.protected_hardlinks = 1\\n' | sudo tee -a /etc/sysctl.d/90-darwaza-harden.conf && sudo sysctl -p /etc/sysctl.d/90-darwaza-harden.conf";
const FIX_KPTR: &str = "printf 'kernel.kptr_restrict = 1\\nkernel.dmesg_restrict = 1\\n' | sudo tee -a /etc/sysctl.d/90-darwaza-harden.conf && sudo sysctl -p /etc/sysctl.d/90-darwaza-harden.conf";
// В файл — только `all` и `default`: интерфейсы приходят и уходят, а их строки
// в файле остались бы навсегда. Нули нынешним интерфейсам — на месте, цикл по
// `/proc` (ядро учитывает и общее значение, и значение интерфейса).
const FIX_NET: &str = "printf 'net.ipv4.conf.all.accept_redirects = 0\\nnet.ipv4.conf.default.accept_redirects = 0\\nnet.ipv4.conf.all.send_redirects = 0\\nnet.ipv4.conf.default.send_redirects = 0\\nnet.ipv4.conf.all.accept_source_route = 0\\nnet.ipv4.conf.default.accept_source_route = 0\\n' | sudo tee -a /etc/sysctl.d/90-darwaza-harden.conf && sudo sysctl -p /etc/sysctl.d/90-darwaza-harden.conf && for f in /proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects; do echo 0 | sudo tee \"$f\" > /dev/null; done";
const FIX_SYNCOOKIES: &str = "echo 'net.ipv4.tcp_syncookies = 1' | sudo tee -a /etc/sysctl.d/90-darwaza-harden.conf && sudo sysctl -p /etc/sysctl.d/90-darwaza-harden.conf";

/// `/proc/sys/kernel/randomize_va_space:2` → `kernel.randomize_va_space` = 2.
pub fn parse_values(lines: &[String]) -> HashMap<String, i64> {
    let mut values = HashMap::new();
    // Сто строк не хватало: ключей по интерфейсам три на каждый.
    for line in lines.iter().take(400) {
        let Some((path, value)) = line.split_once(':') else {
            continue;
        };
        let Some(key) = path.strip_prefix("/proc/sys/") else {
            continue;
        };
        if let Ok(number) = value.trim().parse::<i64>() {
            values.insert(key.replace('/', "."), number);
        }
    }
    values
}

/// Строка проверки по набору ключей: плохо, если значение из `bad`.
fn check(
    id: &'static str,
    level: Level,
    fix: &'static str,
    values: &HashMap<String, i64>,
    keys: &[&str],
    is_bad: impl Fn(i64) -> bool,
) -> CheckRow {
    let mut row = CheckRow::passed(id);
    let mut seen = false;
    for key in keys {
        let Some(value) = values.get(*key) else {
            continue;
        };
        seen = true;
        if is_bad(*value) {
            row = if row.status == super::Status::Finding {
                row
            } else {
                CheckRow::finding(id, level).fix(fix)
            };
            row = row.quote(&format!("{key} = {value}"));
        }
    }
    if !seen {
        // Ни одного ключа нет (старое ядро, контейнер): не находка, но и не «пройдено».
        return CheckRow::not_checked(id, Reason::Incomplete);
    }
    row
}

pub fn rows(collected: &Collected) -> Vec<CheckRow> {
    const IDS: [&str; 6] = ["D1", "D2", "D4", "D6", "D7", "D8"];
    let out = match &collected.kernel {
        None => return Vec::new(),
        Some(Err(reason)) => {
            return IDS
                .into_iter()
                .map(|id| CheckRow::not_checked(id, *reason))
                .collect()
        }
        Some(Ok(out)) => out,
    };
    let values = out
        .get("sysctl")
        .map(|s| parse_values(&s.lines))
        .unwrap_or_default();
    // D6: перенаправления — у `all`, `default` и каждого нынешнего интерфейса
    // (кроме `lo`, у которого значения по умолчанию другие); маршрутизация от
    // источника — только у `all` и `default`: по интерфейсам это не находка.
    let net_keys: Vec<String> = {
        let mut keys: Vec<String> = values
            .keys()
            .filter(|k| {
                k.strip_prefix("net.ipv4.conf.").is_some_and(|rest| {
                    let redirects = ["accept_redirects", "send_redirects"]
                        .iter()
                        .any(|p| rest.ends_with(&format!(".{p}")));
                    let source_route = rest == "all.accept_source_route"
                        || rest == "default.accept_source_route";
                    (redirects && !rest.starts_with("lo.")) || source_route
                })
            })
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    let net_refs: Vec<&str> = net_keys.iter().map(String::as_str).collect();
    let mut rows = vec![
        check(
            "D1",
            Level::Medium,
            FIX_ASLR,
            &values,
            &["kernel.randomize_va_space"],
            |v| v < 2,
        ),
        check(
            "D2",
            Level::Medium,
            FIX_LINKS,
            &values,
            &["fs.protected_symlinks", "fs.protected_hardlinks"],
            |v| v == 0,
        ),
        check(
            "D4",
            Level::Low,
            FIX_KPTR,
            &values,
            &["kernel.kptr_restrict", "kernel.dmesg_restrict"],
            |v| v == 0,
        ),
        check(
            "D6",
            Level::Low,
            FIX_NET,
            &values,
            &net_refs,
            |v| v == 1,
        ),
        check(
            "D7",
            Level::Low,
            FIX_SYNCOOKIES,
            &values,
            &["net.ipv4.tcp_syncookies"],
            |v| v == 0,
        ),
    ];
    // D8: пересылка нужна Docker, VPN и k8s — только сведение, без исправления.
    let mut d8 = check(
        "D8",
        Level::Info,
        "",
        &values,
        &["net.ipv4.ip_forward"],
        |v| v == 1,
    );
    d8.fix = None;
    rows.push(d8);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::text::Output;
    use crate::audit::Status;

    fn collected(sysctl: &str) -> Collected {
        Collected {
            kernel: Some(Output::parse(&format!(
                "DZAUDIT1\n@@sysctl\n{sysctl}@@ntp\n@@end\n"
            ))),
            ..Collected::default()
        }
    }

    fn row(c: &Collected, id: &str) -> CheckRow {
        rows(c).into_iter().find(|r| r.id == id).unwrap()
    }

    #[test]
    fn weak_values_are_found_and_good_ones_pass() {
        let c = collected(
            "/proc/sys/kernel/randomize_va_space:0\n/proc/sys/fs/protected_symlinks:1\n/proc/sys/fs/protected_hardlinks:0\n/proc/sys/net/ipv4/tcp_syncookies:1\n",
        );
        assert_eq!(row(&c, "D1").severity, Some(Level::Medium));
        let d2 = row(&c, "D2");
        assert_eq!(d2.severity, Some(Level::Medium));
        assert_eq!(d2.evidence, ["fs.protected_hardlinks = 0"]);
        assert_eq!(row(&c, "D7").status, Status::Passed);
    }

    #[test]
    fn a_missing_key_does_not_shift_the_others_and_is_not_a_finding() {
        let c = collected("/proc/sys/kernel/randomize_va_space:2\n");
        assert_eq!(row(&c, "D1").status, Status::Passed);
        assert_eq!(row(&c, "D2").status, Status::NotChecked);
    }

    #[test]
    fn ip_forward_is_information_without_a_fix() {
        let c = collected("/proc/sys/net/ipv4/ip_forward:1\n");
        let d8 = row(&c, "D8");
        assert_eq!(d8.severity, Some(Level::Info));
        assert!(d8.fix.is_none());
    }

    #[test]
    fn redirects_are_checked_on_all_default_and_each_interface() {
        // `all` в порядке, а у интерфейса и у `default` — нет.
        let c = collected(
            "/proc/sys/net/ipv4/conf/all/accept_redirects:0\n\
             /proc/sys/net/ipv4/conf/default/accept_redirects:1\n\
             /proc/sys/net/ipv4/conf/eth0/send_redirects:1\n\
             /proc/sys/net/ipv4/conf/lo/accept_redirects:1\n",
        );
        let d6 = row(&c, "D6");
        assert_eq!(d6.status, Status::Finding);
        assert_eq!(
            d6.evidence,
            [
                "net.ipv4.conf.default.accept_redirects = 1",
                "net.ipv4.conf.eth0.send_redirects = 1"
            ],
            "lo не в счёт"
        );
        // Всё в порядке на всех — проходит.
        let ok = collected(
            "/proc/sys/net/ipv4/conf/all/accept_redirects:0\n\
             /proc/sys/net/ipv4/conf/eth0/accept_redirects:0\n",
        );
        assert_eq!(row(&ok, "D6").status, Status::Passed);
        // Исправление пишет в файл только `all` и `default`, а нули нынешним
        // интерфейсам ставит на месте.
        assert!(FIX_NET.contains("/proc/sys/net/ipv4/conf/*/accept_redirects"));
        assert!(FIX_NET.contains("net.ipv4.conf.all.accept_source_route = 0"));
        assert!(!FIX_NET.contains("eth"));
        let tee_file = FIX_NET.split("sysctl -p").next().unwrap();
        assert!(!tee_file.contains("conf/*"), "интерфейсов в файле нет");
        // По интерфейсам маршрутизация от источника не находка.
        let src = collected(
            "/proc/sys/net/ipv4/conf/all/accept_source_route:0\n\
             /proc/sys/net/ipv4/conf/eth0/accept_source_route:1\n",
        );
        assert_eq!(row(&src, "D6").status, Status::Passed);
    }

    #[test]
    fn junk_values_are_ignored() {
        let values = parse_values(&[
            "/proc/sys/kernel/randomize_va_space:abc".to_string(),
            "no colon".to_string(),
            "/etc/passwd:1".to_string(),
        ]);
        assert!(values.is_empty());
    }
}
