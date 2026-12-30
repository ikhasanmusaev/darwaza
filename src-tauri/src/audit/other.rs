//! G. Прочее: срок сертификатов (G1), синхронизация времени (G2).
//!
//! Проба TLS: адрес только `127.0.0.1`, порты из закрытого списка и только
//! слушающие, без STARTTLS. Срок печатает `openssl x509` на сервере,
//! сертификат в приложении не разбирается. Без имени сервер отдаёт
//! сертификат по умолчанию — остальных сайтов проба не видит, поэтому находка
//! так и называется (`defaultCert`). Самоподписанный — не находка.

use super::facts::Collected;
use super::text::Output;
use super::{CheckRow, Level, Reason};
use chrono::{NaiveDate, Utc};

const FIX_NTP: &str = "sudo timedatectl set-ntp true";

fn month(name: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES.iter().position(|m| *m == name).map(|i| i as u32 + 1)
}

/// `notAfter=Dec 31 23:59:59 2026 GMT` → момент в секундах Unix.
pub fn parse_not_after(line: &str) -> Option<i64> {
    let rest = line.trim().strip_prefix("notAfter=")?;
    let parts: Vec<&str> = rest.split_whitespace().collect();
    // Месяц, день, время, год, GMT.
    if parts.len() != 5 || parts[4] != "GMT" {
        return None;
    }
    let month = month(parts[0])?;
    let day: u32 = parts[1].parse().ok()?;
    let year: i32 = parts[3].parse().ok()?;
    let mut time = parts[2].split(':');
    let (h, m, s): (u32, u32, u32) = (
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
    );
    if time.next().is_some() {
        return None;
    }
    let moment = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(h, m, s)?;
    Some(moment.and_utc().timestamp())
}

#[derive(Debug, PartialEq)]
pub struct CertInfo {
    pub not_after: i64,
    pub self_signed: bool,
}

/// Строки `notAfter=…`, `issuer=…`, `subject=…`.
pub fn parse_cert(lines: &[String]) -> Option<CertInfo> {
    let not_after = lines.iter().find_map(|l| parse_not_after(l))?;
    let value = |key: &str| {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(key))
            .map(|v| v.trim().to_string())
    };
    let self_signed = match (value("issuer="), value("subject=")) {
        (Some(issuer), Some(subject)) => issuer == subject,
        _ => false,
    };
    Some(CertInfo {
        not_after,
        self_signed,
    })
}

/// Уровень по числу дней до конца: просрочен или меньше трёх — high, меньше
/// четырнадцати — medium.
pub fn level_for(days_left: i64) -> Option<Level> {
    if days_left < 3 {
        Some(Level::High)
    } else if days_left < 14 {
        Some(Level::Medium)
    } else {
        None
    }
}

fn days_left(not_after: i64, now: i64) -> i64 {
    // Просроченный: целые сутки вниз, чтобы «вчера» было −1, а не 0.
    (not_after - now).div_euclid(86_400)
}

pub fn g1(collected: &Collected, now: i64) -> CheckRow {
    let certs_out: Option<&Output> = match &collected.certs {
        Some(Ok(out)) => Some(out),
        _ => None,
    };
    if collected.tls.is_empty() && certs_out.is_none() {
        return match &collected.certs {
            Some(Err(reason)) => CheckRow::not_checked("G1", *reason),
            _ => CheckRow::passed("G1").qual("nothingToCheck"),
        };
    }
    // Нет openssl на сервере — «не проверено».
    let answered: Vec<&Output> = collected
        .tls
        .iter()
        .filter_map(|(_, r)| r.as_ref().ok())
        .collect();
    // Пустой список ответов (все пробы упали по сроку) — не «нет openssl».
    if !answered.is_empty()
        && answered
            .iter()
            .all(|out| out.get("tool").is_none_or_empty())
    {
        return CheckRow::not_checked("G1", Reason::NoTool);
    }

    let mut worst: Option<Level> = None;
    let mut row = CheckRow::passed("G1");
    let mut failed: Option<Reason> = None;
    let mut checked_any = false;

    for (port, result) in &collected.tls {
        let out = match result {
            Ok(out) => out,
            Err(reason) => {
                failed = Some(*reason);
                continue;
            }
        };
        let section = out.all("tls").next();
        let info = section.and_then(|s| parse_cert(&s.lines));
        let Some(info) = info else { continue };
        checked_any = true;
        if info.self_signed {
            continue;
        }
        let days = days_left(info.not_after, now);
        if let Some(level) = level_for(days) {
            if worst.is_none_or_lower(level) {
                worst = Some(level);
                row = CheckRow::finding("G1", level)
                    .qual("defaultCert")
                    .num("port", i64::from(*port))
                    .num("days", days);
            }
        }
    }

    if let Some(out) = certs_out {
        for section in out.all("cert") {
            let Some(info) = parse_cert(&section.lines) else {
                continue;
            };
            checked_any = true;
            let days = days_left(info.not_after, now);
            if let Some(level) = level_for(days) {
                if worst.is_none_or_lower(level) {
                    worst = Some(level);
                    row = CheckRow::finding("G1", level).num("days", days);
                }
                // Только данные сервера: путь к файлу; срок — в `days`.
                row = row.quote(&section.arg);
            }
        }
    }

    if worst.is_some() {
        return row;
    }
    if let Some(reason) = failed {
        if !checked_any {
            return CheckRow::not_checked("G1", reason);
        }
    }
    row.qual(if checked_any {
        "defaultCert"
    } else {
        "nothingToCheck"
    })
}

trait OptExt {
    fn is_none_or_lower(&self, level: Level) -> bool;
}

impl OptExt for Option<Level> {
    fn is_none_or_lower(&self, level: Level) -> bool {
        match self {
            None => true,
            Some(current) => *current < level,
        }
    }
}

trait SectionExt {
    fn is_none_or_empty(&self) -> bool;
}

impl SectionExt for Option<&super::text::Section> {
    fn is_none_or_empty(&self) -> bool {
        match self {
            None => true,
            Some(s) => !s.lines.iter().any(|l| l.trim() == "have"),
        }
    }
}

pub fn g2(collected: &Collected) -> CheckRow {
    let out = match &collected.kernel {
        None => return CheckRow::not_checked("G2", Reason::Incomplete),
        Some(Err(reason)) => return CheckRow::not_checked("G2", *reason),
        Some(Ok(out)) => out,
    };
    let value = out
        .get("ntp")
        .and_then(|s| {
            s.lines
                .iter()
                .find_map(|l| l.strip_prefix("NTPSynchronized="))
        })
        .map(|v| v.trim().to_string());
    match value.as_deref() {
        Some("yes") => CheckRow::passed("G2"),
        Some("no") => CheckRow::finding("G2", Level::Low).fix(FIX_NTP),
        _ => CheckRow::not_checked("G2", Reason::NoTool),
    }
}

pub fn rows(collected: &Collected) -> Vec<CheckRow> {
    let now = Utc::now().timestamp();
    let mut rows = Vec::new();
    if collected.tls_ran {
        rows.push(g1(collected, now));
    }
    if collected.kernel.is_some() {
        rows.push(g2(collected));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn tls(port: u16, body: &str) -> (u16, Result<Output, Reason>) {
        (
            port,
            Output::parse(&format!(
                "DZAUDIT1\n@@tool\nhave\n@@tls {port}\n{body}@@end\n"
            )),
        )
    }

    #[test]
    fn the_openssl_date_format_is_parsed_by_hand() {
        assert_eq!(
            parse_not_after("notAfter=Jan  1 00:00:00 1970 GMT"),
            Some(0)
        );
        assert_eq!(
            parse_not_after("notAfter=Dec 31 23:59:59 2026 GMT"),
            Some(1_798_761_599)
        );
        for junk in [
            "",
            "notAfter=",
            "notAfter=Foo 1 00:00:00 2026 GMT",
            "notAfter=Dec 32 00:00:00 2026 GMT",
            "notAfter=Dec 1 00:00 2026 GMT",
        ] {
            assert_eq!(parse_not_after(junk), None, "{junk}");
        }
    }

    fn cert_text(days: i64, issuer: &str) -> String {
        // notAfter = NOW + days суток. Используем сутки без перехода месяцев — берём готовую дату.
        let moment = chrono::DateTime::from_timestamp(NOW + days * 86_400 + 60, 0).unwrap();
        format!(
            "notAfter={}\nissuer={issuer}\nsubject=CN=site\n",
            moment.format("%b %e %H:%M:%S %Y GMT")
        )
    }

    #[test]
    fn expiry_levels_follow_the_days_left() {
        assert_eq!(level_for(-1), Some(Level::High));
        assert_eq!(level_for(2), Some(Level::High));
        assert_eq!(level_for(10), Some(Level::Medium));
        assert_eq!(level_for(14), None);
    }

    #[test]
    fn a_default_certificate_about_to_expire_is_a_finding_on_the_port() {
        let collected = Collected {
            tls: vec![tls(443, &cert_text(5, "CN=CA"))],
            certs: Some(Output::parse(
                "DZAUDIT1\n@@uid\n1000\n@@tool\nhave\n@@end\n",
            )),
            ..Collected::default()
        };
        let row = g1(&collected, NOW);
        assert_eq!(row.severity, Some(Level::Medium));
        assert!(row.qualifiers.contains(&"defaultCert"));
    }

    #[test]
    fn a_self_signed_certificate_is_not_a_finding() {
        let collected = Collected {
            tls: vec![tls(443, &cert_text(-30, "CN=site"))],
            ..Collected::default()
        };
        assert_eq!(g1(&collected, NOW).status, crate::audit::Status::Passed);
    }

    #[test]
    fn a_failed_probe_is_unchecked() {
        let collected = Collected {
            tls: vec![(443, Err(Reason::Timeout))],
            ..Collected::default()
        };
        assert_eq!(
            g1(&collected, NOW).not_checked_reason,
            Some(Reason::Timeout)
        );
    }

    #[test]
    fn time_sync_reads_the_property() {
        let ntp = |text: &str| Collected {
            kernel: Some(Output::parse(&format!(
                "DZAUDIT1\n@@sysctl\n@@ntp\n{text}@@end\n"
            ))),
            ..Collected::default()
        };
        assert_eq!(
            g2(&ntp("NTPSynchronized=yes\n")).status,
            crate::audit::Status::Passed
        );
        assert_eq!(g2(&ntp("NTPSynchronized=no\n")).severity, Some(Level::Low));
        assert_eq!(g2(&ntp("")).not_checked_reason, Some(Reason::NoTool));
    }
}
