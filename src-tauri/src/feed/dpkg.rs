//! Версии пакетов по правилам dpkg и разбор вывода `dpkg-query`.
//!
//! Вывод сервера — недоверенные данные: каждая строка проверяется теми же
//! образцами имени и версии, что и лента, а строки не по образцу не
//! выбрасываются молча, а считаются.

use super::format::{valid_package, valid_version};
use std::cmp::Ordering;

/// Постоянная команда без подстановок. Статус — три знака (`ii `, `hi `, `rc `),
/// затем имя и версия исходного пакета и имя двоичного. Одинарных кавычек нет:
/// скрипт идёт внутрь `probes::wrap`, где он сам в одинарных. `LC_ALL=C` ставит
/// та же обёртка.
pub const LIST_COMMAND: &str = r#"dpkg-query -W -f="\${db:Status-Abbrev}|\${source:Package}|\${source:Version}|\${Package}\\n""#;

/// Больше этого вывода читать не будем (в пакетах Debian на сервере — тысячи строк).
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_ROWS: usize = 20_000;

fn order(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(b'~') => -1,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(c) => i32::from(c) + 256,
    }
}

/// Сравнение частей версии: чередование нецифр и чисел, `~` меньше всего, даже конца строки.
fn part_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() || j < b.len() {
        let mut first_diff = 0i32;
        while (i < a.len() && !a[i].is_ascii_digit()) || (j < b.len() && !b[j].is_ascii_digit()) {
            let ac = order(a.get(i).copied());
            let bc = order(b.get(j).copied());
            if ac != bc {
                return ac.cmp(&bc);
            }
            i += 1;
            j += 1;
        }
        while i < a.len() && a[i] == b'0' {
            i += 1;
        }
        while j < b.len() && b[j] == b'0' {
            j += 1;
        }
        while i < a.len() && a[i].is_ascii_digit() && j < b.len() && b[j].is_ascii_digit() {
            if first_diff == 0 {
                first_diff = i32::from(a[i]) - i32::from(b[j]);
            }
            i += 1;
            j += 1;
        }
        if i < a.len() && a[i].is_ascii_digit() {
            return Ordering::Greater;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            return Ordering::Less;
        }
        if first_diff != 0 {
            return first_diff.cmp(&0);
        }
    }
    Ordering::Equal
}

struct Parts<'a> {
    epoch: &'a str,
    upstream: &'a str,
    revision: &'a str,
}

fn split(version: &str) -> Option<Parts<'_>> {
    let (epoch, rest) = match version.split_once(':') {
        Some((e, r)) => (e, r),
        None => ("0", version),
    };
    if epoch.is_empty() || !epoch.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (upstream, revision) = match rest.rsplit_once('-') {
        Some((u, r)) => (u, r),
        None => (rest, ""),
    };
    Some(Parts {
        epoch,
        upstream,
        revision,
    })
}

fn epoch_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Сравнить две версии как dpkg. `None` — версия не разбирается (эпоха не число).
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (pa, pb) = (split(a)?, split(b)?);
    Some(
        epoch_cmp(pa.epoch, pb.epoch)
            .then_with(|| part_cmp(pa.upstream.as_bytes(), pb.upstream.as_bytes()))
            .then_with(|| part_cmp(pa.revision.as_bytes(), pb.revision.as_bytes())),
    )
}

/// Одна строка установленного пакета.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub binary: String,
    pub source: String,
    pub source_version: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub rows: Vec<Row>,
    /// Строки, которые не разобрались: показываются человеку числом.
    pub unparsed: usize,
    /// Вывод оказался длиннее предела или строк больше предела: список неполный.
    pub truncated: bool,
}

/// Разобрать вывод `LIST_COMMAND`. Берётся всё, кроме «не установлен» (`n`) и
/// «остались настройки» (`c`) по второй букве статуса; пакеты на удержании
/// (`hi`), к удалению (`ri`, `pi`) и недоустановленные (`U`, `F`, `H`, `W`, `t`)
/// считаются установленными, версия в базе dpkg — та, что на диске.
pub fn parse_installed(output: &str) -> Installed {
    let mut out = Installed::default();
    let mut text = output;
    if text.len() > MAX_OUTPUT {
        out.truncated = true;
        let mut cut = MAX_OUTPUT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text = &text[..cut];
    }
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if out.rows.len() >= MAX_ROWS {
            out.truncated = true;
            break;
        }
        let fields: Vec<&str> = line.split('|').collect();
        let [status, source, version, binary] = fields[..] else {
            out.unparsed += 1;
            continue;
        };
        let status = status.as_bytes();
        // Три знака: желаемое, состояние, ошибка (пробел).
        if status.len() != 3 || !status[0].is_ascii_alphabetic() || !status[1].is_ascii_alphabetic() {
            out.unparsed += 1;
            continue;
        }
        if matches!(status[1], b'n' | b'c') {
            continue;
        }
        if !valid_package(source) || !valid_version(version) || !valid_package(binary) {
            out.unparsed += 1;
            continue;
        }
        out.rows.push(Row {
            binary: binary.to_string(),
            source: source.to_string(),
            source_version: version.to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::{Equal, Greater, Less};

    #[test]
    fn versions_compare_as_dpkg_does() {
        let cases = [
            ("1.0", "1.0", Equal),
            ("1.0-1", "1.0-2", Less),
            ("1.0~rc1", "1.0", Less),
            ("1.0~~", "1.0~", Less),
            ("1.0", "1.0+dfsg", Less),
            ("1:1.0", "2.0", Greater),
            ("0:1.0", "1.0", Equal),
            ("1.10", "1.9", Greater),
            ("1.01", "1.1", Equal),
            ("3.0.15-1~deb12u1", "3.0.15-1", Less),
            ("3.0.15-1~deb12u1", "3.0.14-1", Greater),
            ("5.15.0-100.110", "5.15.0-99.109", Greater),
            ("2:1.0", "10:0.1", Less),
            ("1.0a", "1.0", Greater),
            ("1.0-", "1.0", Equal),
        ];
        for (a, b, want) in cases {
            assert_eq!(compare(a, b), Some(want), "{a} {b}");
            assert_eq!(compare(b, a), Some(want.reverse()), "{b} {a}");
        }
    }

    #[test]
    fn a_non_numeric_epoch_cannot_be_compared() {
        assert_eq!(compare("a:1.0", "1.0"), None);
        assert_eq!(compare("1.0", ":1.0"), None);
    }

    fn row(status: &str, source: &str, version: &str, binary: &str) -> String {
        format!("{status}|{source}|{version}|{binary}\n")
    }

    #[test]
    fn held_and_half_installed_packages_are_kept_and_removed_ones_are_not() {
        let out = [
            row("ii ", "openssl", "3.0.11-1", "libssl3"),
            row("hi ", "bash", "5.1-2", "bash"),
            row("ri ", "curl", "7.88.1-10", "curl"),
            row("pi ", "nginx", "1.22.1-9", "nginx"),
            row("iU ", "sudo", "1.9.13-1", "sudo"),
            row("iF ", "git", "1:2.39.2-1", "git"),
            row("iH ", "vim", "9.0.1-1", "vim"),
            row("iW ", "zsh", "5.9-4", "zsh"),
            row("it ", "man-db", "2.11.2-2", "man-db"),
            row("un ", "gone", "1.0", "gone"),
            row("rc ", "old", "1.0", "old"),
            row("pn ", "never", "1.0", "never"),
        ]
        .concat();
        let got = parse_installed(&out);
        let names: Vec<&str> = got.rows.iter().map(|r| r.binary.as_str()).collect();
        assert_eq!(
            names,
            ["libssl3", "bash", "curl", "nginx", "sudo", "git", "vim", "zsh", "man-db"]
        );
        assert_eq!(got.unparsed, 0);
        assert!(!got.truncated);
    }

    #[test]
    fn lines_that_do_not_fit_are_counted_not_dropped_silently() {
        let out = format!(
            "{}{}{}{}garbage\n{}",
            row("ii ", "openssl", "3.0.11-1", "libssl3"),
            row("ii ", "Bad Name", "1.0", "x"),
            row("ii ", "good", "1 0", "good"),
            "ii |a|b\n",
            row("ii ", "x", "1.0", "x"),
        );
        let got = parse_installed(&out);
        // Верно разобрались две: openssl и последняя `x` (имя из одного знака не проходит).
        assert_eq!(got.rows.len(), 1);
        assert_eq!(got.unparsed, 5);
    }

    #[test]
    fn a_line_with_an_extra_separator_does_not_shift_the_fields() {
        let got = parse_installed("ii |a|b|c|d\n");
        assert_eq!(got.rows.len(), 0);
        assert_eq!(got.unparsed, 1);
    }

    #[test]
    fn output_over_the_limit_is_cut_and_marked() {
        let line = row("ii ", "openssl", "3.0.11-1", "libssl3");
        let out = line.repeat(MAX_OUTPUT / line.len() + 10);
        let got = parse_installed(&out);
        assert!(got.truncated);
        assert!(!got.rows.is_empty());
    }

    #[test]
    fn the_command_is_constant_and_fits_inside_single_quotes() {
        assert!(LIST_COMMAND.starts_with("dpkg-query -W -f="));
        assert!(!LIST_COMMAND.contains('\'') && !LIST_COMMAND.contains('`') && !LIST_COMMAND.contains("$("));
    }
}
