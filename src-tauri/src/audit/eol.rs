//! Сроки поддержки дистрибутивов (C6).
//!
//! Без таблицы нельзя: система без поддержки показывает «обновлений нет» и
//! выглядит здоровой. Выпуск, которого в таблице нет, — «не знаю», не
//! находка. Дата сравнивается с часами устройства. Таблицу обновляют вместе
//! с выпусками приложения (`docs/07-release`).

use chrono::NaiveDate;

/// (id по `/etc/os-release`, `VERSION_ID`, конец обычной поддержки,
/// конец расширенной: Ubuntu ESM, Debian LTS — если есть).
const TABLE: &[(&str, &str, &str, Option<&str>)] = &[
    ("ubuntu", "14.04", "2019-04-30", Some("2024-04-30")),
    ("ubuntu", "16.04", "2021-04-30", Some("2026-04-30")),
    ("ubuntu", "18.04", "2023-05-31", Some("2028-04-30")),
    ("ubuntu", "20.04", "2025-05-31", Some("2030-04-30")),
    ("ubuntu", "22.04", "2027-06-01", Some("2032-04-30")),
    ("ubuntu", "24.04", "2029-05-31", Some("2034-04-30")),
    ("ubuntu", "26.04", "2031-05-29", Some("2036-04-23")),
    ("ubuntu", "22.10", "2023-07-20", None),
    ("ubuntu", "23.04", "2024-01-25", None),
    ("ubuntu", "23.10", "2024-07-11", None),
    ("ubuntu", "24.10", "2025-07-10", None),
    ("ubuntu", "25.04", "2026-01-15", None),
    ("ubuntu", "25.10", "2026-07-09", None),
    ("ubuntu", "26.10", "2027-07-15", None),
    ("debian", "8", "2018-06-17", Some("2020-06-30")),
    ("debian", "9", "2020-07-06", Some("2022-06-30")),
    ("debian", "10", "2022-09-10", Some("2024-06-30")),
    ("debian", "11", "2024-08-14", Some("2026-08-31")),
    ("debian", "12", "2026-06-10", Some("2028-06-30")),
    ("debian", "13", "2028-08-09", Some("2030-06-30")),
    ("rhel", "7", "2024-06-30", None),
    ("rhel", "8", "2029-05-31", None),
    ("rhel", "9", "2032-05-31", None),
    ("rhel", "10", "2035-05-31", None),
    ("almalinux", "8", "2029-05-31", None),
    ("almalinux", "9", "2032-05-31", None),
    ("almalinux", "10", "2035-05-31", None),
    ("rocky", "8", "2029-05-31", None),
    ("rocky", "9", "2032-05-31", None),
    ("rocky", "10", "2035-05-31", None),
    ("centos", "7", "2024-06-30", None),
    // «centos 8» в os-release — и классический (кончился 2021-12-31), и
    // Stream 8 (2024-05-31): оба закончились.
    ("centos", "8", "2021-12-31", None),
    ("centos", "9", "2027-05-31", None),
    ("amzn", "2018.03", "2023-12-31", None),
    ("amzn", "2", "2026-06-30", None),
    ("amzn", "2023", "2029-06-30", None),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Supported,
    /// Обычная поддержка кончилась, но идёт расширенная (ESM у Ubuntu Pro,
    /// LTS у Debian).
    Extended,
    Ended,
    Unknown,
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// Версия RHEL-семейства в `os-release` — «9.3»: в таблице хранится главная.
fn normalize(id: &str, version: &str) -> String {
    match id {
        "rhel" | "almalinux" | "rocky" | "centos" => version.split('.').next().unwrap_or("").into(),
        _ => version.to_string(),
    }
}

pub fn support(id: &str, version: &str, today: NaiveDate) -> Support {
    let version = normalize(id, version);
    let Some((_, _, standard, extended)) =
        TABLE.iter().find(|(i, v, _, _)| *i == id && *v == version)
    else {
        // Выпуск старше самого старого в таблице давно закончился: это «без
        // поддержки», а не «не знаю». Новее самого свежего — «не знаю».
        let oldest = TABLE
            .iter()
            .filter(|(i, _, _, _)| *i == id)
            .map(|(_, v, _, _)| *v)
            .min_by(|a, b| crate::audit::text::version_cmp(a, b));
        return match oldest {
            Some(oldest)
                if version.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && crate::audit::text::version_cmp(&version, oldest).is_lt() =>
            {
                Support::Ended
            }
            _ => Support::Unknown,
        };
    };
    let (Some(standard), extended) = (date(standard), extended.and_then(date)) else {
        return Support::Unknown;
    };
    if today <= standard {
        return Support::Supported;
    }
    match extended {
        Some(end) if today <= end => Support::Extended,
        _ => Support::Ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        date(text).unwrap()
    }

    #[test]
    fn dates_are_compared_with_the_given_day() {
        assert_eq!(
            support("ubuntu", "22.04", day("2026-12-22")),
            Support::Supported
        );
        assert_eq!(
            support("ubuntu", "20.04", day("2026-12-22")),
            Support::Extended
        );
        assert_eq!(
            support("ubuntu", "18.04", day("2029-01-01")),
            Support::Ended
        );
        assert_eq!(
            support("debian", "11", day("2026-12-22")),
            Support::Ended,
            "Debian 11 LTS кончился 2026-08-31"
        );
        assert_eq!(
            support("debian", "12", day("2026-12-22")),
            Support::Extended
        );
        assert_eq!(
            support("ubuntu", "22.04", day("2027-05-31")),
            Support::Supported
        );
        assert_eq!(
            support("ubuntu", "25.04", day("2026-12-22")),
            Support::Ended
        );
        assert_eq!(
            support("almalinux", "8", day("2029-05-31")),
            Support::Supported
        );
        assert_eq!(support("centos", "7", day("2026-12-22")), Support::Ended);
    }

    #[test]
    fn an_unknown_release_is_not_a_finding() {
        assert_eq!(support("arch", "", day("2026-12-22")), Support::Unknown);
        assert_eq!(
            support("ubuntu", "99.04", day("2026-12-22")),
            Support::Unknown
        );
        assert_eq!(support("fedora", "40", day("2026-12-22")), Support::Unknown);
    }

    #[test]
    fn a_release_older_than_the_table_has_ended() {
        assert_eq!(
            support("ubuntu", "12.04", day("2026-12-22")),
            Support::Ended
        );
        assert_eq!(support("debian", "7", day("2026-12-22")), Support::Ended);
        assert_eq!(support("amzn", "1", day("2026-12-22")), Support::Ended);
    }

    #[test]
    fn minor_versions_of_the_rhel_family_map_to_the_major() {
        assert_eq!(
            support("rocky", "9.3", day("2026-12-22")),
            Support::Supported
        );
        assert_eq!(support("rhel", "8.9", day("2030-01-01")), Support::Ended);
    }

    #[test]
    fn every_date_in_the_table_parses() {
        for (_, _, standard, extended) in TABLE {
            assert!(date(standard).is_some(), "{standard}");
            if let Some(extended) = extended {
                assert!(date(extended).is_some(), "{extended}");
                assert!(date(extended) > date(standard));
            }
        }
    }
}
