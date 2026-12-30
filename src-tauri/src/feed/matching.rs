//! Сверка пакетов сервера с лентой. Чистая функция: на входе лента и то, что
//! прочитано с сервера, на выходе итог. Ничего из этого не пишется в журнал,
//! отчёты о сбоях и не отдаётся агенту; список пакетов в памяти только на
//! время сверки, на диск и дальше идёт один итог.

use super::dpkg::{self, Installed};
use super::format::{Feed, Release, Severity, SeverityFrom};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// Ядро с сервера: версия работающего (`uname -r`). Не самое новое из установленных.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub release: String,
    /// Debian: версия исходника `linux` самого работающего ядра, из `uname -v`
    /// («… Debian 6.1.119-1 …»). Подписанный образ в Debian идёт из исходника
    /// `linux-signed-amd64` со своей нумерацией, а в ленте записано `linux`.
    pub debian_version: Option<String>,
}

/// `uname -v` в Debian: слово после «Debian», если оно похоже на версию.
pub fn parse_uname_v(text: &str) -> Option<String> {
    let mut words = text.split_whitespace();
    while let Some(w) = words.next() {
        if w == "Debian" {
            let v = words.next()?;
            let digit = v.starts_with(|c: char| c.is_ascii_digit());
            // Ядро из backports (`~bpo`) нумеруется иначе, чем штатное: версию с ним
            // с исправлением для штатного ядра не сравниваем.
            let plain = !v.contains("~bpo");
            return (digit && plain && super::format::valid_version(v)).then(|| v.to_string());
        }
    }
    None
}

/// `uname -r`: только то, что бывает в названии ядра.
pub fn clean_uname(text: &str) -> Option<Running> {
    let t = text.trim();
    let ok = (1..=64).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'~' | b'-' | b'_'));
    ok.then(|| Running {
        release: t.to_string(),
        debian_version: None,
    })
}

/// `ID` и `VERSION_ID` из `/etc/os-release`; `ID_LIKE` не смотрим.
pub fn parse_os_release(text: &str) -> Option<(String, String)> {
    let (mut id, mut version) = (None, None);
    for line in text.lines().take(200) {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'');
        let ok = (1..=32).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !ok {
            continue;
        }
        match key {
            "ID" => id = Some(value.to_string()),
            "VERSION_ID" => version = Some(value.to_string()),
            _ => {}
        }
    }
    Some((id?, version?))
}

/// Исключения сборщика (`server/feed/src/kernel.ts`): имена на `linux-`, не ядра.
const NOT_KERNEL: [&str; 10] = [
    "linux-apfs-rw",
    "linux-atm",
    "linux-base",
    "linux-ftpd",
    "linux-ftpd-ssl",
    "linux-igd",
    "linux-minidisc",
    "linux-show-player",
    "linux-user-chroot",
    "linux-wlan-ng",
];

/// Исходник ядра: `linux` и всё на `linux-`, кроме исключений сборщика и `linux-firmware*`.
pub fn is_kernel_source(source: &str) -> bool {
    (source == "linux" || source.starts_with("linux-"))
        && !NOT_KERNEL.contains(&source)
        && !source.starts_with("linux-firmware")
}

/// Двоичные пакеты работающего ядра. Образ в Ubuntu идёт из `linux-signed`,
/// модули — из `linux`; в Debian подписанный образ — из `linux-signed-amd64`.
fn running_kernel_binaries(r: &Running) -> [String; 4] {
    [
        format!("linux-image-{}", r.release),
        format!("linux-image-unsigned-{}", r.release),
        format!("linux-image-{}-unsigned", r.release),
        format!("linux-modules-{}", r.release),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub cve: String,
    pub kev: bool,
    /// `critical` | `high`; `None` — в ленте только из-за KEV.
    pub severity: Option<&'static str>,
    pub severity_from: Option<&'static str>,
    pub source: String,
    pub installed: String,
    /// `None` — исправления ещё нет.
    pub fixed: Option<String>,
    /// Исправление только в Ubuntu Pro: кнопки «исправить» нет.
    pub pro: bool,
    /// Это ядро: после обновления нужна перезагрузка.
    pub kernel: bool,
}

impl Match {
    /// Есть обычное исправление: не «ещё нет» и не «только Ubuntu Pro».
    pub fn fixable(&self) -> bool {
        self.fixed.is_some() && !self.pro
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub matches: Vec<Match>,
    /// Числа исходных пакетов, не CVE: экран и уведомление берут их отсюда.
    /// С обычным исправлением (ядро входит).
    pub fixable: usize,
    /// Сколько из них — с записью «используется в атаках».
    pub fixable_kev: usize,
    /// Используется в атаках, а обычного исправления нет.
    pub attacked_no_fix: usize,
    /// Пары «запись и пакет», которые не удалось сравнить (версия не разбирается,
    /// ядро не определено): показываются числом, не прячутся.
    pub cannot_compare: usize,
    /// Строки вывода `dpkg-query`, не прошедшие образцы.
    pub unparsed: usize,
    /// Список пакетов оказался неполным (вывод длиннее предела).
    pub truncated: bool,
    /// Ядро определено: работающее ядро найдено среди пакетов сервера.
    pub kernel_known: bool,
    /// В ленте для этого выпуска есть записи о ядре, но ни одну не удалось
    /// отнести к работающему ядру (другой вариант: linux-aws, HWE, иной исходник
    /// образа): это «нет данных», не «чисто»; записи вошли в `cannotCompare`.
    pub kernel_variant_unmatched: bool,
}

fn severity_text(s: Severity) -> &'static str {
    match s {
        Severity::Critical => "critical",
        Severity::High => "high",
    }
}

fn from_text(f: SeverityFrom) -> &'static str {
    match f {
        SeverityFrom::Ubuntu => "ubuntu",
        SeverityFrom::Debian => "debian",
    }
}

/// Строки пакетов работающего ядра: по тому, чем оно установлено.
fn kernel_rows<'a>(installed: &'a Installed, running: Option<&Running>) -> Vec<&'a dpkg::Row> {
    let Some(names) = running.map(running_kernel_binaries) else {
        return Vec::new();
    };
    installed
        .rows
        .iter()
        .filter(|r| names.iter().any(|n| *n == r.binary))
        .collect()
}

/// Версии исходника, которые на сервере считаются: у ядра — только работающее.
fn versions_of<'a>(
    source: &str,
    release: Release,
    installed: &'a Installed,
    kernel_rows: &[&'a dpkg::Row],
    running: Option<&'a Running>,
) -> Vec<&'a str> {
    if !is_kernel_source(source) {
        return installed
            .rows
            .iter()
            .filter(|r| r.source == source)
            .map(|r| r.source_version.as_str())
            .collect();
    }
    let mut found: Vec<&str> = kernel_rows
        .iter()
        .filter(|r| r.source == source)
        .map(|r| r.source_version.as_str())
        .collect();
    // Debian: подписанный образ идёт из другого исходника, версию `linux` берём
    // у самого ядра.
    let debian = matches!(release, Release::Debian12 | Release::Debian13);
    if found.is_empty() && debian && source == "linux" {
        found.extend(running.and_then(|r| r.debian_version.as_deref()));
    }
    found
}

/// Какие из пар (CVE, исходник) доказанно закрыты. Доказано: лента называет
/// исправленную версию и все установленные не ниже неё, либо список пакетов
/// полный и такого исходника на сервере нет. Запись пропала из ленты, версия не
/// сравнивается, ядро не определено — не доказано.
pub fn closed(
    feed: &Feed,
    release: Release,
    installed: &Installed,
    running: Option<&Running>,
    pairs: &[(String, String)],
) -> Vec<(String, String)> {
    let full = !installed.truncated && installed.unparsed == 0 && !installed.rows.is_empty();
    let kernel_rows = kernel_rows(installed, running);
    pairs
        .iter()
        .filter(|(cve, source)| {
            let versions = versions_of(source, release, installed, &kernel_rows, running);
            if versions.is_empty() {
                return full && !is_kernel_source(source);
            }
            let fixes: Vec<Option<&str>> = feed
                .items
                .iter()
                .filter(|i| i.cve == *cve)
                .flat_map(|i| &i.packages)
                .filter(|p| p.release == release && p.source == *source)
                .map(|p| p.fixed.as_deref())
                .collect();
            !fixes.is_empty()
                && fixes.iter().all(|fixed| {
                    fixed.is_some_and(|fixed| {
                        versions.iter().all(|v| {
                            matches!(
                                dpkg::compare(v, fixed),
                                Some(Ordering::Equal | Ordering::Greater)
                            )
                        })
                    })
                })
        })
        .cloned()
        .collect()
}

/// Число разных исходных пакетов среди подходящих записей.
fn sources(matches: &[Match], wanted: impl Fn(&Match) -> bool) -> usize {
    matches
        .iter()
        .filter(|m| wanted(m))
        .map(|m| m.source.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

/// Сверить. Уязвим: установленная версия исходника меньше исправленной, а если
/// исправления ещё нет, то достаточно того, что исходник установлен. Для ядра
/// берётся только работающее; не определено — «не удалось сравнить».
pub fn check(
    feed: &Feed,
    release: Release,
    installed: &Installed,
    running: Option<&Running>,
) -> Report {
    let kernel_rows = kernel_rows(installed, running);
    let mut report = Report {
        unparsed: installed.unparsed,
        truncated: installed.truncated,
        kernel_known: !kernel_rows.is_empty(),
        ..Default::default()
    };
    let (mut kernel_entries, mut kernel_compared) = (0usize, 0usize);
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for item in &feed.items {
        for pkg in item.packages.iter().filter(|p| p.release == release) {
            let kernel = is_kernel_source(&pkg.source);
            if kernel && running.is_none() {
                report.cannot_compare += 1;
                continue;
            }
            let versions = versions_of(&pkg.source, release, installed, &kernel_rows, running);
            if kernel {
                kernel_entries += 1;
                kernel_compared += usize::from(!versions.is_empty());
            }
            // Нет такого пакета (или другого варианта ядра): это «нет данных», не уязвимость.
            let Some(version) = pick(&versions, &mut report.cannot_compare) else {
                continue;
            };
            let vulnerable = match &pkg.fixed {
                None => true,
                Some(fixed) => match dpkg::compare(version, fixed) {
                    Some(Ordering::Less) => true,
                    Some(_) => false,
                    None => {
                        report.cannot_compare += 1;
                        continue;
                    }
                },
            };
            if !vulnerable {
                continue;
            }
            if !seen.insert((item.cve.clone(), pkg.source.clone(), version.to_string())) {
                continue;
            }
            report.matches.push(Match {
                cve: item.cve.clone(),
                kev: item.kev,
                severity: item.severity.map(|(s, _)| severity_text(s)),
                severity_from: item.severity.map(|(_, f)| from_text(f)),
                source: pkg.source.clone(),
                installed: version.to_string(),
                fixed: pkg.fixed.clone(),
                pro: pkg.pro,
                kernel,
            });
        }
    }
    if kernel_entries > 0 && kernel_compared == 0 {
        report.cannot_compare += kernel_entries;
        report.kernel_variant_unmatched = true;
    }
    report.fixable = sources(&report.matches, Match::fixable);
    report.fixable_kev = sources(&report.matches, |m| m.fixable() && m.kev);
    report.attacked_no_fix = sources(&report.matches, |m| !m.fixable() && m.kev);
    report
}

/// Из нескольких установленных версий одного исходника — самая старая: если
/// хоть одна ниже исправленной, пакет уязвим. Не сравнимые версии считаются.
fn pick<'a>(versions: &[&'a str], cannot: &mut usize) -> Option<&'a str> {
    let mut best: Option<&'a str> = None;
    for &v in versions {
        best = match best {
            None => Some(v),
            Some(b) => match dpkg::compare(v, b) {
                Some(Ordering::Less) => Some(v),
                Some(_) => Some(b),
                None => {
                    *cannot += 1;
                    Some(b)
                }
            },
        };
    }
    best
}

#[cfg(test)]
mod tests {
    use super::super::dpkg::{parse_installed, Row};
    use super::super::format::fixtures::*;
    use super::super::format::open;
    use super::*;

    fn feed() -> Feed {
        open(&signed(&sample_json(), 7), &[public(7)]).unwrap()
    }

    fn installed(rows: &[(&str, &str, &str)]) -> Installed {
        Installed {
            rows: rows
                .iter()
                .map(|(binary, source, version)| Row {
                    binary: binary.to_string(),
                    source: source.to_string(),
                    source_version: version.to_string(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn an_older_source_version_matches_and_a_fixed_one_does_not() {
        let old = installed(&[("libssl3", "openssl", "3.0.14-1")]);
        let r = check(&feed(), Release::Debian12, &old, None);
        assert_eq!(r.matches.len(), 1);
        let m = &r.matches[0];
        assert_eq!((m.cve.as_str(), m.source.as_str(), m.installed.as_str()), ("CVE-2024-1111", "openssl", "3.0.14-1"));
        assert_eq!(m.fixed.as_deref(), Some("3.0.15-1"));
        assert_eq!(m.severity, Some("high"));
        assert!(!m.kernel);
        let fixed = installed(&[("libssl3", "openssl", "3.0.15-1")]);
        assert!(check(&feed(), Release::Debian12, &fixed, None).matches.is_empty());
        let newer = installed(&[("libssl3", "openssl", "3.0.16-1")]);
        assert!(check(&feed(), Release::Debian12, &newer, None).matches.is_empty());
    }

    #[test]
    fn the_numbers_count_source_packages_not_records() {
        let mut v: serde_json::Value = serde_json::from_str(&sample_json()).unwrap();
        // Вторая запись о том же openssl, уже с атаками; третья — без исправления.
        v["items"][1]["packages"][0] =
            serde_json::json!({"release": "debian-12", "source": "openssl", "fixed": "3.0.15-1", "pro": false});
        let mut third = v["items"][1].clone();
        third["cve"] = "CVE-2024-3333".into();
        third["packages"][0]["fixed"] = serde_json::Value::Null;
        third["packages"][0]["source"] = "zlib".into();
        v["items"].as_array_mut().unwrap().push(third);
        let feed = open(&signed(&v.to_string(), 7), &[public(7)]).unwrap();
        let rows = installed(&[("libssl3", "openssl", "3.0.14-1"), ("zlib1g", "zlib", "1.2")]);
        let r = check(&feed, Release::Debian12, &rows, None);
        assert_eq!(r.matches.len(), 3);
        assert_eq!((r.fixable, r.fixable_kev, r.attacked_no_fix), (1, 1, 1));
    }

    #[test]
    fn a_pair_is_closed_only_when_it_is_proven() {
        let pair = |cve: &str, source: &str| (cve.to_string(), source.to_string());
        let ssl = [pair("CVE-2024-1111", "openssl")];
        let is_closed = |release, rows: &Installed, pairs: &[(String, String)]| {
            !closed(&feed(), release, rows, None, pairs).is_empty()
        };
        let old = installed(&[("libssl3", "openssl", "3.0.14-1")]);
        let new = installed(&[("libssl3", "openssl", "3.0.15-1")]);
        assert!(!is_closed(Release::Debian12, &old, &ssl));
        assert!(is_closed(Release::Debian12, &new, &ssl));
        // Одна из двух версий ещё старая.
        let both = installed(&[("libssl3", "openssl", "3.0.15-1"), ("old", "openssl", "3.0.14-1")]);
        assert!(!is_closed(Release::Debian12, &both, &ssl));
        // Исправления нет; записи в ленте нет.
        assert!(!is_closed(Release::Ubuntu2404, &new, &ssl));
        assert!(!is_closed(Release::Debian12, &new, &[pair("CVE-2020-1", "openssl")]));
        // Исходника нет: верим только полному и непустому списку.
        let mut other = installed(&[("bash", "bash", "5.2")]);
        assert!(is_closed(Release::Debian12, &other, &ssl));
        other.unparsed = 1;
        assert!(!is_closed(Release::Debian12, &other, &ssl));
        assert!(!is_closed(Release::Debian12, &installed(&[]), &ssl));
        // Ядро не определено — не доказано, что его нет.
        assert!(!is_closed(Release::Ubuntu2204, &new, &[pair("CVE-2024-2222", "linux")]));
    }

    #[test]
    fn no_fix_yet_matches_when_the_source_is_installed() {
        let rows = installed(&[("libssl3", "openssl", "3.0.13-0ubuntu3")]);
        let r = check(&feed(), Release::Ubuntu2404, &rows, None);
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].fixed, None);
        // Не установлен — не совпало.
        assert!(check(&feed(), Release::Ubuntu2404, &installed(&[]), None).matches.is_empty());
    }

    #[test]
    fn the_releases_of_other_systems_are_ignored() {
        let rows = installed(&[("libssl3", "openssl", "1.0")]);
        assert!(check(&feed(), Release::Debian13, &rows, None).matches.is_empty());
    }

    #[test]
    fn several_installed_versions_of_one_source_use_the_oldest() {
        let rows = installed(&[
            ("libssl3", "openssl", "3.0.16-1"),
            ("libssl3-old", "openssl", "3.0.14-1"),
        ]);
        let r = check(&feed(), Release::Debian12, &rows, None);
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].installed, "3.0.14-1");
    }

    #[test]
    fn the_kernel_is_judged_by_the_running_one_not_the_newest() {
        // Ubuntu 22.04: в ленте `linux` с исправлением 5.15.0-100.110 (только Pro).
        let rows = installed(&[
            ("linux-modules-5.15.0-90-generic", "linux", "5.15.0-90.100"),
            ("linux-image-5.15.0-90-generic", "linux-signed", "5.15.0-90.100"),
            ("linux-modules-5.15.0-105-generic", "linux", "5.15.0-105.115"),
        ]);
        let old = Running { release: "5.15.0-90-generic".into(), debian_version: None };
        let r = check(&feed(), Release::Ubuntu2204, &rows, Some(&old));
        assert_eq!(r.matches.len(), 1);
        assert!(r.matches[0].kernel && r.matches[0].pro);
        assert_eq!(r.matches[0].installed, "5.15.0-90.100");
        assert!(r.kernel_known);
        // Работающее — новое: уязвимости нет, хотя старое ядро ещё стоит.
        let new = Running { release: "5.15.0-105-generic".into(), debian_version: None };
        let r = check(&feed(), Release::Ubuntu2204, &rows, Some(&new));
        assert!(r.matches.is_empty());
    }

    #[test]
    fn an_unknown_running_kernel_is_cannot_compare_not_clean() {
        let rows = installed(&[("linux-modules-5.15.0-90-generic", "linux", "5.15.0-90.100")]);
        let r = check(&feed(), Release::Ubuntu2204, &rows, None);
        assert!(r.matches.is_empty());
        assert_eq!(r.cannot_compare, 1);
        assert!(!r.kernel_known);
    }

    #[test]
    fn a_kernel_flavour_missing_from_the_feed_is_no_data_not_a_match() {
        // Работает linux-aws, а в ленте `linux`: строк ядра с этим исходником нет.
        let rows = installed(&[("linux-modules-5.15.0-1050-aws", "linux-aws", "5.15.0-1050.55")]);
        let aws = Running { release: "5.15.0-1050-aws".into(), debian_version: None };
        let r = check(&feed(), Release::Ubuntu2204, &rows, Some(&aws));
        assert!(r.matches.is_empty());
        assert!(r.kernel_known);
        // Не тишина: запись о ядре осталась несравнённой и это помечено.
        assert!(r.kernel_variant_unmatched);
        assert_eq!(r.cannot_compare, 1);
    }

    #[test]
    fn debian_kernel_is_judged_by_the_version_the_kernel_reports() {
        // Образ из linux-signed-amd64, исходника linux среди пакетов нет.
        let rows = installed(&[("linux-image-6.1.0-18-amd64", "linux-signed-amd64", "6.1.76+1")]);
        let mut v: serde_json::Value = serde_json::from_str(&sample_json()).unwrap();
        v["items"][1]["packages"][0]["release"] = "debian-12".into();
        v["items"][1]["packages"][0]["pro"] = false.into();
        v["items"][1]["packages"][0]["fixed"] = "6.1.90-1".into();
        let feed = open(&signed(&v.to_string(), 7), &[public(7)]).unwrap();
        let mut run = Running { release: "6.1.0-18-amd64".into(), debian_version: None };
        // Версии ядра нет: не тишина, а «не удалось сравнить».
        let r = check(&feed, Release::Debian12, &rows, Some(&run));
        assert!(r.matches.is_empty() && r.kernel_variant_unmatched && r.cannot_compare >= 1);
        run.debian_version = Some("6.1.76-1".into());
        let r = check(&feed, Release::Debian12, &rows, Some(&run));
        assert!(!r.kernel_variant_unmatched);
        let m = r.matches.iter().find(|m| m.kernel).expect("ядро совпало");
        assert_eq!((m.source.as_str(), m.installed.as_str()), ("linux", "6.1.76-1"));
    }

    #[test]
    fn uname_v_gives_the_debian_version_and_nothing_else() {
        assert_eq!(
            parse_uname_v("#1 SMP PREEMPT_DYNAMIC Debian 6.1.119-1 (2024-11-22)").as_deref(),
            Some("6.1.119-1")
        );
        assert_eq!(parse_uname_v("#45-Ubuntu SMP PREEMPT_DYNAMIC Fri Aug 30"), None);
        assert_eq!(parse_uname_v("Debian"), None);
        assert_eq!(parse_uname_v("Debian bad version"), None);
        // Backports: не сравниваем.
        assert_eq!(parse_uname_v("#1 SMP Debian 6.12.9-1~bpo12+1 (2025-01-20)"), None);
    }

    #[test]
    fn an_unparsable_installed_version_is_counted() {
        let rows = installed(&[("libssl3", "openssl", "x:3.0")]);
        let r = check(&feed(), Release::Debian12, &rows, None);
        assert!(r.matches.is_empty());
        assert_eq!(r.cannot_compare, 1);
    }

    #[test]
    fn the_unparsed_and_truncated_marks_pass_through() {
        let got = parse_installed("garbage\nii |openssl|3.0.14-1|libssl3\n");
        let r = check(&feed(), Release::Debian12, &got, None);
        assert_eq!(r.unparsed, 1);
        assert_eq!(r.matches.len(), 1);
    }

    #[test]
    fn os_release_and_uname_are_taken_strictly() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n";
        assert_eq!(parse_os_release(text), Some(("ubuntu".into(), "24.04".into())));
        // Значение с лишними знаками пропускается целиком.
        assert_eq!(parse_os_release("ID=ub untu\nVERSION_ID=1\n"), None);
        assert_eq!(parse_os_release("VERSION_ID=12\n"), None);
        assert!(clean_uname("5.15.0-90-generic\n").is_some());
        assert!(clean_uname("5.15 0").is_none());
        assert!(clean_uname("").is_none());
        assert!(clean_uname(&"a".repeat(65)).is_none());
    }

    #[test]
    fn kernel_sources_are_linux_and_linux_dash() {
        assert!(is_kernel_source("linux") && is_kernel_source("linux-signed-amd64"));
        assert!(!is_kernel_source("linuxptp") && !is_kernel_source("openssl"));
        // Как у сборщика: не ядра.
        assert!(!is_kernel_source("linux-firmware") && !is_kernel_source("linux-base"));
        assert!(!is_kernel_source("linux-firmware-nonfree"));
    }
}
