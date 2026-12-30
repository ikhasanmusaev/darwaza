//! A. SSH: действующие значения `sshd` (под root — `sshd -T`) или разбор файлов.
//!
//! Правила разбора:
//! - у `sshd` побеждает **первое** значение, а не последнее;
//! - имена ключей и значения — без учёта регистра; бывает `Ключ=значение` и
//!   значение в кавычках;
//! - файлы из `sshd_config.d` действуют, только если в `sshd_config` есть
//!   `Include`, и с того места, где он стоит; `Include` на другие пути не
//!   читаем (это была бы команда из вывода сервера) — «неполно»;
//! - ключ внутри `Match` — не «пройдено», а «в блоке `Match` задано иначе»;
//! - нечитаемый файл — вся проверка «не проверено», а не зелёная.

use super::facts::Collected;
use super::text::Output;
use super::{CheckRow, Level, Reason};
use std::collections::{HashMap, HashSet};

const MAX_FILE_LINES: usize = 2000;
const MAX_KEYS: usize = 500;

const FIX_PASSWORD: &str = "echo 'PasswordAuthentication no' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_KBD: &str = "echo 'KbdInteractiveAuthentication no' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_ROOT: &str = "echo 'PermitRootLogin prohibit-password' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_EMPTY: &str = "echo 'PermitEmptyPasswords no' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_TRIES: &str = "echo 'MaxAuthTries 4' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_X11: &str = "echo 'X11Forwarding no' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";
const FIX_PUBKEY: &str = "echo 'PubkeyAuthentication yes' | sudo tee -a /etc/ssh/sshd_config.d/01-darwaza-harden.conf && sudo sshd -t && (sudo systemctl reload ssh || sudo systemctl reload sshd)";

#[derive(Debug, Default, Clone)]
pub struct Config {
    /// Действующие значения (ключ — строчными).
    pub values: HashMap<String, String>,
    /// Ключи, которые встретились и внутри `Match`.
    pub in_match: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `sshd -T`: то, что действует.
    Effective,
    /// Разбор файлов: без проверки самого `sshd`.
    Files,
}

#[derive(Debug)]
pub struct SshData {
    pub source: Source,
    pub config: Config,
    /// Файл не прочитан или есть `Include` на чужой путь.
    pub incomplete: Option<Reason>,
}

fn strip_quotes(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// Разделить строку `sshd_config` на ключ и значение: пробел или `=`.
fn split_directive(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let key = line[..end].to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    Some((key, strip_quotes(rest).to_ascii_lowercase()))
}

fn feed(config: &mut Config, in_match: &mut bool, line: &str) {
    let Some((key, value)) = split_directive(line) else {
        return;
    };
    if key == "match" {
        *in_match = true;
        return;
    }
    if *in_match {
        config.in_match.insert(key);
    } else if config.values.len() < MAX_KEYS {
        config.values.entry(key).or_insert(value);
    }
}

/// Строки вида `путь:содержимое` (результат `grep -H`), сгруппированные по пути.
fn group_by_file(lines: &[String]) -> Vec<(String, Vec<String>)> {
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    for line in lines {
        let Some((path, content)) = line.split_once(':') else {
            continue;
        };
        match files.last_mut() {
            Some((last, body)) if last == path => {
                if body.len() < MAX_FILE_LINES {
                    body.push(content.to_string());
                }
            }
            _ => files.push((path.to_string(), vec![content.to_string()])),
        }
    }
    files
}

fn is_dropin_glob(arg: &str) -> bool {
    let arg = strip_quotes(arg);
    arg == "/etc/ssh/sshd_config.d/*.conf" || arg == "sshd_config.d/*.conf"
}

/// Свести файлы в одну картину по правилам разбора.
pub fn parse_files(main: &[String], dropin: &[String], unreadable_main: bool) -> SshData {
    let mut config = Config::default();
    let mut incomplete = if unreadable_main {
        Some(Reason::Unreadable)
    } else {
        None
    };
    if dropin.iter().any(|l| l.starts_with("unreadable ")) {
        incomplete = Some(Reason::Unreadable);
    }
    let dropin_files = group_by_file(
        &dropin
            .iter()
            .filter(|l| !l.starts_with("unreadable "))
            .cloned()
            .collect::<Vec<_>>(),
    );
    let main_files = group_by_file(main);
    let mut spliced = false;
    let mut in_match = false;
    for (_, body) in &main_files {
        for line in body {
            let trimmed = line.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower == "include" || lower.starts_with("include ") || lower.starts_with("include\t")
            {
                let args: Vec<&str> = trimmed.split_whitespace().skip(1).collect();
                if !args.is_empty() && args.iter().all(|a| is_dropin_glob(a)) {
                    if !spliced {
                        spliced = true;
                        for (_, file_body) in &dropin_files {
                            // Свой `Match` у каждого файла: он кончается с файлом.
                            let mut file_match = false;
                            for file_line in file_body {
                                feed(&mut config, &mut file_match, file_line);
                            }
                        }
                    }
                } else if incomplete.is_none() {
                    incomplete = Some(Reason::Incomplete);
                }
                continue;
            }
            feed(&mut config, &mut in_match, line);
        }
    }
    SshData {
        source: Source::Files,
        config,
        incomplete,
    }
}

/// Разобрать пробу `Ssh`.
pub fn parse(out: &Output) -> SshData {
    let files = {
        let main_section = out.get("main");
        let unreadable_main =
            main_section.map_or(true, |s| s.lines.first().is_some_and(|l| l == "unreadable"));
        let main_lines: Vec<String> = main_section.map(|s| s.lines.clone()).unwrap_or_default();
        let dropin: Vec<String> = out
            .get("dropin")
            .map(|s| s.lines.clone())
            .unwrap_or_default();
        parse_files(&main_lines, &dropin, unreadable_main)
    };
    if out.is_root() {
        if let Some(section) = out.get("sshd_t") {
            if section.lines.iter().any(|l| l == "rc=0") {
                let mut config = files.config.clone();
                config.values.clear();
                for line in section.lines.iter().filter(|l| !l.starts_with("rc=")) {
                    if let Some((key, value)) = line.split_once(' ') {
                        if config.values.len() < MAX_KEYS {
                            config
                                .values
                                .entry(key.to_ascii_lowercase())
                                .or_insert_with(|| value.trim().to_ascii_lowercase());
                        }
                    }
                }
                return SshData {
                    source: Source::Effective,
                    config,
                    incomplete: None,
                };
            }
        }
    }
    files
}

impl SshData {
    fn value(&self, key: &str) -> Option<&str> {
        self.config.values.get(key).map(String::as_str)
    }

    fn is_yes(&self, key: &str, default: bool) -> bool {
        match self.value(key) {
            Some(v) => v.split_whitespace().next() == Some("yes"),
            None => default,
        }
    }

    fn touched_by_match(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.config.in_match.contains(*k))
    }

    /// Можно ли войти по паролю: `PasswordAuthentication yes` или
    /// `KbdInteractiveAuthentication yes` вместе с `UsePAM yes`; если
    /// `AuthenticationMethods` требует и ключ, одного пароля мало.
    pub fn password_possible(&self) -> bool {
        let password = self.is_yes("passwordauthentication", true);
        let kbd = match self.value("kbdinteractiveauthentication") {
            Some(_) => self.is_yes("kbdinteractiveauthentication", true),
            None => self.is_yes("challengeresponseauthentication", true),
        };
        let pam = self.is_yes("usepam", false);
        let enabled = password || (kbd && pam);
        if !enabled {
            return false;
        }
        match self.value("authenticationmethods") {
            None | Some("any") => true,
            Some(methods) => methods.split_whitespace().any(|alternative| {
                alternative
                    .split(',')
                    .all(|m| match m.split(':').next().unwrap_or(m) {
                        "password" => password,
                        "keyboard-interactive" => kbd && pam,
                        _ => false,
                    })
            }),
        }
    }

    fn permit_root(&self) -> &str {
        match self.value("permitrootlogin") {
            Some("without-password") | None => "prohibit-password",
            Some(v) => v.split_whitespace().next().unwrap_or("prohibit-password"),
        }
    }
}

fn decorate(mut row: CheckRow, data: &SshData, keys: &[&str]) -> CheckRow {
    if data.source == Source::Files {
        row = row.qual("fromFilesOnly");
    }
    if data.touched_by_match(keys) {
        row = row.qual("inMatchBlock");
    }
    row
}

/// «Пройдено» с оговоркой про `Match` — не зелёное: значение в блоке `Match`
/// могло быть другим.
fn pass_or_match(id: &'static str, data: &SshData, keys: &[&str]) -> CheckRow {
    if data.touched_by_match(keys) {
        return decorate(CheckRow::not_checked(id, Reason::Incomplete), data, keys);
    }
    decorate(CheckRow::passed(id), data, keys)
}

/// Проверки A1–A3, A6, A7, A9. `empty_password_account` — найдена ли учётка
/// без пароля (данные из проб учёток) для повышения A3.
pub fn rows(collected: &Collected, empty_password_account: bool) -> Vec<CheckRow> {
    const IDS: [&str; 6] = ["A1", "A2", "A3", "A6", "A7", "A9"];
    let out = match &collected.ssh {
        None => return Vec::new(),
        Some(Err(reason)) => {
            return IDS
                .into_iter()
                .map(|id| CheckRow::not_checked(id, *reason))
                .collect()
        }
        Some(Ok(out)) => out,
    };
    let data = parse(out);
    if let Some(reason) = data.incomplete {
        return IDS
            .into_iter()
            .map(|id| CheckRow::not_checked(id, reason))
            .collect();
    }

    let password = data.password_possible();
    let root_yes = data.permit_root() == "yes";
    let pw_keys = [
        "passwordauthentication",
        "kbdinteractiveauthentication",
        "challengeresponseauthentication",
        "usepam",
        "authenticationmethods",
    ];
    let mut rows = Vec::new();

    // A1
    rows.push(if password {
        let level = if root_yes { Level::High } else { Level::Medium };
        let mut row = CheckRow::finding("A1", level);
        let via_password = data.is_yes("passwordauthentication", true);
        if via_password {
            row = row
                .fix(FIX_PASSWORD)
                .qual("viaPassword")
                .quote("passwordauthentication yes");
        } else {
            // Пароль через keyboard-interactive: своя команда, иначе
            // `PasswordAuthentication no` ничего бы не изменил.
            row = row
                .fix(FIX_KBD)
                .qual("viaKbdInteractive")
                .quote("kbdinteractiveauthentication yes")
                .quote("usepam yes");
        }
        decorate(row, &data, &pw_keys)
    } else {
        pass_or_match("A1", &data, &pw_keys)
    });

    // A2
    rows.push(if root_yes {
        let level = if password { Level::High } else { Level::Info };
        let mut row = CheckRow::finding("A2", level)
            .fix(FIX_ROOT)
            .quote("permitrootlogin yes");
        // Аудит сам идёт под root: тот, кто входит так по паролю, потеряет
        // вход после правки — окно предупреждает.
        if out.is_root() {
            row = row.qual("ranAsRoot");
        }
        decorate(row, &data, &["permitrootlogin"])
    } else {
        pass_or_match("A2", &data, &["permitrootlogin"])
    });

    // A3
    rows.push(if data.is_yes("permitemptypasswords", false) {
        let level = if empty_password_account {
            Level::Critical
        } else {
            Level::High
        };
        decorate(
            CheckRow::finding("A3", level)
                .fix(FIX_EMPTY)
                .quote("permitemptypasswords yes"),
            &data,
            &["permitemptypasswords"],
        )
    } else {
        pass_or_match("A3", &data, &["permitemptypasswords"])
    });

    // A6
    let tries = data
        .value("maxauthtries")
        .and_then(|v| v.split_whitespace().next())
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(6);
    rows.push(if tries > 6 {
        decorate(
            CheckRow::finding("A6", Level::Low)
                .fix(FIX_TRIES)
                .num("count", tries)
                .quote(&format!("maxauthtries {tries}")),
            &data,
            &["maxauthtries"],
        )
    } else {
        pass_or_match("A6", &data, &["maxauthtries"])
    });

    // A7
    rows.push(if data.is_yes("x11forwarding", false) {
        decorate(
            CheckRow::finding("A7", Level::Low)
                .fix(FIX_X11)
                .quote("x11forwarding yes"),
            &data,
            &["x11forwarding"],
        )
    } else {
        pass_or_match("A7", &data, &["x11forwarding"])
    });

    // A9
    rows.push(if !data.is_yes("pubkeyauthentication", true) {
        decorate(
            CheckRow::finding("A9", Level::Medium)
                .fix(FIX_PUBKEY)
                .quote("pubkeyauthentication no"),
            &data,
            &["pubkeyauthentication"],
        )
    } else {
        pass_or_match("A9", &data, &["pubkeyauthentication"])
    });
    rows
}

/// Можно ли войти по паролю — для других проверок (файрвол, fail2ban).
/// `None`, если SSH не удалось прочитать.
pub fn password_possible(collected: &Collected) -> Option<bool> {
    match &collected.ssh {
        Some(Ok(out)) => {
            let data = parse(out);
            match data.incomplete {
                Some(_) => None,
                None => Some(data.password_possible()),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    fn files(main: &str, dropin: &str) -> SshData {
        parse_files(&lines(main), &lines(dropin), false)
    }

    #[test]
    fn the_first_value_wins_not_the_last() {
        let data = files(
            "/etc/ssh/sshd_config:PasswordAuthentication no\n/etc/ssh/sshd_config:PasswordAuthentication yes",
            "",
        );
        assert_eq!(data.value("passwordauthentication"), Some("no"));
    }

    #[test]
    fn keys_and_values_are_case_insensitive_with_equals_and_quotes() {
        let data = files(
            "/etc/ssh/sshd_config:PERMITROOTLOGIN=\"YES\"\n/etc/ssh/sshd_config:maxauthtries = 9",
            "",
        );
        assert_eq!(data.permit_root(), "yes");
        assert_eq!(data.value("maxauthtries"), Some("9"));
    }

    #[test]
    fn dropins_count_only_where_the_include_stands() {
        let main = "/etc/ssh/sshd_config:Include /etc/ssh/sshd_config.d/*.conf\n\
                    /etc/ssh/sshd_config:PasswordAuthentication no";
        let dropin = "/etc/ssh/sshd_config.d/50-cloud-init.conf:PasswordAuthentication yes";
        let with_include = files(main, dropin);
        assert_eq!(with_include.value("passwordauthentication"), Some("yes"));

        let without_include = files("/etc/ssh/sshd_config:PasswordAuthentication no", dropin);
        assert_eq!(without_include.value("passwordauthentication"), Some("no"));
    }

    #[test]
    fn a_foreign_include_makes_the_check_incomplete() {
        let data = files("/etc/ssh/sshd_config:Include /srv/evil/*.conf", "");
        assert_eq!(data.incomplete, Some(Reason::Incomplete));
    }

    #[test]
    fn an_unreadable_file_makes_everything_unchecked() {
        let data = parse_files(
            &lines("/etc/ssh/sshd_config:UsePAM yes"),
            &lines("unreadable /etc/ssh/sshd_config.d/50-cloud-init.conf"),
            false,
        );
        assert_eq!(data.incomplete, Some(Reason::Unreadable));
        let data = parse_files(&[], &[], true);
        assert_eq!(data.incomplete, Some(Reason::Unreadable));
    }

    #[test]
    fn a_key_inside_match_is_not_a_pass() {
        let data = files(
            "/etc/ssh/sshd_config:PasswordAuthentication no\n\
             /etc/ssh/sshd_config:Match User bob\n\
             /etc/ssh/sshd_config:PasswordAuthentication yes",
            "",
        );
        assert_eq!(data.value("passwordauthentication"), Some("no"));
        let row = pass_or_match("A1", &data, &["passwordauthentication"]);
        assert_eq!(row.not_checked_reason, Some(Reason::Incomplete));
        assert!(row.qualifiers.contains(&"inMatchBlock"));
    }

    #[test]
    fn defaults_let_the_password_in_through_pam() {
        // Ключей нет вовсе: PasswordAuthentication yes по умолчанию.
        assert!(files("", "").password_possible());
        // Пароль выключен, но KbdInteractive + UsePAM пускают по паролю.
        let data = files(
            "/c:PasswordAuthentication no\n/c:KbdInteractiveAuthentication yes\n/c:UsePAM yes",
            "",
        );
        assert!(data.password_possible());
        // Старое имя ключа.
        let data = files(
            "/c:PasswordAuthentication no\n/c:ChallengeResponseAuthentication yes\n/c:UsePAM yes",
            "",
        );
        assert!(data.password_possible());
        // Без PAM второй путь закрыт.
        let data = files("/c:PasswordAuthentication no\n/c:UsePAM no", "");
        assert!(!data.password_possible());
    }

    #[test]
    fn a_required_key_means_the_password_alone_is_not_enough() {
        let data = files("/c:AuthenticationMethods publickey,password", "");
        assert!(!data.password_possible());
    }

    fn collected(script: &str) -> Collected {
        Collected {
            ssh: Some(Output::parse(script)),
            ..Collected::default()
        }
    }

    #[test]
    fn root_login_by_password_is_high_and_without_password_only_info() {
        let by_password = collected(
            "DZAUDIT1\n@@uid\n1000\n@@sshd_t\n@@main\n/c:PermitRootLogin yes\n@@dropin\n@@end\n",
        );
        let a2 = rows(&by_password, false)
            .into_iter()
            .find(|r| r.id == "A2")
            .unwrap();
        assert_eq!(a2.severity, Some(Level::High));

        let keys_only = collected(
            "DZAUDIT1\n@@uid\n1000\n@@sshd_t\n@@main\n/c:PermitRootLogin yes\n/c:PasswordAuthentication no\n@@dropin\n@@end\n",
        );
        let a2 = rows(&keys_only, false)
            .into_iter()
            .find(|r| r.id == "A2")
            .unwrap();
        assert_eq!(a2.severity, Some(Level::Info));
    }

    #[test]
    fn empty_passwords_are_critical_with_an_account_without_a_password() {
        let c = collected(
            "DZAUDIT1\n@@uid\n1000\n@@sshd_t\n@@main\n/c:PermitEmptyPasswords yes\n@@dropin\n@@end\n",
        );
        let a3 = |empty| {
            rows(&c, empty)
                .into_iter()
                .find(|r| r.id == "A3")
                .unwrap()
                .severity
        };
        assert_eq!(a3(false), Some(Level::High));
        assert_eq!(a3(true), Some(Level::Critical));
    }

    #[test]
    fn root_reads_the_effective_values() {
        let c = collected(
            "DZAUDIT1\n@@uid\n0\n@@sshd_t\npasswordauthentication no\nkbdinteractiveauthentication no\nusepam yes\npermitrootlogin prohibit-password\nrc=0\n@@main\n/c:PasswordAuthentication yes\n@@dropin\n@@end\n",
        );
        let Some(Ok(out)) = &c.ssh else { panic!() };
        let data = parse(out);
        assert_eq!(data.source, Source::Effective);
        assert!(!data.password_possible());
    }

    #[test]
    fn garbage_in_the_config_never_panics() {
        let long = "x ".repeat(5000);
        for text in [
            "",
            "=",
            "==\u{0}",
            "Match",
            "Include",
            "key=",
            long.as_str(),
        ] {
            let _ = files(&format!("/c:{text}"), &format!("/d:{text}"));
        }
    }
}
