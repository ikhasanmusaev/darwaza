//! Разбор вывода скрипта «Следов» в строки снимка. Строго, по образцу: что не
//! разобралось, считается в `unparsed`. Содержимое файлов в снимок не идёт:
//! только виды, имена, отпечатки и хеши.

use super::{clean, sha256_hex, short_hash, valid_label_path, Section, FILE_LIMIT, PASSWD_LIMIT};
use crate::audit::ssh_checks;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use std::collections::HashMap;

/// Строка снимка. `text` — живая строка из нынешнего чтения, только в памяти:
/// в базу не пишется.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: &'static str,
    pub subject: String,
    pub digest: String,
    /// Только тип, признаки, uid, оболочка, порт.
    pub extra: String,
    pub text: Option<String>,
}

impl Item {
    fn new(kind: &'static str, subject: impl Into<String>, digest: impl Into<String>) -> Self {
        Self {
            kind,
            subject: subject.into(),
            digest: digest.into(),
            extra: String::new(),
            text: None,
        }
    }
}

/// Всё, что прочитали за один раз.
#[derive(Debug, Default)]
pub struct Live {
    pub items: Vec<Item>,
    /// Виды, которые не удалось прочитать (нет прав): «не проверено».
    pub not_checked: Vec<String>,
    /// Файлы, упёршиеся в предел: «проверен частично».
    pub partial: Vec<String>,
    /// Строки, которые не разобрались.
    pub unparsed: usize,
    /// Имена процессов с высокой загрузкой (для сверки с закрытым списком).
    pub procs: Vec<String>,
    /// uid под которым шла проба.
    pub root: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    Read,
    Unreadable,
    Symlink,
    Special,
}

#[derive(Debug)]
struct FileEntry {
    path: String,
    state: FileState,
    lines: Vec<String>,
    partial: bool,
}

#[derive(Debug, Default)]
struct Group {
    lines: Vec<String>,
    files: Vec<FileEntry>,
    /// Одна из собственных строк длиннее предела и обрезана.
    cut: bool,
}

fn bytes(lines: &[String]) -> usize {
    lines.iter().map(|l| l.len() + 1).sum()
}

/// Закрытый список имён процессов-майнеров (точное совпадение, строчными).
pub const MINERS: &[&str] = &[
    "xmrig",
    "xmr-stak",
    "minerd",
    "cpuminer",
    "ethminer",
    "kdevtmpfsi",
    "kinsing",
    "nanominer",
    "lolminer",
];

const GROUPS: &[&str] = &[
    "uid", "passwd", "keys", "sudoers", "ports", "cron", "timers", "units", "sshd", "preload",
    "ps", "sshd_t",
];

/// Путь, который можно показать: печатные знаки ASCII, остальное — «?».
fn shown_path(path: &str) -> String {
    let plain: String = path
        .chars()
        .take(200)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect();
    plain.replace("..", "??")
}

/// Разложить секции по группам: за заголовком группы идут `file`, `unreadable`,
/// `symlink`, `special` (у них путь в аргументе). Вторая группа с тем же именем
/// не принимается: первая выигрывает.
fn group(sections: Vec<Section>, unparsed: &mut usize) -> HashMap<String, Group> {
    let mut groups: HashMap<String, Group> = HashMap::new();
    let mut current: Option<String> = None;
    let mut skip = false;
    for section in sections {
        let name = section.name.as_str();
        if GROUPS.contains(&name) {
            if groups.contains_key(name) {
                // Повторный заголовок: его содержимое не принимаем.
                *unparsed += 1;
                skip = true;
                current = None;
                continue;
            }
            skip = false;
            groups.insert(
                name.to_string(),
                Group {
                    cut: section.cut,
                    lines: section.lines,
                    files: Vec::new(),
                },
            );
            current = Some(name.to_string());
            continue;
        }
        let state = match name {
            "file" => FileState::Read,
            "unreadable" => FileState::Unreadable,
            "symlink" => FileState::Symlink,
            "special" => FileState::Special,
            _ => {
                *unparsed += 1;
                continue;
            }
        };
        if skip {
            continue;
        }
        let by_user = matches!(current.as_deref(), Some("keys" | "cron"));
        let Some(owner) = current.as_ref().and_then(|c| groups.get_mut(c)) else {
            *unparsed += 1;
            continue;
        };
        // `crontab-user` — единственная метка не из пути.
        let mut path = section.arg.clone();
        if path != "crontab-user" && !valid_label_path(&path) {
            // Ключи и crontab пользователя с необычным именем: непонятные знаки
            // меняются на «?», и файл дальше назван непроверенным, а не потерян.
            if !(by_user && path.starts_with('/')) {
                *unparsed += 1;
                continue;
            }
            path = shown_path(&path);
        }
        let partial =
            state == FileState::Read && (bytes(&section.lines) > FILE_LIMIT || section.cut);
        owner.files.push(FileEntry {
            path,
            state,
            lines: if state == FileState::Read {
                section.lines
            } else {
                Vec::new()
            },
            partial,
        });
    }
    groups
}

/// Разобрать вывод. `login_user` — под кем идёт проба (для `$HOME` вне
/// `/home` и `/root`).
pub fn parse(sections: Vec<Section>, login_user: &str) -> Live {
    let mut live = Live::default();
    let groups = group(sections, &mut live.unparsed);

    live.root = groups
        .get("uid")
        .and_then(|g| g.lines.iter().find(|l| !l.trim().is_empty()))
        .is_some_and(|l| l.trim() == "0");

    if let Some(g) = groups.get("passwd") {
        parse_passwd(g, &mut live);
    } else {
        live.not_checked.push("passwd".into());
    }
    match groups.get("keys") {
        Some(g) => parse_keys(g, login_user, &mut live),
        None => live.not_checked.push("keys".into()),
    }
    match groups.get("sudoers") {
        Some(g) => parse_sudoers(g, &mut live),
        None => live.not_checked.push("sudoers".into()),
    }
    if let Some(g) = groups.get("ports") {
        parse_ports(&g.lines, &mut live);
    } else {
        live.not_checked.push("ports".into());
    }
    match groups.get("cron") {
        Some(g) => parse_cron(g, &mut live),
        None => live.not_checked.push("cron".into()),
    }
    if let Some(g) = groups.get("timers") {
        parse_timers(&g.lines, &mut live);
    }
    if let Some(g) = groups.get("units") {
        parse_units(&g.lines, &mut live);
    }
    match groups.get("sshd") {
        Some(g) => parse_sshd(g, groups.get("sshd_t"), &mut live),
        None => live.not_checked.push("sshd".into()),
    }
    if let Some(g) = groups.get("preload") {
        parse_preload(g, &mut live);
    }
    if let Some(g) = groups.get("ps") {
        parse_ps(&g.lines, &mut live);
    }
    // Майнеры по точному имени процесса. Слабая проверка: процесс переименовывают,
    // и отсутствие находки не значит «майнеров нет».
    let miners: Vec<String> = live
        .procs
        .iter()
        .map(|p| p.to_ascii_lowercase())
        .filter(|p| MINERS.contains(&p.as_str()))
        .collect();
    for name in miners {
        if !live.items.iter().any(|i| i.kind == "miner" && i.subject == name) {
            live.items.push(Item::new("miner", name, ""));
        }
    }
    merge_repeats(&mut live.items);
    live.not_checked.sort();
    live.not_checked.dedup();
    live.partial.sort();
    live.partial.dedup();
    live
}

/// Одинаковые вид и имя — одна строка: в снимке на них одно место, и второй
/// ключ с другими параметрами вечно числился бы изменённым. Хеш — по всем
/// вариантам сразу, порядок строк на сервере на него не влияет. Тревожный
/// вариант важнее: по нему строка и показывается.
fn merge_repeats(items: &mut Vec<Item>) {
    let mut at: HashMap<(&'static str, String), usize> = HashMap::new();
    let mut merged: Vec<(Item, Vec<String>)> = Vec::new();
    for item in items.drain(..) {
        let key = (item.kind, item.subject.clone());
        match at.get(&key) {
            Some(i) => {
                let (kept, digests) = &mut merged[*i];
                digests.push(item.digest.clone());
                if super::diff::is_red(&item) && !super::diff::is_red(kept) {
                    *kept = item;
                }
            }
            None => {
                at.insert(key, merged.len());
                let digests = vec![item.digest.clone()];
                merged.push((item, digests));
            }
        }
    }
    items.extend(merged.into_iter().map(|(mut item, mut digests)| {
        digests.sort();
        digests.dedup();
        if digests.len() > 1 {
            item.digest = short_hash(&digests.join("\n"));
        }
        item
    }));
}

// ───────────────────────────── passwd ─────────────────────────────

/// Имя учётной записи: и `ivan.petrov`, и `Deploy` — обычные имена.
fn valid_account(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn login_shell(shell: &str) -> bool {
    shell.starts_with('/')
        && !shell.ends_with("/nologin")
        && !shell.ends_with("/false")
        && !matches!(shell, "/bin/sync" | "/sbin/shutdown" | "/sbin/halt")
}

/// Метка «прочитан не целиком» для `/etc/passwd`.
pub const PASSWD_PARTIAL: &str = "passwd:/etc/passwd";

fn parse_passwd(group: &Group, live: &mut Live) {
    let mut lines: &[String] = &group.lines;
    let over = bytes(lines) > PASSWD_LIMIT;
    if over || group.cut {
        live.partial.push(PASSWD_PARTIAL.into());
    }
    if over {
        // Последняя запись оборвана на полуслове: сверять её нельзя.
        let last = lines.iter().rposition(|l| !l.trim().is_empty());
        lines = &lines[..last.unwrap_or(0)];
    }
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 7 {
            live.unparsed += 1;
            continue;
        }
        let (name, uid, shell) = (f[0], f[2], f[6]);
        let (true, Ok(uid_n)) = (valid_account(name), uid.parse::<u32>()) else {
            live.unparsed += 1;
            continue;
        };
        if shell.len() > 64 || shell.chars().any(char::is_control) {
            live.unparsed += 1;
            continue;
        }
        if uid_n != 0 && !login_shell(shell) {
            continue;
        }
        let mut item = Item::new("account", name, short_hash(&format!("{uid_n}:{shell}")));
        item.extra = format!("uid={uid_n};shell={shell}");
        live.items.push(item);
    }
}

// ───────────────────────────── ключи входа ─────────────────────────────

const KEY_TYPES: &[&str] = &[
    "ssh-rsa",
    "ssh-dss",
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

/// Разделить строку по пробелам вне двойных кавычек (в параметрах ключа бывают
/// пробелы внутри `command="..."`; `\"` внутри кавычек не закрывает их).
fn tokens(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                out.push(&line[s..i]);
            }
        } else {
            if start.is_none() {
                start = Some(i);
            }
            if c == '"' {
                quoted = true;
            }
        }
    }
    if let Some(s) = start {
        out.push(&line[s..]);
    }
    out
}

/// Отпечаток SHA256 по blob ключа, как печатает `ssh-keygen -l`.
fn fingerprint(blob_b64: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let blob = STANDARD.decode(blob_b64).ok()?;
    if blob.len() < 8 {
        return None;
    }
    Some(format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(&blob))))
}

/// Признаки параметров ключа: `command=` и `from=` (имя параметра — без учёта
/// регистра, по границе параметра).
fn option_flags(options: &str) -> (bool, bool, bool) {
    let (mut cmd, mut from, mut cert) = (false, false, false);
    let mut quoted = false;
    let mut escaped = false;
    let mut name = String::new();
    let mut at_name = true;
    let check = |n: &str, cmd: &mut bool, from: &mut bool, cert: &mut bool| match n
        .to_ascii_lowercase()
        .as_str()
    {
        "command" => *cmd = true,
        "from" => *from = true,
        "cert-authority" => *cert = true,
        _ => {}
    };
    for c in options.chars() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => {
                if at_name {
                    check(&name, &mut cmd, &mut from, &mut cert);
                }
                name.clear();
                at_name = true;
            }
            '=' => {
                if at_name {
                    check(&name, &mut cmd, &mut from, &mut cert);
                }
                at_name = false;
            }
            _ if at_name => name.push(c),
            _ => {}
        }
    }
    if at_name {
        check(&name, &mut cmd, &mut from, &mut cert);
    }
    (cmd, from, cert)
}

/// Пользователь по пути ключа. `$HOME` вне `/home` и `/root` — под входным.
fn key_owner(path: &str, login_user: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("/root/") {
        return rest
            .starts_with(".ssh/authorized_keys")
            .then(|| "root".to_string());
    }
    if let Some(rest) = path.strip_prefix("/home/") {
        let (user, tail) = rest.split_once('/')?;
        if !tail.starts_with(".ssh/authorized_keys") {
            return None;
        }
        return valid_account(user).then(|| user.to_string());
    }
    if path.ends_with("/.ssh/authorized_keys") || path.ends_with("/.ssh/authorized_keys2") {
        return Some(login_user.to_string());
    }
    None
}

/// Как назвать непроверенное: имя каталога или файла пользователя, а если путь
/// другой — он сам. Запятая — разделитель списка в базе.
fn owner_label(path: &str, dir: &str) -> String {
    path.strip_prefix(dir)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(path)
        .replace(',', "?")
}

fn parse_keys(group: &Group, login_user: &str, live: &mut Live) {
    // Один файл бывает перечислен дважды (`$HOME` и `/home/<он>`).
    let mut seen: Vec<&str> = Vec::new();
    for file in &group.files {
        if seen.contains(&file.path.as_str()) {
            continue;
        }
        seen.push(&file.path);
        let Some(user) = key_owner(&file.path, login_user) else {
            live.unparsed += 1;
            // Одного счётчика мало: ключи этого пользователя не сверены, и его
            // надо назвать.
            live.not_checked.push(format!("keys:{}", owner_label(&file.path, "/home/")));
            continue;
        };
        match file.state {
            FileState::Unreadable => {
                // Один закрытый файл не выключает сверку чужих ключей.
                live.not_checked.push(format!("keys:{user}"));
                continue;
            }
            FileState::Symlink => {
                live.items.push(Item::new("key_link", user, "symlink"));
                continue;
            }
            FileState::Special => {
                live.items.push(Item::new("key_special", user, "special"));
                continue;
            }
            FileState::Read => {}
        }
        if file.partial {
            live.partial.push(format!("keys:{user}"));
        }
        for line in &file.lines {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let toks = tokens(line);
            // Строка, которую разбор не понял (незнакомый тип ключа и т. п.), для
            // sshd может быть рабочей: она отдельный вид, новая — находка.
            let parsed = toks
                .iter()
                .position(|t| KEY_TYPES.contains(t))
                .and_then(|at| Some((at, fingerprint(toks.get(at + 1)?)?)));
            let Some((at, fp)) = parsed else {
                live.unparsed += 1;
                live.items.push(Item::new(
                    "key_raw",
                    format!("{user}:{}", short_hash(line)),
                    "raw",
                ));
                continue;
            };
            let options = toks[..at].join(" ");
            let (cmd, from, cert) = option_flags(&options);
            let flags = [(cmd, "command"), (from, "from"), (cert, "cert")]
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, n)| *n)
                .collect::<Vec<_>>()
                .join(",");
            let flags = flags.as_str();
            let mut item = Item::new("key", format!("{user}:{fp}"), short_hash(flags));
            item.extra = flags.to_string();
            // Строку показываем только когда в ней параметр `command=` или
            // `cert-authority`: комментарий ключа пишет противник, и без нужды он
            // на экран не идёт.
            if cmd || cert {
                item.text = Some(clean(line, 160));
            }
            live.items.push(item);
        }
    }
}

// ───────────────────────────── sudoers ─────────────────────────────

fn sudoers_path_ok(path: &str) -> bool {
    path == "/etc/sudoers"
        || path
            .strip_prefix("/etc/sudoers.d/")
            .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

fn file_digest(file: &FileEntry) -> String {
    sha256_hex(file.lines.join("\n").as_bytes())
}

fn parse_sudoers(group: &Group, live: &mut Live) {
    for file in &group.files {
        // Каталог закрыт для чтения: файлов в нём не перечислить.
        if file.path == "/etc/sudoers.d" && file.state == FileState::Unreadable {
            live.not_checked.push("sudoers".into());
            continue;
        }
        if !sudoers_path_ok(&file.path) {
            live.unparsed += 1;
            continue;
        }
        match file.state {
            FileState::Read => {
                let mut item = Item::new("sudoers", file.path.clone(), file_digest(file));
                if file.partial {
                    live.partial.push(format!("sudoers:{}", file.path));
                    item.extra = "partial".into();
                }
                live.items.push(item);
            }
            _ => live.not_checked.push("sudoers".into()),
        }
    }
}

// ───────────────────────────── порты ─────────────────────────────

fn addr_ok(addr: &str) -> bool {
    !addr.is_empty()
        && addr.len() <= 64
        && addr
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'[' | b']' | b'*' | b'%' | b'-' | b'_'))
}

/// Имя процесса из `users:(("sshd",pid=1,fd=3))`.
fn process_name(field: &str) -> Option<String> {
    let rest = field.strip_prefix("users:((\"")?;
    let (name, _) = rest.split_once('"')?;
    let ok = !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b':' | b'/'));
    ok.then(|| name.to_string())
}

fn parse_ports(lines: &[String], live: &mut Live) {
    for line in lines.iter().take(2000) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.is_empty() || f[0] == "Netid" {
            continue;
        }
        if f.len() < 6 || !matches!(f[0], "tcp" | "udp") {
            live.unparsed += 1;
            continue;
        }
        let Some((addr, port)) = f[4].rsplit_once(':') else {
            live.unparsed += 1;
            continue;
        };
        let (true, Ok(port)) = (addr_ok(addr), port.parse::<u16>()) else {
            live.unparsed += 1;
            continue;
        };
        let proc_name = f.get(6).and_then(|p| process_name(p));
        let mut item = Item::new(
            "port",
            format!("{}/{addr}:{port}", f[0]),
            proc_name.clone().unwrap_or_else(|| "-".into()),
        );
        item.extra = proc_name.unwrap_or_default();
        live.items.push(item);
    }
}

// ───────────────────────────── cron ─────────────────────────────

fn cron_source_ok(path: &str) -> bool {
    path == "crontab-user"
        || path == "/etc/crontab"
        || path
            .strip_prefix("/etc/cron.d/")
            .is_some_and(|n| !n.is_empty() && !n.contains('/'))
        || path
            .strip_prefix("/var/spool/cron/crontabs/")
            .is_some_and(valid_account)
}

fn parse_cron(group: &Group, live: &mut Live) {
    for file in &group.files {
        if !cron_source_ok(&file.path) {
            live.unparsed += 1;
            live.not_checked
                .push(format!("cron:{}", owner_label(&file.path, "/var/spool/cron/crontabs/")));
            continue;
        }
        if file.state != FileState::Read {
            live.not_checked.push("cron".into());
            continue;
        }
        if file.partial {
            live.partial.push(format!("cron:{}", file.path));
        }
        for line in &file.lines {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let hash = short_hash(line);
            let mut item = Item::new("cron", format!("{}:{hash}", file.path), hash);
            // Строка нужна, чтобы показать находку; в базу не пишется.
            item.text = Some(clean(line, 160));
            if download_exec(line) {
                item.extra = "dl".into();
            }
            live.items.push(item);
        }
    }
}

/// Строка cron, которая тянет и запускает чужое: `curl … | sh`, `wget … | sh`,
/// `base64 -d`. Это код находки, а не оценка «чисто» для остальных строк.
pub fn download_exec(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    let fetch = l.contains("curl") || l.contains("wget");
    let to_shell = ["| sh", "|sh", "| bash", "|bash", "| /bin/sh", "| /bin/bash"]
        .iter()
        .any(|p| l.contains(p));
    (fetch && to_shell) || l.contains("base64 -d") || l.contains("base64 --decode")
}

// ───────────────────────────── службы ─────────────────────────────

fn unit_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b':' | b'\\'))
        && name.contains('.')
}

fn parse_timers(lines: &[String], live: &mut Live) {
    for line in lines.iter().take(2000) {
        if line.trim().is_empty() {
            continue;
        }
        match line.split_whitespace().find(|t| t.ends_with(".timer")) {
            Some(name) if unit_ok(name) => live.items.push(Item::new("timer", name, "")),
            _ => live.unparsed += 1,
        }
    }
}

fn parse_units(lines: &[String], live: &mut Live) {
    for line in lines.iter().take(4000) {
        let Some(name) = line.split_whitespace().next() else {
            continue;
        };
        if unit_ok(name) {
            live.items.push(Item::new("unit", name, ""));
        } else {
            live.unparsed += 1;
        }
    }
}

// ───────────────────────────── sshd ─────────────────────────────

/// Обычные значения `AuthorizedKeysFile` (строчными, как их хранит разбор):
/// умолчание OpenSSH и то, что стоит в заводских настройках RHEL и родных ей.
pub const DEFAULT_AUTH_KEYS_FILES: [&str; 2] = [
    ".ssh/authorized_keys .ssh/authorized_keys2",
    ".ssh/authorized_keys",
];

const SSHD_KEYS: &[&str] = &[
    "permitrootlogin",
    "passwordauthentication",
    "authorizedkeysfile",
    "authorizedkeyscommand",
    "trustedusercakeys",
    "port",
];

fn sshd_path_ok(path: &str) -> bool {
    path == "/etc/ssh/sshd_config"
        || path
            .strip_prefix("/etc/ssh/sshd_config.d/")
            .is_some_and(|n| n.ends_with(".conf") && !n.contains('/'))
}

fn parse_sshd(group: &Group, effective: Option<&Group>, live: &mut Live) {
    let mut main: Vec<String> = Vec::new();
    let mut dropin: Vec<String> = Vec::new();
    let mut unreadable_main = false;
    for file in &group.files {
        if !sshd_path_ok(&file.path) {
            live.unparsed += 1;
            continue;
        }
        let is_main = file.path == "/etc/ssh/sshd_config";
        if file.state != FileState::Read {
            if is_main {
                unreadable_main = true;
            }
            live.not_checked.push("sshd".into());
            continue;
        }
        if file.partial {
            live.partial.push(format!("sshd:{}", file.path));
        }
        live.items
            .push(Item::new("sshd_file", file.path.clone(), file_digest(file)));
        let target = if is_main { &mut main } else { &mut dropin };
        for line in &file.lines {
            target.push(format!("{}:{line}", file.path));
        }
    }
    let data = ssh_checks::parse_files(&main, &dropin, unreadable_main);
    let mut values: HashMap<String, String> = HashMap::new();
    for key in SSHD_KEYS {
        if let Some(v) = data.config.values.get(*key) {
            values.insert((*key).to_string(), v.clone());
        }
    }
    // `sshd -T` (под sudo) — то, что действует: он важнее разбора файлов.
    if let Some(eff) = effective {
        let mut seen: Vec<&str> = Vec::new();
        for line in &eff.lines {
            let Some((k, v)) = line.split_once(' ') else {
                continue;
            };
            if SSHD_KEYS.contains(&k) && !seen.contains(&k) {
                seen.push(k);
                values.insert(k.to_string(), v.trim().to_ascii_lowercase());
            }
        }
    }
    for key in SSHD_KEYS {
        if let Some(v) = values.get(*key) {
            let value = clean(v, 64);
            let mut item = Item::new("sshd_value", *key, short_hash(&value));
            item.extra = value;
            live.items.push(item);
        }
    }
}

// ───────────────────────────── прочее ─────────────────────────────

fn parse_preload(group: &Group, live: &mut Live) {
    if group.files.iter().any(|f| f.state != FileState::Read) {
        live.not_checked.push("preload".into());
        return;
    }
    let body: Vec<&str> = group
        .lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if !body.is_empty() {
        let mut item = Item::new(
            "preload",
            "/etc/ld.so.preload",
            sha256_hex(body.join("\n").as_bytes()),
        );
        item.text = Some(clean(body[0], 160));
        live.items.push(item);
    }
}

fn parse_ps(lines: &[String], live: &mut Live) {
    for line in lines.iter().take(32) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || f[0] == "USER" {
            continue;
        }
        // Имя процесса — чужой текст: чистим и режем.
        live.procs.push(clean(f[2], 32));
    }
}
