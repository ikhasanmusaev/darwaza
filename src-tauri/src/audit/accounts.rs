//! B. Учётки и доступ.
//!
//! Хеши паролей и ключи в находки не кладутся — только имя учётки и отпечаток.

use super::facts::Collected;
use super::text::{is_plain_name, Output};
use super::{CheckRow, Level, Reason};

const MAX_PASSWD_LINES: usize = 5000;
/// Команда по списку найденных файлов: правятся ровно они (не только `id_*`,
/// но и `*.pem`). Имена с необычными знаками в команду не попадают.
fn fix_key_perms(names: &[&str]) -> Option<String> {
    // Только то, что похоже на закрытый ключ: `id_*` и `*.pem`. Точки, чужие
    // имена и слишком длинный список в команду не попадают.
    let safe: Vec<String> = names
        .iter()
        .filter(|n| {
            is_plain_name(n) && !n.starts_with('.') && (n.starts_with("id_") || n.ends_with(".pem"))
        })
        .take(20)
        .map(|n| format!("~/.ssh/{n}"))
        .collect();
    (!safe.is_empty()).then(|| format!("chmod 600 {}", safe.join(" ")))
}

/// UID, как его читает glibc: пробелы и плюс в начале и нули допустимы.
fn uid_is_zero(field: &str) -> bool {
    // glibc читает `strtol`: пробелы, знак `+` или `-` и нули допустимы (`-0` = 0).
    let digits = field.trim_start();
    let digits = digits
        .strip_prefix('+')
        .or_else(|| digits.strip_prefix('-'))
        .unwrap_or(digits);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.bytes().all(|b| b == b'0')
}

#[derive(Debug, Default, PartialEq)]
pub struct Passwd {
    /// В файле есть строка `root` с UID 0. Без неё файл разобран не так, как
    /// его читает система, и проверке верить нельзя.
    pub has_root: bool,
    /// Кроме `root` с UID 0.
    pub extra_uid0: Vec<String>,
    /// Хеш пароля прямо в файле, который читают все.
    pub with_hash: Vec<String>,
    /// Пустое поле пароля.
    pub empty: Vec<String>,
}

/// Разобрать `/etc/passwd`. Строки не из семи полей пропускаются; учётки с
/// необычным именем не пропускаются (их имя в находке очищается).
pub fn parse_passwd(lines: &[String]) -> Passwd {
    let mut result = Passwd::default();
    for line in lines.iter().take(MAX_PASSWD_LINES) {
        let fields: Vec<&str> = line.split(':').collect();
        // Короткая строка (`toor:x:0:0`) система тоже читает: нужны имя, пароль,
        // UID и GID, остальное необязательно.
        if fields.len() < 4 {
            continue;
        }
        let (name, password, uid) = (fields[0], fields[1], fields[2]);
        if name == "root" && uid_is_zero(uid) {
            result.has_root = true;
        }
        if uid_is_zero(uid) && name != "root" {
            result.extra_uid0.push(name.to_string());
        }
        match password {
            "" => result.empty.push(name.to_string()),
            "x" | "*" => {}
            p if p.starts_with('!') => {}
            _ => result.with_hash.push(name.to_string()),
        }
    }
    result
}

/// Есть ли учётка без пароля (для повышения A3 до critical).
pub fn has_empty_password(collected: &Collected) -> bool {
    match &collected.accounts {
        Some(Ok(out)) => out
            .get("passwd")
            .map(|s| !parse_passwd(&s.lines).empty.is_empty())
            .unwrap_or(false),
        _ => false,
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn group_members(lines: &[String]) -> Vec<(String, Vec<String>)> {
    let mut groups = Vec::new();
    for line in lines.iter().take(MAX_PASSWD_LINES) {
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 4 || !matches!(fields[0], "sudo" | "wheel" | "admin") {
            continue;
        }
        let members: Vec<String> = fields[3]
            .split(',')
            .filter(|m| is_plain_name(m))
            .map(str::to_string)
            .collect();
        groups.push((fields[0].to_string(), members));
    }
    groups
}

fn b3_finding(keys: &[&String]) -> CheckRow {
    let mut row = CheckRow::finding("B3", Level::Info).num("count", keys.len() as i64);
    for line in keys.iter().take(super::EVIDENCE_LINES) {
        row = row.quote(line);
    }
    row
}

pub fn rows(collected: &Collected) -> Vec<CheckRow> {
    const IDS: [&str; 5] = ["B1", "B3", "B7", "B8", "B9"];
    let out: &Output = match &collected.accounts {
        None => return Vec::new(),
        Some(Err(reason)) => {
            return IDS
                .into_iter()
                .map(|id| CheckRow::not_checked(id, *reason))
                .collect()
        }
        Some(Ok(out)) => out,
    };
    let passwd_lines = out.get("passwd").map(|s| s.lines.as_slice());
    let mut rows = Vec::new();

    // B1, B8: из одного файла.
    let passwd = passwd_lines.map(parse_passwd);
    rows.push(match &passwd {
        None => CheckRow::not_checked("B1", Reason::Unreadable),
        // Без строки root разбор не совпал с системным: не «пройдено».
        Some(p) if !p.has_root => CheckRow::not_checked("B1", Reason::Unreadable),
        Some(p) if p.extra_uid0.is_empty() => CheckRow::passed("B1"),
        Some(p) => {
            let mut row = CheckRow::finding("B1", Level::High);
            for name in &p.extra_uid0 {
                row = row.quote(name);
            }
            row
        }
    });

    // B3: свои ключи (чужие читает только root — в первой версии не читаем).
    let auth = out.get("authkeys").map(|s| s.lines.as_slice());
    let first_auth = auth.and_then(|l| l.first()).map(|l| l.trim());
    let keys: Vec<&String> = match (first_auth, auth) {
        (Some("have"), Some(lines)) => lines.iter().skip(1).collect(),
        _ => Vec::new(),
    };
    rows.push(match first_auth {
        // Файла нет — ключей нет. Нет утилиты или файл закрыт — не «пройдено».
        Some("none") => CheckRow::passed("B3"),
        Some("notool") => CheckRow::not_checked("B3", Reason::NoTool),
        Some("unreadable") => CheckRow::not_checked("B3", Reason::Unreadable),
        Some("have") if keys.is_empty() => CheckRow::passed("B3"),
        Some("have") => b3_finding(&keys),
        _ => CheckRow::not_checked("B3", Reason::Incomplete),
    });

    // B7: закрытые ключи, читаемые другими. Содержимое не читаем.
    let paths: Vec<&str> = match out.get("sshkeys") {
        Some(section) => section.lines.iter().map(|l| base_name(l)).collect(),
        None => Vec::new(),
    };
    let readable: Vec<&str> = paths
        .into_iter()
        .filter(|name| !name.ends_with(".pub") && !name.is_empty())
        .collect();
    rows.push(if readable.is_empty() {
        CheckRow::passed("B7")
    } else {
        let mut row = CheckRow::finding("B7", Level::Medium);
        if let Some(fix) = fix_key_perms(&readable) {
            row = row.fix(fix);
        }
        for name in readable {
            row = row.quote(name);
        }
        row
    });

    rows.push(match &passwd {
        None => CheckRow::not_checked("B8", Reason::Unreadable),
        Some(p) if p.with_hash.is_empty() && p.empty.is_empty() => CheckRow::passed("B8"),
        Some(p) => {
            // Пустое поле у root — critical; у прочих — high; хеш — high.
            let root_empty = p.empty.iter().any(|n| n == "root");
            let ssh_allows_empty = ssh_allows_empty(collected);
            let level = if root_empty || (!p.empty.is_empty() && ssh_allows_empty) {
                Level::Critical
            } else {
                Level::High
            };
            let mut row = CheckRow::finding("B8", level);
            // Пустое поле — своя фраза в окне: «пароль лежит в passwd» тут неправда.
            if !p.empty.is_empty() {
                row = row.qual("emptyPassword");
            }
            for name in p.empty.iter().chain(p.with_hash.iter()) {
                row = row.quote(name);
            }
            row
        }
    });

    // B9: кто в группах с правом root.
    let groups = out
        .get("group")
        .map(|s| group_members(&s.lines))
        .unwrap_or_default();
    rows.push(if groups.iter().all(|(_, m)| m.is_empty()) {
        CheckRow::passed("B9")
    } else {
        let mut row = CheckRow::finding("B9", Level::Info);
        for (group, members) in &groups {
            if !members.is_empty() {
                row = row.quote(&format!("{group}: {}", members.join(", ")));
            }
        }
        row
    });
    rows
}

/// `PermitEmptyPasswords yes` в настройках SSH (для повышения B8).
fn ssh_allows_empty(collected: &Collected) -> bool {
    match &collected.ssh {
        Some(Ok(out)) => {
            let data = super::ssh_checks::parse(out);
            data.incomplete.is_none()
                && data
                    .config
                    .values
                    .get("permitemptypasswords")
                    .is_some_and(|v| v == "yes")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_second_uid_zero_and_password_fields_are_found_by_name_only() {
        let passwd = parse_passwd(&lines(
            "root:x:0:0:r:/root:/bin/bash\n\
             toor:x:0:0::/root:/bin/sh\n\
             bob:$6$salt$hash:1000:1000::/home/bob:/bin/sh\n\
             nopw::1001:1001::/home/nopw:/bin/sh\n\
             locked:!:1002:1002::/h:/bin/sh\n\
             daemon:*:1:1::/:/usr/sbin/nologin\n\
             broken line\n\
             we ird:x:0:0::/:/bin/sh\n\
             zero:x:00:0::/:/bin/sh\n\
             plus:x:+0:0::/:/bin/sh\n\
             sp:x: 0:0::/:/bin/sh\n\
             neg:x:-0:0::/:/bin/sh\n\
             short:x:0:0\n\
             ten:x:10:0::/:/bin/sh",
        ));
        assert_eq!(
            passwd.extra_uid0,
            ["toor", "we ird", "zero", "plus", "sp", "neg", "short"],
            "uid читается числом, необычное имя не пропускается"
        );
        assert!(passwd.has_root);
        assert_eq!(passwd.with_hash, ["bob"]);
        assert_eq!(passwd.empty, ["nopw"]);
    }

    fn collected(text: &str) -> Collected {
        Collected {
            accounts: Some(Output::parse(text)),
            ..Collected::default()
        }
    }

    #[test]
    fn a_hash_never_reaches_the_evidence() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\nbob:$6$salt$SECRETHASH:1000:1000::/h:/bin/sh\n@@group\n@@sshkeys\n@@authkeys\n@@end\n",
        );
        let rows = rows(&c);
        let b8 = rows.iter().find(|r| r.id == "B8").unwrap();
        assert_eq!(b8.severity, Some(Level::High));
        assert!(b8.evidence.iter().all(|e| !e.contains("SECRETHASH")));
        assert_eq!(b8.evidence, ["bob"]);
    }

    #[test]
    fn an_empty_root_password_is_critical() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\nroot::0:0::/root:/bin/sh\n@@group\n@@sshkeys\n@@authkeys\n@@end\n",
        );
        let b8 = rows(&c).into_iter().find(|r| r.id == "B8").unwrap();
        assert_eq!(b8.severity, Some(Level::Critical));
    }

    #[test]
    fn public_keys_are_not_private_keys() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\n@@group\n@@sshkeys\n/home/u/.ssh/id_ed25519.pub\n/home/u/.ssh/id_rsa\n@@authkeys\n@@end\n",
        );
        let b7 = rows(&c).into_iter().find(|r| r.id == "B7").unwrap();
        assert_eq!(b7.evidence, ["id_rsa"]);
    }

    #[test]
    fn sudo_members_are_listed() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\n@@group\nsudo:x:27:alice,bob\nusers:x:100:carol\n@@sshkeys\n@@authkeys\n@@end\n",
        );
        let b9 = rows(&c).into_iter().find(|r| r.id == "B9").unwrap();
        assert_eq!(b9.severity, Some(Level::Info));
        assert_eq!(b9.evidence, ["sudo: alice, bob"]);
    }

    #[test]
    fn a_failed_probe_marks_every_check_unchecked() {
        let c = Collected {
            accounts: Some(Err(Reason::Timeout)),
            ..Collected::default()
        };
        let rows = rows(&c);
        assert_eq!(rows.len(), 5);
        assert!(rows
            .iter()
            .all(|r| r.not_checked_reason == Some(Reason::Timeout)));
    }

    #[test]
    fn authorized_keys_without_the_tool_or_access_is_not_a_pass() {
        let base =
            "DZAUDIT1\n@@uid\n1000\n@@passwd\nroot:x:0:0::/root:/bin/sh\n@@group\n@@sshkeys\n";
        for (section, reason) in [
            ("notool", Some(Reason::NoTool)),
            ("unreadable", Some(Reason::Unreadable)),
            ("", Some(Reason::Incomplete)),
            ("none", None),
        ] {
            let c = collected(&format!("{base}@@authkeys\n{section}\n@@end\n"));
            let b3 = rows(&c).into_iter().find(|r| r.id == "B3").unwrap();
            assert_eq!(b3.not_checked_reason, reason, "{section}");
        }
    }

    #[test]
    fn an_empty_password_field_carries_its_own_qualifier() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\nroot:x:0:0::/root:/bin/sh\nnopw::1001:1001::/h:/bin/sh\n@@group\n@@sshkeys\n@@authkeys\n@@end\n",
        );
        let b8 = rows(&c).into_iter().find(|r| r.id == "B8").unwrap();
        assert!(b8.qualifiers.contains(&"emptyPassword"));
    }

    #[test]
    fn a_passwd_without_root_is_not_checked() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@passwd\nbob:x:1000:1000::/h:/bin/sh\n@@group\n@@sshkeys\n@@authkeys\n@@end\n",
        );
        let b1 = rows(&c).into_iter().find(|r| r.id == "B1").unwrap();
        assert_eq!(b1.not_checked_reason, Some(Reason::Unreadable));
    }

    #[test]
    fn the_key_fix_names_only_private_keys_and_never_dots() {
        let names = [
            "id_ed25519",
            "server.pem",
            "config",
            ".",
            "..",
            ".hidden.pem",
            "id_a b",
        ];
        let fix = fix_key_perms(&names).unwrap();
        assert_eq!(fix, "chmod 600 ~/.ssh/id_ed25519 ~/.ssh/server.pem");
        assert_eq!(fix_key_perms(&["config", ".."]), None);
        let many: Vec<String> = (0..50).map(|n| format!("id_{n}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(fix_key_perms(&refs).unwrap().matches("~/.ssh/").count(), 20);
    }
}
