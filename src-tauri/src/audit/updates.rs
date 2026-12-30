//! C. Обновления и поддержка дистрибутива.
//!
//! Ничего не меняется и в сеть не ходит: `apt-get -s` — симуляция без
//! блокировки, `apt-get update` не запускается. Без свежих списков пакетов
//! «обновлений нет» нельзя принять на веру: тогда это «не проверено».

use super::eol::{self, Support};
use super::facts::Collected;
use super::text::{is_plain_name, version_cmp, Output};
use super::{CheckRow, Distro, Level, Reason};
use chrono::Utc;

const STALE_DAYS: i64 = 7;
const MAX_NAMES: usize = 5000;

const FIX_UPGRADE_APT: &str = "sudo apt-get update && sudo apt-get upgrade";
const FIX_UPGRADE_DNF: &str = "sudo dnf upgrade --security";
const FIX_REBOOT: &str = "sudo reboot";
const FIX_AUTO_APT: &str =
    "sudo apt-get install unattended-upgrades && sudo dpkg-reconfigure -plow unattended-upgrades";
const FIX_AUTO_DNF: &str =
    "sudo dnf install dnf-automatic && sudo systemctl enable --now dnf-automatic-install.timer";

#[derive(Debug, Default)]
pub struct OsRelease {
    pub id: String,
    pub version_id: String,
}

/// `ID=` и `VERSION_ID=` из `/etc/os-release` (значения могут быть в кавычках).
pub fn parse_os_release(lines: &[String]) -> OsRelease {
    let mut os = OsRelease::default();
    for line in lines.iter().take(200) {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_ascii_lowercase();
        let value = if value.len() <= 40 && is_plain_name(&value.replace(' ', "_")) {
            value
        } else {
            continue;
        };
        match key.trim() {
            "ID" if os.id.is_empty() => os.id = value,
            "VERSION_ID" if os.version_id.is_empty() => os.version_id = value,
            _ => {}
        }
    }
    os
}

#[derive(Debug, PartialEq)]
pub struct AptSim {
    pub rc: i32,
    pub security: Vec<String>,
}

/// Строки `Inst …` и `RC=`. Безопасность — `-security` в источниках
/// (Ubuntu) или `Debian-Security` (Debian).
pub fn parse_apt_sim(lines: &[String]) -> Option<AptSim> {
    let mut rc = None;
    let mut security = Vec::new();
    for line in lines.iter().take(MAX_NAMES) {
        if let Some(code) = line.strip_prefix("RC=") {
            rc = code.trim().parse::<i32>().ok();
        } else if let Some(rest) = line.strip_prefix("Inst ") {
            let lower = rest.to_ascii_lowercase();
            if lower.contains("-security") || lower.contains("debian-security") {
                let name = rest.split_whitespace().next().unwrap_or("");
                if is_plain_name(name) {
                    security.push(name.to_string());
                }
            }
        }
    }
    rc.map(|rc| AptSim { rc, security })
}

#[derive(Debug, PartialEq)]
pub struct DnfSim {
    pub rc: i32,
    pub packages: usize,
}

/// Первая строка — `RC=…`, дальше вывод `dnf check-update`: строки пакетов —
/// `имя.арх версия репозиторий` (три поля, у имени есть точка).
pub fn parse_dnf_sim(lines: &[String]) -> Option<DnfSim> {
    let rc = lines
        .first()?
        .strip_prefix("RC=")?
        .trim()
        .parse::<i32>()
        .ok()?;
    let packages = lines
        .iter()
        .skip(1)
        .take(MAX_NAMES)
        .filter(|l| {
            let fields: Vec<&str> = l.split_whitespace().collect();
            fields.len() == 3 && fields[0].contains('.') && !fields[0].ends_with(':')
        })
        .count();
    Some(DnfSim { rc, packages })
}

/// `APT::Periodic::Unattended-Upgrade "1";` → значение, не равное нулю.
fn periodic_enabled(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        l.starts_with("APT::Periodic::Unattended-Upgrade ")
            && l.split('"')
                .nth(1)
                .is_some_and(|v| v.trim().parse::<i64>().is_ok_and(|n| n != 0))
    })
}

/// Работающее ядро и ядра в `/boot` того же вида (суффикс после номера сборки).
fn flavor(version: &str) -> String {
    let parts: Vec<&str> = version.split('-').collect();
    if parts.len() >= 3 {
        parts[2..].join("-")
    } else {
        String::new()
    }
}

pub fn newer_kernel(running: &str, boot: &[String]) -> Option<String> {
    let want = flavor(running);
    boot.iter()
        .filter_map(|name| name.strip_prefix("vmlinuz-"))
        .filter(|v| is_plain_name(v) && flavor(v) == want)
        .filter(|v| version_cmp(v, running) == std::cmp::Ordering::Greater)
        .max_by(|a, b| version_cmp(a, b))
        .map(str::to_string)
}

struct Data<'a> {
    out: &'a Output,
    root: bool,
    apt: bool,
    dnf: bool,
    /// dnf5: кэш в другом месте, проверка по кэшу не работает.
    dnf5: bool,
    os: OsRelease,
}

fn first<'a>(out: &'a Output, name: &str) -> Option<&'a str> {
    out.get(name)
        .and_then(|s| s.lines.first())
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
}

fn data(out: &Output) -> Data<'_> {
    let pm: Vec<&str> = out
        .get("pm")
        .map(|s| s.lines.iter().map(|l| l.trim()).collect())
        .unwrap_or_default();
    Data {
        out,
        root: out.is_root(),
        apt: pm.contains(&"apt"),
        dnf: pm.contains(&"dnf"),
        dnf5: pm.contains(&"dnf5"),
        os: out
            .get("osrel")
            .map(|s| parse_os_release(&s.lines))
            .unwrap_or_default(),
    }
}

fn auto_updates(d: &Data) -> bool {
    if d.apt {
        let periodic = d
            .out
            .get("periodic")
            .map(|s| periodic_enabled(&s.lines))
            .unwrap_or(false);
        let installed = d
            .out
            .get("uu")
            .is_some_and(|s| s.lines.iter().any(|l| l.contains("install ok installed")));
        periodic && installed
    } else if d.dnf {
        d.out
            .get("dnfauto")
            .is_some_and(|s| s.lines.iter().any(|l| l.trim() == "timer enabled"))
    } else {
        false
    }
}

/// Менеджер пакетов сервера: `Some(true)` — apt, `Some(false)` — dnf, `None` — не знаем.
pub fn uses_apt(collected: &Collected) -> Option<bool> {
    let Some(Ok(out)) = &collected.updates else {
        return None;
    };
    let d = data(out);
    if d.apt {
        Some(true)
    } else if d.dnf {
        Some(false)
    } else {
        None
    }
}

/// Ubuntu, чья обычная поддержка кончилась, а ESM не подключён.
fn esm_missing(out: &Output, d: &Data) -> bool {
    d.os.id == "ubuntu"
        && !has_esm(out)
        && matches!(
            eol::support(&d.os.id, &d.os.version_id, Utc::now().date_naive()),
            Support::Extended
        )
}

/// Подключён ли Ubuntu ESM (Pro): в `sources.list.d` есть его источник.
fn has_esm(out: &Output) -> bool {
    out.get("esm")
        .is_some_and(|s| s.lines.iter().any(|l| l.contains("ubuntu-esm-infra")))
}

/// Поддерживается ли дистрибутив — для итога и для C6.
pub fn support_of(collected: &Collected) -> Option<(Distro, Support)> {
    let out = match &collected.updates {
        Some(Ok(out)) => out,
        _ => return None,
    };
    let d = data(out);
    if d.os.id.is_empty() {
        return None;
    }
    let mut support = eol::support(&d.os.id, &d.os.version_id, Utc::now().date_naive());
    // Ubuntu после конца обычной поддержки без ESM — обновлений безопасности
    // нет, это то же, что конец поддержки. Debian LTS остаётся «расширенной».
    if support == Support::Extended && d.os.id == "ubuntu" && !has_esm(out) {
        support = Support::Ended;
    }
    Some((
        Distro {
            id: d.os.id,
            version: d.os.version_id,
        },
        support,
    ))
}

pub fn rows(collected: &Collected) -> Vec<CheckRow> {
    const IDS: [&str; 6] = ["C1", "C2", "C3", "C4", "C5", "C6"];
    let out = match &collected.updates {
        None => return Vec::new(),
        Some(Err(reason)) => {
            return IDS
                .into_iter()
                .map(|id| CheckRow::not_checked(id, *reason))
                .collect()
        }
        Some(Ok(out)) => out,
    };
    let d = data(out);
    let auto = auto_updates(&d);
    let now: Option<i64> = first(out, "now").and_then(|v| v.parse().ok());
    let stamp: Option<i64> = first(out, "aptstamp").and_then(|v| v.parse().ok());
    let age_days = match (now, stamp) {
        (Some(now), Some(stamp)) if now >= stamp => Some((now - stamp) / 86_400),
        _ => None,
    };
    let mut rows = Vec::new();

    // C1
    rows.push(if d.apt {
        match (
            age_days,
            out.get("aptsim").and_then(|s| parse_apt_sim(&s.lines)),
        ) {
            (None, _) => CheckRow::not_checked("C1", Reason::Incomplete),
            (Some(days), _) if days > STALE_DAYS => CheckRow::not_checked("C1", Reason::Stale),
            (_, None) => CheckRow::not_checked("C1", Reason::UnexpectedExit),
            (_, Some(sim)) if sim.rc == 124 => CheckRow::not_checked("C1", Reason::Timeout),
            (_, Some(sim)) if sim.rc != 0 => CheckRow::not_checked("C1", Reason::UnexpectedExit),
            (_, Some(sim)) if sim.security.is_empty() => CheckRow::passed("C1"),
            (_, Some(sim)) => {
                let level = if auto { Level::Low } else { Level::High };
                let mut row = CheckRow::finding("C1", level)
                    .fix(FIX_UPGRADE_APT)
                    .num("count", sim.security.len() as i64);
                for name in &sim.security {
                    row = row.quote(name);
                }
                row
            }
        }
    } else if d.dnf {
        if matches!(d.os.id.as_str(), "centos") || d.dnf5 {
            CheckRow::unsupported("C1")
        } else if !d.root {
            CheckRow::not_checked("C1", Reason::NeedsPrivileges)
        } else {
            match out.get("dnfsim").and_then(|s| parse_dnf_sim(&s.lines)) {
                None => CheckRow::not_checked("C1", Reason::UnexpectedExit),
                // `dnf -C` читает только кэш: устаревший кэш ничего не говорит.
                // Оговорка `dnfCache`: окно подсказывает обновить кэш (`dnf clean all`).
                Some(_) if first(out, "dnfcache") != Some("fresh") => {
                    CheckRow::not_checked("C1", Reason::Stale).qual("dnfCache")
                }
                // Код 100 при нуле разобранных строк — вывод не разобрался.
                Some(sim) if sim.rc == 100 && sim.packages == 0 => {
                    CheckRow::not_checked("C1", Reason::UnexpectedExit)
                }
                // Код 100 — «обновления есть», это не ошибка.
                Some(sim) if sim.rc == 100 && sim.packages > 0 => {
                    let level = if auto { Level::Low } else { Level::High };
                    CheckRow::finding("C1", level)
                        .fix(FIX_UPGRADE_DNF)
                        .num("count", sim.packages as i64)
                }
                Some(sim) if sim.rc == 0 => CheckRow::passed("C1"),
                Some(sim) if sim.rc == 124 => CheckRow::not_checked("C1", Reason::Timeout),
                Some(_) => CheckRow::not_checked("C1", Reason::UnexpectedExit),
            }
        }
    } else {
        CheckRow::unsupported("C1")
    });

    // C2
    rows.push(if d.apt {
        match age_days {
            None => CheckRow::not_checked("C2", Reason::Incomplete),
            Some(days) if days > STALE_DAYS => CheckRow::finding("C2", Level::Low)
                .fix("sudo apt-get update")
                .num("days", days),
            Some(_) => CheckRow::passed("C2"),
        }
    } else {
        CheckRow::unsupported("C2")
    });

    // C3: нет файла — не «не нужна»; запасной признак — C4.
    let reboot_file = first(out, "reboot") == Some("yes");
    let needs_restarting = out
        .get("needsrestart")
        .and_then(|s| s.lines.first())
        .and_then(|l| l.trim().strip_prefix("rc="))
        .and_then(|v| v.parse::<i32>().ok());
    rows.push(if reboot_file {
        CheckRow::finding("C3", Level::Medium).fix(FIX_REBOOT)
    } else {
        match needs_restarting {
            Some(1) => CheckRow::finding("C3", Level::Medium).fix(FIX_REBOOT),
            Some(0) => CheckRow::passed("C3"),
            Some(_) => CheckRow::not_checked("C3", Reason::UnexpectedExit),
            None if d.apt => CheckRow::passed("C3"),
            None => CheckRow::not_checked("C3", Reason::NoTool),
        }
    });

    // C4
    let running = first(out, "uname").filter(|v| is_plain_name(v));
    let boot: Vec<String> = out
        .get("kernels")
        .map(|s| s.lines.clone())
        .unwrap_or_default();
    rows.push(match running {
        None => CheckRow::not_checked("C4", Reason::Incomplete),
        Some(_) if boot.is_empty() => CheckRow::not_checked("C4", Reason::Incomplete),
        Some(running) => match newer_kernel(running, &boot) {
            Some(newest) => CheckRow::finding("C4", Level::Medium)
                .fix(FIX_REBOOT)
                .text("running", running)
                .text("installed", &newest),
            None => CheckRow::passed("C4"),
        },
    });

    // C5
    rows.push(if d.apt || d.dnf {
        if auto {
            CheckRow::passed("C5")
        } else {
            let row = CheckRow::finding("C5", Level::Medium).fix(if d.apt {
                FIX_AUTO_APT
            } else {
                FIX_AUTO_DNF
            });
            // dnf-automatic в исправлении ставит все обновления, а не только
            // безопасности: окно должно сказать об этом (признак вместо
            // разбора текста команды).
            if d.apt {
                row
            } else {
                row.qual("allUpdates")
            }
        }
    } else {
        CheckRow::unsupported("C5")
    });

    // C6
    rows.push(match support_of(collected) {
        None => CheckRow::not_checked("C6", Reason::UnknownRelease),
        Some((distro, support)) => {
            let release = format!("{} {}", distro.id, distro.version);
            match support {
                Support::Supported => CheckRow::passed("C6"),
                Support::Extended => CheckRow::finding("C6", Level::Info)
                    .qual("extendedSupport")
                    .text("release", &release),
                Support::Ended => {
                    let row = CheckRow::finding("C6", Level::High).text("release", &release);
                    // Обычная поддержка Ubuntu кончилась, а Pro (ESM) не подключён.
                    if esm_missing(out, &d) {
                        row.qual("esmMissing")
                    } else {
                        row
                    }
                }
                Support::Unknown => {
                    CheckRow::not_checked("C6", Reason::UnknownRelease).text("release", &release)
                }
            }
        }
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    fn collected(text: &str) -> Collected {
        Collected {
            updates: Some(Output::parse(text)),
            ..Collected::default()
        }
    }

    fn row(c: &Collected, id: &str) -> CheckRow {
        rows(c).into_iter().find(|r| r.id == id).unwrap()
    }

    const DEBIAN_BASE: &str = "DZAUDIT1\n@@uid\n1000\n@@osrel\nID=ubuntu\nVERSION_ID=\"22.04\"\n@@uname\n5.15.0-91-generic\n@@now\n1000000\n@@kernels\nvmlinuz-5.15.0-91-generic\n@@reboot\n@@pm\napt\n@@aptstamp\n999000\n";

    #[test]
    fn security_updates_are_found_by_source_and_higher_without_auto_updates() {
        let text = format!(
            "{DEBIAN_BASE}@@aptsim\nInst libssl3 [3.0.2] (3.0.3 Ubuntu:22.04/jammy-security [amd64])\nInst vim [1] (2 Ubuntu:22.04/jammy-updates [amd64])\nRC=0\n@@periodic\n@@uu\n@@end\n"
        );
        let c1 = row(&collected(&text), "C1");
        assert_eq!(c1.severity, Some(Level::High));
        assert_eq!(c1.evidence, ["libssl3"]);

        let with_auto = format!(
            "{DEBIAN_BASE}@@aptsim\nInst libssl3 [3.0.2] (3.0.3 Ubuntu:22.04/jammy-security [amd64])\nRC=0\n@@periodic\nAPT::Periodic::Unattended-Upgrade \"1\";\n@@uu\nStatus: install ok installed\n@@end\n"
        );
        assert_eq!(row(&collected(&with_auto), "C1").severity, Some(Level::Low));
    }

    #[test]
    fn stale_lists_make_the_update_check_unchecked() {
        let stale = DEBIAN_BASE.replace("@@aptstamp\n999000", "@@aptstamp\n100");
        let text = format!("{stale}@@aptsim\nRC=0\n@@end\n");
        let c = collected(&text);
        assert_eq!(row(&c, "C1").not_checked_reason, Some(Reason::Stale));
        assert_eq!(row(&c, "C2").severity, Some(Level::Low));
    }

    #[test]
    fn a_failed_simulation_is_not_a_pass() {
        let text = format!("{DEBIAN_BASE}@@aptsim\nRC=100\n@@end\n");
        assert_eq!(
            row(&collected(&text), "C1").not_checked_reason,
            Some(Reason::UnexpectedExit)
        );
        let text = format!("{DEBIAN_BASE}@@aptsim\nRC=124\n@@end\n");
        assert_eq!(
            row(&collected(&text), "C1").not_checked_reason,
            Some(Reason::Timeout)
        );
    }

    #[test]
    fn the_dnf_auto_update_fix_says_it_installs_all_updates() {
        let base = "DZAUDIT1\n@@uid\n0\n@@osrel\nID=\"rocky\"\nVERSION_ID=\"9.3\"\n@@pm\ndnf\n";
        let c5 = row(&collected(&format!("{base}@@end\n")), "C5");
        assert_eq!(c5.severity, Some(Level::Medium));
        assert!(c5.qualifiers.contains(&"allUpdates"));
        // apt ставит безопасность (unattended-upgrades) — оговорки нет.
        let apt = row(&collected(&format!("{DEBIAN_BASE}@@end\n")), "C5");
        assert!(!apt.qualifiers.contains(&"allUpdates"));
    }

    #[test]
    fn dnf_needs_root_and_code_100_means_updates() {
        let base = "DZAUDIT1\n@@uid\n1000\n@@osrel\nID=\"rocky\"\nVERSION_ID=\"9.3\"\n@@pm\ndnf\n";
        let c = collected(&format!("{base}@@end\n"));
        assert_eq!(
            row(&c, "C1").not_checked_reason,
            Some(Reason::NeedsPrivileges)
        );

        let root = base.replace("1000", "0");
        let c = collected(&format!(
            "{root}@@dnfcache\nfresh\n@@dnfsim\nRC=100\nRC=100\nopenssl.x86_64 3.0 baseos\n@@end\n"
        ));
        let c1 = row(&c, "C1");
        assert_eq!(c1.severity, Some(Level::High));

        // Кэш устарел или его нет: `dnf -C` ничего не говорит.
        let c = collected(&format!(
            "{root}@@dnfcache\nstale\n@@dnfsim\nRC=0\nRC=0\n@@end\n"
        ));
        assert_eq!(row(&c, "C1").not_checked_reason, Some(Reason::Stale));
        // Код 100 без единой разобранной строки — не «пройдено» и не находка.
        let c = collected(&format!(
            "{root}@@dnfcache\nfresh\n@@dnfsim\nRC=100\nRC=100\n@@end\n"
        ));
        assert_eq!(
            row(&c, "C1").not_checked_reason,
            Some(Reason::UnexpectedExit)
        );
    }

    #[test]
    fn dnf5_is_not_supported_instead_of_reading_a_cache_it_cannot_see() {
        let c = collected(
            "DZAUDIT1\n@@uid\n0\n@@osrel\nID=fedora\nVERSION_ID=\"41\"\n@@pm\ndnf\ndnf5\n@@end\n",
        );
        assert_eq!(row(&c, "C1").status, crate::audit::Status::Unsupported);
    }

    #[test]
    fn ubuntu_after_standard_support_needs_esm_to_count_as_supported() {
        let old = DEBIAN_BASE.replace("VERSION_ID=\"22.04\"", "VERSION_ID=\"20.04\"");
        let without = collected(&format!("{old}@@esm\n@@end\n"));
        assert_eq!(row(&without, "C6").severity, Some(Level::High));
        assert!(row(&without, "C6").qualifiers.contains(&"esmMissing"));
        assert_eq!(support_of(&without).unwrap().1, Support::Ended);
        let with = collected(&format!("{old}@@esm\nubuntu-esm-infra.sources\n@@end\n"));
        assert_eq!(row(&with, "C6").severity, Some(Level::Info));
    }

    #[test]
    fn a_missing_reboot_file_is_not_proof_but_an_old_kernel_is_found() {
        let text = DEBIAN_BASE.replace(
            "vmlinuz-5.15.0-91-generic",
            "vmlinuz-5.15.0-91-generic\nvmlinuz-5.15.0-100-generic\nvmlinuz-6.1.0-13-cloud-amd64",
        );
        let c = collected(&format!("{text}@@aptsim\nRC=0\n@@end\n"));
        let c4 = row(&c, "C4");
        assert_eq!(c4.severity, Some(Level::Medium));
        assert!(matches!(
            c4.params.get("installed"),
            Some(crate::audit::Param::Text(v)) if v == "5.15.0-100-generic"
        ));
    }

    #[test]
    fn the_end_of_support_is_high_and_extended_support_is_info() {
        let old = DEBIAN_BASE.replace("VERSION_ID=\"22.04\"", "VERSION_ID=\"16.04\"");
        let c = collected(&format!("{old}@@aptsim\nRC=0\n@@end\n"));
        // 16.04: ESM до 2026-04-30; на 2026-12-22 и позже — конец.
        let level = row(&c, "C6").severity;
        assert!(matches!(level, Some(Level::High) | Some(Level::Info)));
        let unknown = DEBIAN_BASE.replace("VERSION_ID=\"22.04\"", "VERSION_ID=\"99.99\"");
        let c = collected(&format!("{unknown}@@aptsim\nRC=0\n@@end\n"));
        assert_eq!(
            row(&c, "C6").not_checked_reason,
            Some(Reason::UnknownRelease)
        );
    }

    #[test]
    fn os_release_values_with_junk_are_ignored() {
        let os = parse_os_release(&lines("ID=ub untu;rm\nID=debian\nVERSION_ID=\"12\""));
        assert_eq!(os.id, "debian");
        assert_eq!(os.version_id, "12");
    }

    #[test]
    fn garbage_never_panics() {
        for text in [
            "DZAUDIT1\n@@pm\napt\n@@aptsim\nRC=zz\nInst \n@@end\n",
            "DZAUDIT1\n@@uname\n\u{0}\n@@kernels\nvmlinuz-\n@@end\n",
        ] {
            let c = collected(text);
            let _ = rows(&c);
        }
    }
}
