//! Показ разницы при правке файла агентом (#206).
//!
//! Агент не выполняет `sed -i`, а присылает **новое содержимое файла**.
//! Приложение показывает человеку, что именно меняется.
//!
//! Разница принципиальная: `sed -i 's/80/443/g'` выглядит безобидно, пока не
//! окажется, что в файле было ещё три восьмидесятых. Строки «было/стало»
//! читаются глазами и не требуют мысленно выполнять команду.

use serde::Serialize;

/// Одна строка в показе разницы.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DiffLine {
    /// Без изменений — нужна для понимания места.
    Context {
        text: String,
    },
    Removed {
        text: String,
    },
    Added {
        text: String,
    },
}

impl DiffLine {
    pub fn text_mut(&mut self) -> &mut String {
        match self {
            DiffLine::Context { text } | DiffLine::Removed { text } | DiffLine::Added { text } => {
                text
            }
        }
    }
}

/// Сколько неизменных строк показывать вокруг правки.
const CONTEXT: usize = 3;

/// Больше этого (строк × строк) точное сравнение не считаем: середина
/// показывается одним участком. Это хуже читается, но ничего не скрывает.
const MAX_CELLS: usize = 4_000_000;

/// Стоит между участками вместо пропущенных неизменных строк.
const GAP: &str = "⋯";

/// Дописывается к последней строке, если перевод строки есть только у другой
/// версии: иначе такая правка не видна вовсе.
const NO_NEWLINE: &str = " ⟨no newline at end⟩";

/// Построить показ разницы двух версий файла (A8): каждое изменённое место —
/// свой участок. Одним куском две правки в разных концах конфига показывались
/// как «удалить всё и написать заново», и настоящее изменение в нём терялось.
pub fn diff(before: &str, after: &str) -> Vec<DiffLine> {
    let (old, new) = split_both(before, after);
    with_context(compare(&old, &new))
}

/// Строки обеих версий. `\r` отбрасывается, только если он всюду и там и там:
/// смена концов строк — тоже правка, и человек должен её видеть.
fn split_both(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let mut old = split(before);
    let mut new = split(after);

    if old.iter().chain(&new).all(|l| l.ends_with('\r')) {
        for line in old.iter_mut().chain(new.iter_mut()) {
            line.pop();
        }
    }

    if !before.is_empty() && !after.is_empty() {
        let (a, b) = (before.ends_with('\n'), after.ends_with('\n'));
        if a != b {
            let without = if a { &mut new } else { &mut old };
            if let Some(last) = without.last_mut() {
                last.push_str(NO_NEWLINE);
            }
        }
    }
    (old, new)
}

fn split(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.split('\n').map(str::to_string).collect()
}

/// Полная разница: все строки, включая неизменные.
fn compare(old: &[String], new: &[String]) -> Vec<DiffLine> {
    let context = |t: &String| DiffLine::Context { text: t.clone() };
    let removed = |t: &String| DiffLine::Removed { text: t.clone() };
    let added = |t: &String| DiffLine::Added { text: t.clone() };

    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let a = &old[head..old.len() - tail];
    let b = &new[head..new.len() - tail];

    let mut lines: Vec<DiffLine> = old[..head].iter().map(context).collect();
    let (mut i, mut j) = (0, 0);
    let width = b.len() + 1;
    if (a.len() + 1).saturating_mul(width) <= MAX_CELLS {
        // Наибольшая общая подпоследовательность остатков a[i..] и b[j..].
        let mut common = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                common[i * width + j] = if a[i] == b[j] {
                    common[(i + 1) * width + j + 1] + 1
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                lines.push(context(&a[i]));
                i += 1;
                j += 1;
            } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
                lines.push(removed(&a[i]));
                i += 1;
            } else {
                lines.push(added(&b[j]));
                j += 1;
            }
        }
    }
    lines.extend(a[i..].iter().map(removed));
    lines.extend(b[j..].iter().map(added));
    lines.extend(old[old.len() - tail..].iter().map(context));
    lines
}

/// Оставить правки и `CONTEXT` строк вокруг каждой.
fn with_context(lines: Vec<DiffLine>) -> Vec<DiffLine> {
    let changed: Vec<bool> = lines
        .iter()
        .map(|l| !matches!(l, DiffLine::Context { .. }))
        .collect();
    let mut shown = Vec::new();
    let mut skipped = false;
    for (i, line) in lines.into_iter().enumerate() {
        let near = i.saturating_sub(CONTEXT)..(i + CONTEXT + 1).min(changed.len());
        if !changed[near].contains(&true) {
            skipped = true;
            continue;
        }
        if skipped && !shown.is_empty() {
            shown.push(DiffLine::Context { text: GAP.into() });
        }
        skipped = false;
        shown.push(line);
    }
    shown
}

/// Есть ли вообще изменения.
///
/// Отдельная проверка: показывать пустой список и просить подтвердить
/// «ничего» — верный способ приучить нажимать «да» не глядя.
pub fn has_changes(lines: &[DiffLine]) -> bool {
    lines
        .iter()
        .any(|l| matches!(l, DiffLine::Added { .. } | DiffLine::Removed { .. }))
}

/// Команда проверки конфигурации перед перезапуском службы.
///
/// Приложение добавляет то, о чём агент забудет: сломанный конфиг не должен
/// доехать до перезапуска. Возвращаем `None`, если проверять нечем — тогда
/// перезапуск идёт как есть, но об этом стоит сказать человеку.
///
/// `systemd-analyze verify` без пути падает с «Too few arguments» — и раньше
/// так и падало: любой записанный юнит откатывался. Поэтому путь передаём, и
/// только для самих юнитов: дополнения в `*.service.d/*.conf` эта команда
/// проверить не умеет и отвергает как «не юнит».
pub fn validation_command(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if path.contains("/nginx/") || name == "nginx.conf" {
        return Some("nginx -t".to_string());
    }
    if path.contains("/ssh/sshd_config") || name == "sshd_config" {
        return Some("sshd -t".to_string());
    }
    if is_systemd_unit(name) {
        return Some(format!("systemd-analyze verify {}", shell_quote(path)));
    }
    None
}

/// Имя файла — юнит systemd (а не дополнение `.conf` к нему).
fn is_systemd_unit(name: &str) -> bool {
    const KINDS: [&str; 10] = [
        "service",
        "socket",
        "timer",
        "mount",
        "automount",
        "path",
        "target",
        "slice",
        "swap",
        "scope",
    ];
    match name.rsplit_once('.') {
        Some((stem, kind)) => !stem.is_empty() && KINDS.contains(&kind),
        None => false,
    }
}

/// Строка в одинарных кавычках для shell: путь с пробелом или `;` остаётся
/// одним аргументом, а не превращается во вторую команду.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Чем проверяется конфигурация службы перед её перезапуском (#215).
///
/// Отдельно от `validation_command`: там вход — путь файла, здесь — имя
/// службы. Совпадение неполное намеренно: `nginx.service` проверяется
/// `nginx -t`, но `nginx -t` проверяет не файл, а всю конфигурацию целиком.
///
/// `None` — проверять нечем. Это не ошибка: у большинства служб проверки
/// конфигурации просто нет. Но сказать об этом человеку в плане надо, иначе
/// он решит, что проверка была.
pub fn service_check(unit: &str) -> Option<&'static str> {
    // `nginx.service` и `nginx` — одно и то же.
    let name = unit.strip_suffix(".service").unwrap_or(unit);
    match name {
        "nginx" => Some("nginx -t"),
        "sshd" | "ssh" => Some("sshd -t"),
        "apache2" | "httpd" => Some("apachectl configtest"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added(lines: &[DiffLine]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Added { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn removed(lines: &[DiffLine]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Removed { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn shows_exactly_what_changed() {
        let before = "server {\n    listen 80;\n    root /srv;\n}";
        let after = "server {\n    listen 443 ssl;\n    root /srv;\n}";
        let lines = diff(before, after);

        assert_eq!(removed(&lines), ["    listen 80;"]);
        assert_eq!(added(&lines), ["    listen 443 ssl;"]);
        assert!(has_changes(&lines));
    }

    #[test]
    fn identical_files_produce_no_changes() {
        // Просить подтвердить «ничего» — верный способ приучить нажимать «да»
        // не глядя.
        let text = "a\nb\nc";
        let lines = diff(text, text);
        assert!(!has_changes(&lines), "изменений быть не должно: {lines:?}");
    }

    #[test]
    fn addition_at_the_end_is_visible() {
        let lines = diff("a\nb", "a\nb\nc");
        assert_eq!(added(&lines), ["c"]);
        assert!(removed(&lines).is_empty());
    }

    #[test]
    fn deletion_is_visible() {
        let lines = diff("a\nb\nc", "a\nc");
        assert_eq!(removed(&lines), ["b"]);
        assert!(added(&lines).is_empty());
    }

    #[test]
    fn context_lines_surround_the_change() {
        // Без окружения человек не понимает, ГДЕ меняется, и подтверждает
        // вслепую.
        let before = (1..=10)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let after = before.replace("\n5\n", "\nпять\n");
        let lines = diff(&before, &after);

        let context: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Context { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(context.contains(&"4"), "строка до правки должна быть видна");
        assert!(
            context.contains(&"6"),
            "строка после правки должна быть видна"
        );
    }

    #[test]
    fn config_gets_its_validation_command() {
        // То, о чём агент забудет: сломанный конфиг не должен доехать до
        // перезапуска службы.
        let check = |path| validation_command(path);
        assert_eq!(check("/etc/nginx/nginx.conf").as_deref(), Some("nginx -t"));
        assert_eq!(
            check("/etc/nginx/sites-enabled/site").as_deref(),
            Some("nginx -t")
        );
        assert_eq!(check("/etc/ssh/sshd_config").as_deref(), Some("sshd -t"));
        assert_eq!(check("/srv/app/config.yml"), None, "проверять нечем");
    }

    #[test]
    fn systemd_unit_is_verified_by_its_path() {
        // Без пути `systemd-analyze verify` отвечает «Too few arguments», и
        // каждый записанный юнит откатывался как сломанный.
        assert_eq!(
            validation_command("/etc/systemd/system/app.service").as_deref(),
            Some("systemd-analyze verify '/etc/systemd/system/app.service'")
        );
        assert_eq!(
            validation_command("/etc/systemd/system/stats.timer").as_deref(),
            Some("systemd-analyze verify '/etc/systemd/system/stats.timer'")
        );
        assert_eq!(
            validation_command("/etc/systemd/system/app.service.d/override.conf"),
            None,
            "дополнение verify не проверяет"
        );
        assert_eq!(validation_command("/etc/systemd/system.conf"), None);
    }

    #[test]
    fn unit_path_stays_one_argument() {
        assert_eq!(
            validation_command("/tmp/a b;rm -rf ~/x'y.service").as_deref(),
            Some("systemd-analyze verify '/tmp/a b;rm -rf ~/x'\\''y.service'")
        );
    }

    /// Две правки в разных концах файла — два участка, а не весь файл (A8).
    #[test]
    fn distant_changes_are_shown_separately() {
        let before: String = (1..=50).map(|i| format!("{i}\n")).collect();
        let after = before.replace("\n5\n", "\nпять\n").replace("\n45\n", "\n");
        let lines = diff(&before, &after);
        assert_eq!(removed(&lines), ["5", "45"]);
        assert_eq!(added(&lines), ["пять"]);
        let gaps = lines
            .iter()
            .filter(|l| matches!(l, DiffLine::Context { text } if text == GAP))
            .count();
        assert_eq!(gaps, 1);
    }

    /// Концы строк — тоже правка (A8).
    #[test]
    fn line_ending_changes_are_visible() {
        let lines = diff("a\nb\n", "a\r\nb\n");
        assert_eq!(added(&lines), ["a\r"]);
        // Всюду CRLF — показывать нечего.
        let lines = diff("a\r\nb\r\n", "a\r\nc\r\n");
        assert_eq!(added(&lines), ["c"]);
        // Пропал последний перевод строки.
        let lines = diff("a\nb\n", "a\nb");
        assert_eq!(removed(&lines), ["b"]);
        assert_eq!(added(&lines), [format!("b{NO_NEWLINE}")]);
    }

    /// Большой файл не пропадает из показа, когда точное сравнение дорого.
    #[test]
    fn a_huge_change_is_still_shown_in_full() {
        let before: String = (0..3000).map(|i| format!("a{i}\n")).collect();
        let after: String = (0..3000).map(|i| format!("b{i}\n")).collect();
        let lines = diff(&before, &after);
        assert_eq!(removed(&lines).len(), 3000);
        assert_eq!(added(&lines).len(), 3000);
    }

    #[test]
    fn empty_file_becoming_non_empty_is_handled() {
        let lines = diff("", "первая строка");
        assert_eq!(added(&lines), ["первая строка"]);
    }
}

#[cfg(test)]
mod service_check_tests {
    use super::*;

    #[test]
    fn known_services_have_a_configuration_check() {
        assert_eq!(service_check("nginx"), Some("nginx -t"));
        // Имя с суффиксом и без — одна и та же служба.
        assert_eq!(service_check("nginx.service"), Some("nginx -t"));
        assert_eq!(service_check("sshd"), Some("sshd -t"));
        assert_eq!(service_check("ssh"), Some("sshd -t"));
    }

    /// Проверять нечем — это не ошибка, а то, что надо сказать вслух.
    #[test]
    fn an_unknown_service_has_no_check() {
        assert_eq!(service_check("my-app"), None);
        assert_eq!(service_check("postgresql"), None);
    }

    /// Похожее имя — не та же служба: `nginx-exporter` перезапускают отдельно,
    /// и `nginx -t` про него ничего не знает.
    #[test]
    fn a_similar_name_is_not_the_same_service() {
        assert_eq!(service_check("nginx-exporter"), None);
        assert_eq!(service_check("sshd-keygen"), None);
    }
}
