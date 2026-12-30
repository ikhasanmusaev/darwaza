//! Чтение сервера перед прогоном (#321, К4): одна проба постоянным текстом и
//! разбор её вывода.
//!
//! Вывод сервера недоверенный (требование 3): наружу из него идут только числа,
//! булевы значения и слова из закрытого списка. Мусор на входе — «нельзя
//! подготовить», а не прогон. Единственный параметр пробы — список ключей
//! sysctl из каталога (константы приложения).

use crate::audit::text::Output;
use std::collections::HashMap;

/// Метка и разделы — те же, что у аудита (`audit::text`).
const HEAD: &str = concat!(
    "echo DZAUDIT1; ",
    // Те же каталоги, что у шагов прогона: `sshd` и `sysctl` лежат в /usr/sbin.
    "PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@groups\"; id -Gn; ",
    "echo \"@@sudo\"; SU=; ",
    "if [ \"$(id -u)\" = 0 ]; then echo root; ",
    "elif command -v sudo >/dev/null 2>&1; then ",
    // `-k` забывает запомненный пароль, `-n` не спрашивает: «нужен пароль» —
    // только по ответу sudo, а не по любому отказу.
    "R=$(LC_ALL=C timeout 5 sudo -k -n true 2>&1); C=$?; ",
    "if [ \"$C\" = 0 ]; then echo nopasswd; SU=ok; ",
    "elif [ \"$C\" = 124 ]; then echo timeout; ",
    "else case \"$R\" in *\"a password is required\"*) echo needpass;; *) echo nosudo;; esac; fi; ",
    "else echo nosudo; fi; ",
    "echo \"@@systemd\"; if [ -d /run/systemd/system ]; then echo yes; fi; ",
    "echo \"@@units\"; ",
    "for u in ssh sshd; do if systemctl cat \"$u.service\" >/dev/null 2>&1; then echo \"$u\"; fi; done; ",
    "echo \"@@osrel\"; grep -E \"^(ID|ID_LIKE)=\" /etc/os-release 2>/dev/null; ",
    "echo \"@@now\"; date +%s; ",
    // Действующие настройки sshd: от root или через `sudo -n`.
    "echo \"@@sshd_t\"; ",
    "if [ \"$(id -u)\" = 0 ]; then timeout 25 sshd -T 2>/dev/null; echo \"rc=$?\"; ",
    "elif [ \"$SU\" = ok ]; then timeout 25 sudo -n sshd -T 2>/dev/null; echo \"rc=$?\"; fi; ",
    "echo \"@@include\"; grep -Hi \"^ *Include\" /etc/ssh/sshd_config 2>/dev/null; ",
    "echo \"@@ourssh\"; ",
    "if [ -e /etc/ssh/sshd_config.d/01-darwaza-harden.conf ]; then ",
    "if [ -r /etc/ssh/sshd_config.d/01-darwaza-harden.conf ]; then ",
    "sha256sum /etc/ssh/sshd_config.d/01-darwaza-harden.conf; else echo unreadable; fi; else echo none; fi; ",
    "echo \"@@oursysctl\"; ",
    "if [ -e /etc/sysctl.d/90-darwaza-harden.conf ]; then ",
    "if [ -r /etc/sysctl.d/90-darwaza-harden.conf ]; then ",
    "sha256sum /etc/sysctl.d/90-darwaza-harden.conf; else echo unreadable; fi; else echo none; fi; ",
    // Строки нашего файла: по ним новый прогон сохраняет то, что поставил прежний.
    "echo \"@@oursshlines\"; ",
    "grep -E \"^[A-Za-z]\" /etc/ssh/sshd_config.d/01-darwaza-harden.conf 2>/dev/null | head -100; ",
    "echo \"@@oursysctllines\"; ",
    "grep -E \"^[A-Za-z]\" /etc/sysctl.d/90-darwaza-harden.conf 2>/dev/null | head -100; ",
    "echo \"@@leftover\"; ",
    "if [ -e /run/darwaza-protect ]; then echo dir; fi; ",
    "if systemctl list-units --all --plain --no-legend \"darwaza-rollback-*\" 2>/dev/null | grep -q . ; then echo timer; fi; ",
    "for u in ssh fw bf; do if systemctl is-active --quiet darwaza-rollback-$u.timer 2>/dev/null; then echo timeractive; fi; done; ",
    "echo \"@@lock\"; ",
    "if [ -e /run/darwaza-protect.lock ]; then stat -c %Y /run/darwaza-protect.lock; fi; ",
    "echo \"@@iface\"; ",
    "grep -H . /proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects 2>/dev/null; ",
    "echo \"@@sysctlfiles\"; ",
    "grep -Hs \"^[[:space:]]*[a-z]\" /etc/sysctl.conf /etc/sysctl.d/*.conf /run/sysctl.d/*.conf ",
    "/usr/lib/sysctl.d/*.conf /lib/sysctl.d/*.conf 2>/dev/null | head -3000; ",
    // П3: apt и пакет, действующие значения apt, таймеры, наш файл.
    "echo \"@@apt\"; ",
    "if command -v apt-get >/dev/null 2>&1; then if command -v dpkg >/dev/null 2>&1; then echo apt; fi; fi; ",
    "if dpkg -s unattended-upgrades >/dev/null 2>&1; then echo pkg; fi; ",
    "echo \"@@aptconf\"; ",
    "apt-config dump 2>/dev/null | grep -E \"^(APT::Periodic::(Update-Package-Lists|Unattended-Upgrade)|Unattended-Upgrade::Automatic-Reboot) \" | head -10; ",
    "echo \"@@aptunits\"; ",
    "for t in apt-daily.timer apt-daily-upgrade.timer; do echo \"$t $(systemctl is-enabled $t 2>/dev/null || true)\"; done; ",
    "echo \"@@ourapt\"; ",
    "if [ -e /etc/apt/apt.conf.d/52-darwaza-auto-upgrades ]; then ",
    "if [ -r /etc/apt/apt.conf.d/52-darwaza-auto-upgrades ]; then ",
    "sha256sum /etc/apt/apt.conf.d/52-darwaza-auto-upgrades; else echo unreadable; fi; else echo none; fi; ",
    // П2: порт, на который вошли сами (4-е поле), и наличие ufw.
    "echo \"@@sshconn\"; echo \"$SSH_CONNECTION\"; ",
    "echo \"@@ufwbin\"; if command -v ufw >/dev/null 2>&1; then echo ufw; fi; ",
    // П5: чужой fail2ban и sshguard, наша метка, программа бана, наш файл.
    "echo \"@@f2b\"; ",
    "if command -v fail2ban-client >/dev/null 2>&1; then echo cmd; fi; ",
    "if systemctl list-unit-files fail2ban.service --no-legend 2>/dev/null | grep -q . ; then echo unit; fi; ",
    "if command -v sshguard >/dev/null 2>&1; then echo sshguard; fi; ",
    "if systemctl list-unit-files sshguard.service --no-legend 2>/dev/null | grep -q . ; then echo sshguard; fi; ",
    "if systemctl is-active --quiet fail2ban 2>/dev/null; then echo active; fi; ",
    "if [ -e /var/lib/darwaza-protect/fail2ban.ours ]; then echo mark; fi; ",
    "if command -v nft >/dev/null 2>&1; then echo nft; fi; ",
    "if command -v iptables >/dev/null 2>&1; then echo iptables; fi; ",
    "echo \"@@ourf2b\"; ",
    "if [ -e /etc/fail2ban/jail.d/darwaza-sshd.local ]; then ",
    "if [ -r /etc/fail2ban/jail.d/darwaza-sshd.local ]; then ",
    "sha256sum /etc/fail2ban/jail.d/darwaza-sshd.local; else echo unreadable; fi; else echo none; fi; ",
    "echo \"@@sysctl\"; "
);

/// Чтение для П2 от root (`sudo -n` или с паролем): состояние ufw, правила,
/// чужие правила iptables, Docker, порты, слушающие наружу. Только чтение.
pub const FIREWALL_SCRIPT: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@ufwstate\"; ufw status verbose 2>/dev/null | head -40; ",
    "echo \"@@ufwadded\"; ufw show added 2>/dev/null | head -300; ",
    "echo \"@@ufwdefaults\"; grep -E \"^DEFAULT_(INPUT|OUTPUT)_POLICY=\" /etc/default/ufw 2>/dev/null | head -4; ",
    "echo \"@@docker\"; ",
    "if command -v docker >/dev/null 2>&1; then echo docker; fi; ",
    "if systemctl is-active --quiet docker 2>/dev/null; then echo docker; fi; ",
    "echo \"@@otherfw\"; ",
    "if systemctl is-active --quiet firewalld 2>/dev/null; then echo firewalld; fi; ",
    "if command -v iptables >/dev/null 2>&1; then iptables -S 2>/dev/null | grep -E \"^-A \" | head -300; fi; ",
    "echo \"@@nft\"; ",
    "if command -v nft >/dev/null 2>&1; then nft list ruleset 2>/dev/null | grep -E \"^table |(accept|drop|reject)\" | grep -v policy | head -400; fi; ",
    // Пересылка пакетов, чужие мосты и адреса интерфейсов (туннель).
    "echo \"@@forward\"; ",
    "echo \"v4 $(sysctl -n net.ipv4.ip_forward 2>/dev/null)\"; ",
    "echo \"v6 $(sysctl -n net.ipv6.conf.all.forwarding 2>/dev/null)\"; ",
    "if command -v iptables >/dev/null 2>&1; then iptables -t nat -S 2>/dev/null | grep -E \"^-A \" | sed 's/^/nat /' | head -100; fi; ",
    "ip -o link show type bridge 2>/dev/null | awk '{print \"bridge \" $2}' | head -50; ",
    "echo \"@@addrs\"; ip -o addr 2>/dev/null | awk '{print $2, $4}' | head -100; ",
    "echo \"@@ufwipv6\"; grep -iE \"^IPV6=\" /etc/default/ufw 2>/dev/null | tail -n 3; ",
    "echo \"@@listen\"; ss -H -tulnp 2>/dev/null | head -400; ",
    "echo \"@@end\""
);

/// Проба целиком. `keys` — ключи sysctl из каталога.
pub fn script(keys: &[&str]) -> String {
    let mut s = String::from(HEAD);
    s.push_str("for k in ");
    s.push_str(&keys.join(" "));
    s.push_str("; do v=$(sysctl -n \"$k\" 2>/dev/null); echo \"$k=$v\"; done; echo \"@@end\"");
    s
}

/// Команда пробы: `script` под чистым окружением, как `audit::probes::wrap`, но
/// с `SSH_CONNECTION`. Без неё `env -i` убирал её у всех, и у root тоже: адрес
/// человека и порт входа не читались никогда. До sudo дело здесь не доходит:
/// переменную читает сам вошедший, а не root.
pub fn wrap(script: &str) -> String {
    format!(
        "/usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C \"HOME=$HOME\" \
         \"SSH_CONNECTION=$SSH_CONNECTION\" /bin/sh -c '{script}'"
    )
}

/// Права на сервере.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sudo {
    /// Вошли под root.
    Root,
    /// `sudo -n` работает.
    NoPassword,
    /// sudo есть, нужен пароль.
    NeedsPassword,
    /// ни root, ни sudo.
    None,
}

/// Действие правила ufw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UfwAction {
    Allow,
    Deny,
    Limit,
    Reject,
    Other,
}

/// Правило из `ufw show added`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UfwRule {
    /// Простое правило на порт: порт и протокол (`None` — оба).
    pub port: Option<(u16, Option<&'static str>)>,
    pub action: UfwAction,
    pub incoming: bool,
    /// Поставлено Darwaza (`comment 'darwaza'`).
    pub ours: bool,
}

/// Порт, слушающий наружу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
    pub port: u16,
    pub proto: &'static str,
    /// Имя процесса — только простые знаки.
    pub process: Option<String>,
    pub via_docker: bool,
}

/// Что прочитано для П2.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FirewallFacts {
    pub ufw_active: bool,
    /// Политика входящих `DROP` и исходящих `ACCEPT` по `/etc/default/ufw`; `None` — не прочитано.
    pub input_drop: Option<bool>,
    pub output_accept: Option<bool>,
    pub rules: Vec<UfwRule>,
    /// Среди правил ufw есть такие, по которым нельзя сказать, что станет с портом:
    /// профиль, диапазон, адрес, незнакомое действие, либо список обрезан.
    pub unparsed_rules: bool,
    /// Свои правила iptables или nftables, либо firewalld.
    pub other_firewall: bool,
    pub docker: bool,
    pub listening: Vec<Listen>,
    /// Сервер пересылает пакеты и не только ради Docker (чужой мост, чужой NAT, нет Docker).
    pub forwards_foreign: bool,
    /// Интерфейсы и их адреса (`(имя, адрес без маски)`).
    pub addrs: Vec<(String, String)>,
    /// В `/etc/default/ufw` стоит `IPV6=no`.
    pub ipv6_off: bool,
}

/// Имя процесса для показа: короткое, простые знаки.
fn plain_process(name: &str) -> Option<String> {
    (!name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
    .then(|| name.to_string())
}

/// Порт из `адрес:порт` или `[адрес]:порт`; наружу ли слушает (не loopback).
fn listen_port(local: &str) -> Option<u16> {
    let (addr, port) = local.rsplit_once(':')?;
    let addr = addr.trim_start_matches('[').trim_end_matches(']');
    // Только loopback (127.0.0.0/8, ::1) наружу не слушает.
    if addr.starts_with("127.") || addr == "::1" {
        return None;
    }
    // Адрес — только знаки адресов, иначе строка не наша.
    if !addr
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || matches!(b, b'.' | b':' | b'*' | b'%') || b.is_ascii_alphanumeric())
    {
        return None;
    }
    let n: u32 = port.parse().ok()?;
    (1..=65535).contains(&n).then_some(n as u16)
}

fn parse_listen(section: &[String]) -> Vec<Listen> {
    let mut out: Vec<Listen> = Vec::new();
    for line in section.iter().take(400) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let proto = match cols.first().copied() {
            Some("tcp") => "tcp",
            Some("udp") => "udp",
            _ => continue,
        };
        // `tcp LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=1,fd=3))`
        let Some(port) = cols.get(4).and_then(|c| listen_port(c)) else {
            continue;
        };
        let process = line
            .split_once("((\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .and_then(|(name, _)| plain_process(name));
        let via_docker = process.as_deref() == Some("docker-proxy");
        match out.iter_mut().find(|l| l.port == port && l.proto == proto) {
            Some(existing) => {
                if existing.process.is_none() {
                    existing.process = process;
                }
                existing.via_docker |= via_docker;
            }
            None => out.push(Listen {
                port,
                proto,
                process,
                via_docker,
            }),
        }
    }
    out.sort_by(|a, b| (a.port, a.proto).cmp(&(b.port, b.proto)));
    out
}

/// Столько строк `ufw show added` отдаёт проба (`head -300`).
const UFW_RULE_LINES: usize = 300;

fn parse_ufw_rules(section: &[String]) -> Vec<UfwRule> {
    let mut rules = Vec::new();
    for line in section.iter().take(UFW_RULE_LINES) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first() != Some(&"ufw") {
            continue;
        }
        let action = match words.get(1).copied() {
            Some("allow") => UfwAction::Allow,
            Some("deny") => UfwAction::Deny,
            Some("limit") => UfwAction::Limit,
            Some("reject") => UfwAction::Reject,
            _ => continue,
        };
        let mut at = 2;
        let mut incoming = true;
        match words.get(at).copied() {
            Some("in") => at += 1,
            Some("out") => {
                incoming = false;
                at += 1;
            }
            _ => {}
        }
        let port = words.get(at).and_then(|spec| {
            let (num, proto) = match spec.split_once('/') {
                Some((n, "tcp")) => (n, Some("tcp")),
                Some((n, "udp")) => (n, Some("udp")),
                Some(_) => return None,
                None => (*spec, None),
            };
            let n: u32 = num.parse().ok()?;
            (1..=65535)
                .contains(&n)
                .then_some((n as u16, proto))
        });
        // Правило с `from`, `to` и прочим — не простое: порт не называем.
        let simple = words.len() <= at + 1 || words.get(at + 1) == Some(&"comment");
        rules.push(UfwRule {
            port: if simple { port } else { None },
            action,
            incoming,
            ours: line.contains("comment 'darwaza'"),
        });
    }
    rules
}

/// Все ли правила поняты. Исходящие порт снаружи не открывают и не закрывают; строка
/// `ufw …`, не ставшая правилом (`ufw route …`), и полные 300 строк — «не все».
fn has_unparsed_rules(section: &[String], rules: &[UfwRule]) -> bool {
    let written = section
        .iter()
        .filter(|l| l.split_whitespace().next() == Some("ufw"))
        .count();
    section.len() >= UFW_RULE_LINES
        || written != rules.len()
        || rules.iter().any(|r| r.incoming && r.port.is_none())
}

/// Разобрать вывод `FIREWALL_SCRIPT`. `None` — вывод не тот.
pub fn parse_firewall(stdout: &str) -> Option<FirewallFacts> {
    let out = Output::parse(stdout).ok()?;
    let state = lines(&out, "ufwstate");
    let ufw_active = state.iter().any(|l| l.trim() == "Status: active");
    // «Выключен» — только при явном `Status: inactive`; нет ни того ни другого —
    // не прочитано (подготовка скажет `cannotCheck`), а не «можно включать».
    if !ufw_active && !state.iter().any(|l| l.trim() == "Status: inactive") {
        return None;
    }
    let defaults = lines(&out, "ufwdefaults");
    let policy = |key: &str| {
        defaults
            .iter()
            .find_map(|l| l.trim().strip_prefix(key))
            .map(|v| v.trim_matches('"').to_string())
    };
    // Чужие правила iptables: любые `-A`, кроме цепочек Docker и fail2ban.
    let custom_iptables = lines(&out, "otherfw").iter().any(|l| {
        let l = l.trim();
        l == "firewalld"
            || (l.starts_with("-A ")
                && !l.contains("DOCKER")
                && !l.contains("docker0")
                && !l.contains("f2b-")
                && !l.contains("ufw-")
                && !has_docker_bridge(l))
    });
    // nft судим отдельно от iptables: правила с вердиктом в inet и в ip/ip6-таблицах
    // не из filter/nat/mangle/raw/security (их ведёт iptables-nft и ufw) — чужие.
    let mut custom_nft = false;
    let mut table_foreign = false;
    // Таблицы ip/ip6 filter, nat… ведёт iptables-nft; но правила в них при пустом
    // `iptables -S` — чьи-то свои (написаны через nft), а не iptables-ных.
    let mut table_std = false;
    let mut std_rules = false;
    let iptables_has_rules = lines(&out, "otherfw").iter().any(|l| l.trim().starts_with("-A "));
    for l in lines(&out, "nft") {
        let l = l.trim();
        if let Some(rest) = l.strip_prefix("table ") {
            let mut w = rest.split_whitespace();
            let (family, name) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
            let ours = matches!(family, "ip" | "ip6")
                && matches!(name, "filter" | "nat" | "mangle" | "raw" | "security");
            // Docker и fail2ban (`f2b-…`) заводят свои таблицы: чужими они не считаются.
            let known = name.to_lowercase().contains("docker") || name.starts_with("f2b-");
            table_foreign = !ours && !known && matches!(family, "inet" | "ip" | "ip6");
            table_std = ours;
        } else if table_foreign {
            custom_nft = true;
        } else if table_std && !l.to_lowercase().contains("docker") {
            std_rules = true;
        }
    }
    if std_rules && !iptables_has_rules {
        custom_nft = true;
    }
    let forward = lines(&out, "forward");
    let on = |key: &str| {
        forward
            .iter()
            .any(|l| l.trim().strip_prefix(key).map(str::trim) == Some("1"))
    };
    let foreign_nat = forward
        .iter()
        .any(|l| l.trim().starts_with("nat ") && !is_docker_nat(l));
    let foreign_bridge = forward.iter().any(|l| {
        l.trim().strip_prefix("bridge ").is_some_and(|n| {
            let n = n.trim().trim_end_matches(':');
            !(n == "docker0" || is_docker_bridge(n))
        })
    });
    let docker = !lines(&out, "docker").is_empty();
    let forwards_foreign = (on("v4 ") || on("v6 ")) && (!docker || foreign_nat || foreign_bridge);
    let addrs: Vec<(String, String)> = lines(&out, "addrs")
        .iter()
        .take(100)
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, addr) = (w.next()?, w.next()?);
            let addr = addr.split('/').next()?;
            plain_process(name).map(|n| (n, addr.to_string()))
        })
        .collect();
    // IPv6 в ufw включён только при явном `IPV6=yes`: иначе правила v6 не действуют.
    // Последняя строка `IPV6=` решает; кавычки и регистр не важны.
    let ipv6_off = !lines(&out, "ufwipv6")
        .iter()
        .rev()
        .find(|l| l.trim().to_ascii_uppercase().starts_with("IPV6="))
        .is_some_and(|l| {
            l.trim()
                .split_once('=')
                .is_some_and(|(_, v)| v.trim().trim_matches('"').trim_matches('\'').eq_ignore_ascii_case("yes"))
        });
    let added = lines(&out, "ufwadded");
    let rules = parse_ufw_rules(added);
    Some(FirewallFacts {
        ufw_active,
        // Входящие закрыты по умолчанию: DROP или REJECT.
        input_drop: policy("DEFAULT_INPUT_POLICY=").map(|v| v == "DROP" || v == "REJECT"),
        output_accept: policy("DEFAULT_OUTPUT_POLICY=").map(|v| v == "ACCEPT"),
        unparsed_rules: has_unparsed_rules(added, &rules),
        rules,
        other_firewall: custom_iptables || custom_nft,
        docker,
        listening: parse_listen(lines(&out, "listen")),
        forwards_foreign,
        addrs,
        ipv6_off,
    })
}

/// Мост пользовательской сети Docker: `br-` и ровно двенадцать шестнадцатеричных
/// знаков. `br-lan`, `br-ex` и подобные — чужие мосты.
fn is_docker_bridge(name: &str) -> bool {
    name.strip_prefix("br-")
        .is_some_and(|h| h.len() == 12 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn has_docker_bridge(line: &str) -> bool {
    line.split_whitespace().any(is_docker_bridge)
}

/// Правило `iptables -t nat -S`, которое ведёт Docker: цепочка DOCKER, мост
/// docker0/br-…, либо «hairpin» опубликованного порта — MASQUERADE, где источник и
/// назначение один и тот же адрес /32 (`-s 172.17.0.2/32 -d 172.17.0.2/32`).
fn is_docker_nat(line: &str) -> bool {
    if line.contains("DOCKER") || line.contains("docker0") || has_docker_bridge(line) {
        return true;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let after = |key: &str| {
        words
            .iter()
            .position(|w| *w == key)
            .and_then(|i| words.get(i + 1))
            .copied()
    };
    match (after("-s"), after("-d")) {
        (Some(s), Some(d)) => {
            s == d && s.ends_with("/32") && words.contains(&"MASQUERADE")
        }
        _ => false,
    }
}

/// Факты этапа 2 (П3 и П2). Всё — булевы значения, числа и слова из закрытых наборов.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stage2Facts {
    /// Есть `apt-get` и `dpkg` (Debian и производные).
    pub apt: bool,
    /// Пакет `unattended-upgrades` установлен.
    pub pkg: bool,
    /// Действующее `APT::Periodic::Update-Package-Lists` (значение без кавычек).
    pub periodic_update: Option<String>,
    pub periodic_upgrade: Option<String>,
    /// `Unattended-Upgrade::Automatic-Reboot "true"` — сервер сам перезагружается.
    pub auto_reboot: bool,
    /// Состояние таймеров apt: `(имя, enabled|disabled|masked|static|other)`.
    pub apt_timers: Vec<(String, String)>,
    /// SHA-256 нашего файла apt; `None` — файла нет.
    pub our_apt_hash: Option<String>,
    pub our_apt_unreadable: bool,
    /// Есть `ufw`.
    pub ufw_installed: bool,
    /// П5: есть `fail2ban-client` / юнит fail2ban / sshguard (программа или юнит).
    pub f2b_cmd: bool,
    pub f2b_unit: bool,
    pub sshguard: bool,
    /// Служба fail2ban работает сейчас.
    pub f2b_active: bool,
    /// Метка «пакет fail2ban ставила мера» (файл на сервере: подделка метки
    /// ничего не открывает — меняется только наш файл jail).
    pub f2b_mark: bool,
    /// Есть `nft` и `iptables`: из них выбирается программа бана.
    pub nft: bool,
    pub iptables: bool,
    /// SHA-256 нашего файла jail; `None` — файла нет.
    pub our_f2b_hash: Option<String>,
    pub our_f2b_unreadable: bool,
    /// Адрес человека, как его видит сервер (1-е поле `SSH_CONNECTION`).
    pub client_addr: Option<String>,
    /// Порты SSH по `sshd -T` (все строки `port`).
    pub sshd_ports: Vec<u16>,
    /// Порт, на который вошла сама Darwaza (4-е поле `SSH_CONNECTION`).
    pub login_port: Option<u16>,
    /// Адрес сервера, на который вошла Darwaza (3-е поле `SSH_CONNECTION`).
    pub server_addr: Option<String>,
    /// Чтение для П2; `None` — не читали или не вышло.
    pub fw: Option<FirewallFacts>,
    /// Таймеры apt, которые включила Darwaza (из состояния на устройстве, не с
    /// сервера); «Снять меры» П3 выключает только их.
    pub timers_ours: Vec<&'static str>,
    /// Запись на устройстве: ufw включила Darwaza (из состояния, не с сервера);
    /// по ней «Снять меры» П2 разрешено одним `ufw disable`.
    pub ufw_ours: bool,
}

/// Что прочитано. Всё — числа, булевы значения и слова из закрытых наборов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub root: bool,
    pub sudo: Sudo,
    pub groups: Vec<String>,
    pub systemd: bool,
    /// Имя службы sshd: `ssh` или `sshd`.
    pub unit: Option<&'static str>,
    pub distro_id: String,
    pub now: i64,
    /// Действующие настройки sshd (`sshd -T`): ключ в нижнем регистре → значение.
    /// `None` — прочитать не вышло (нет прав, нет утилиты).
    pub sshd: Option<HashMap<String, String>>,
    /// Каталог `sshd_config.d` подключён директивой `Include`.
    pub include_dir: bool,
    /// SHA-256 нашего файла sshd; `None` — файла нет.
    pub our_ssh_hash: Option<String>,
    pub our_sysctl_hash: Option<String>,
    /// Строки нашего файла sshd: `(ключ, значение)`; только простые знаки.
    pub our_ssh_lines: Vec<(String, String)>,
    /// То же у файла sysctl.
    pub our_sysctl_lines: Vec<(String, String)>,
    /// Наш файл есть, но его не прочитать: прежние меры не сохранить.
    /// Раздельно по файлам: нечитаемый файл ядра не мешает П1, и наоборот.
    pub our_unreadable: bool,
    pub our_ssh_unreadable: bool,
    pub our_sysctl_unreadable: bool,
    /// Остался каталог или таймер прошлого отката.
    pub leftover: bool,
    /// Что именно осталось: каталог `/run/darwaza-protect`.
    pub leftover_dir: bool,
    /// Единица таймера есть в любом состоянии (в том числе упавшая).
    pub leftover_timer: bool,
    /// Таймер ещё взведён: он сработает сам, убирать нельзя.
    pub leftover_timer_active: bool,
    /// Возраст метки `/run/darwaza-protect.lock`, секунды.
    pub lock_age: Option<i64>,
    /// Значения sysctl; ключа нет — не прочитан.
    pub sysctl: HashMap<String, i64>,
    /// `(интерфейс, ключ, значение)` у каждого интерфейса.
    pub iface: Vec<(String, String, i64)>,
    /// Строки sysctl-файлов: `(путь, ключ, значение)`.
    pub sysctl_files: Vec<(String, String, i64)>,
    /// П3 и П2.
    pub s2: Stage2Facts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// Вывод не разобрался или не тот.
    Unreadable,
}

/// Путь, который можно показать: только знаки путей.
pub fn plain_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
}

fn hash_of(lines: &[String]) -> Option<String> {
    let first = lines.first()?;
    if first == "none" || first == "unreadable" {
        return None;
    }
    let word = first.split_whitespace().next()?;
    (word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit())).then(|| word.to_lowercase())
}

fn number(text: &str) -> Option<i64> {
    let t = text.trim();
    (!t.is_empty() && t.len() <= 12)
        .then(|| t.parse::<i64>().ok())
        .flatten()
}

fn lines<'a>(out: &'a Output, name: &str) -> &'a [String] {
    out.get(name).map_or(&[], |s| s.lines.as_slice())
}

/// Разобрать вывод `sshd -T` с последней строкой `rc=N`: ключ в нижнем регистре
/// → значение. `None` — прочитать не вышло или вывод не похож на настоящий.
pub fn parse_sshd_t(section: &[String]) -> Option<HashMap<String, String>> {
    if section.last().map(|l| l.trim()) != Some("rc=0") {
        return None;
    }
    let mut map = HashMap::new();
    for line in section.iter().take(2000) {
        if let Some((k, v)) = line.split_once(' ') {
            if k.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && k.len() < 64
            {
                // Повторяющиеся ключи (`authorizedkeysfile`) склеиваются; нам
                // нужны одиночные, берём первое значение.
                map.entry(k.to_string())
                    .or_insert_with(|| v.trim().chars().take(400).collect());
            }
        }
    }
    // Живой `sshd -T` всегда называет хотя бы эти ключи.
    (map.contains_key("port") && map.contains_key("permitrootlogin")).then_some(map)
}

/// Строки нашего файла: ключ и одно простое значение. Что не похоже — пропускается.
fn own_lines(section: &[String], separator: char) -> Vec<(String, String)> {
    let plain = |s: &str, extra: &[char]| {
        !s.is_empty()
            && s.len() <= 64
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    };
    section
        .iter()
        .take(100)
        .filter_map(|line| {
            let (k, v) = match separator {
                '=' => line.split_once('=')?,
                _ => line.split_once(' ')?,
            };
            let (k, v) = (k.trim(), v.trim());
            (plain(k, &['.', '_', '-']) && plain(v, &['-', ',', '.']))
                .then(|| (k.to_string(), v.to_string()))
        })
        .collect()
}

/// Значение apt из `Ключ "значение";` — только простые знаки.
fn apt_value(line: &str) -> Option<(String, String)> {
    let (key, rest) = line.trim().split_once(' ')?;
    let value = rest.trim().trim_end_matches(';').trim_matches('"');
    let plain = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.'))
    };
    (plain(key) && plain(value)).then(|| (key.to_string(), value.to_string()))
}

fn stage2(out: &Output) -> Stage2Facts {
    let apt_section: Vec<&str> = lines(out, "apt").iter().map(|l| l.trim()).collect();
    let mut f = Stage2Facts {
        apt: apt_section.contains(&"apt"),
        pkg: apt_section.contains(&"pkg"),
        our_apt_hash: hash_of(lines(out, "ourapt")),
        our_apt_unreadable: lines(out, "ourapt").first().map(|l| l.trim()) == Some("unreadable"),
        ..Stage2Facts::default()
    };
    f.ufw_installed = lines(out, "ufwbin").iter().any(|l| l.trim() == "ufw");
    let f2b: Vec<&str> = lines(out, "f2b").iter().map(|l| l.trim()).collect();
    f.f2b_cmd = f2b.contains(&"cmd");
    f.f2b_unit = f2b.contains(&"unit");
    f.sshguard = f2b.contains(&"sshguard");
    f.f2b_active = f2b.contains(&"active");
    f.f2b_mark = f2b.contains(&"mark");
    f.nft = f2b.contains(&"nft");
    f.iptables = f2b.contains(&"iptables");
    f.our_f2b_hash = hash_of(lines(out, "ourf2b"));
    f.our_f2b_unreadable = lines(out, "ourf2b").first().map(|l| l.trim()) == Some("unreadable");
    f.client_addr = lines(out, "sshconn")
        .first()
        .and_then(|l| l.split_whitespace().next())
        .filter(|a| a.parse::<std::net::IpAddr>().is_ok())
        .map(str::to_string);
    for line in lines(out, "sshd_t").iter().take(2000) {
        // `listenaddress 10.0.0.1:2222` / `[::1]:22`: порт после последнего двоеточия.
        let listen_port = line
            .strip_prefix("listenaddress ")
            .and_then(|v| v.trim().rsplit_once(':'))
            .and_then(|(_, p)| p.parse::<u16>().ok());
        if let Some(n) = listen_port.filter(|n| *n > 0) {
            if !f.sshd_ports.contains(&n) && f.sshd_ports.len() < 16 {
                f.sshd_ports.push(n);
            }
        }
        if let Some(n) = line.strip_prefix("port ").and_then(|v| v.trim().parse::<u16>().ok()) {
            if n > 0 && !f.sshd_ports.contains(&n) && f.sshd_ports.len() < 16 {
                f.sshd_ports.push(n);
            }
        }
    }
    f.server_addr = lines(out, "sshconn")
        .first()
        .and_then(|l| l.split_whitespace().nth(2))
        .filter(|a| a.parse::<std::net::IpAddr>().is_ok())
        .map(str::to_string);
    f.login_port = lines(out, "sshconn")
        .first()
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p > 0);
    for line in lines(out, "aptconf").iter().take(10) {
        let Some((key, value)) = apt_value(line) else {
            continue;
        };
        match key.as_str() {
            "APT::Periodic::Update-Package-Lists" => f.periodic_update = Some(value),
            "APT::Periodic::Unattended-Upgrade" => f.periodic_upgrade = Some(value),
            "Unattended-Upgrade::Automatic-Reboot" => f.auto_reboot = value == "true",
            _ => {}
        }
    }
    for line in lines(out, "aptunits").iter().take(4) {
        let mut words = line.split_whitespace();
        let (Some(name), state) = (words.next(), words.next().unwrap_or("")) else {
            continue;
        };
        if name == "apt-daily.timer" || name == "apt-daily-upgrade.timer" {
            let state = match state {
                "enabled" | "disabled" | "masked" | "static" => state,
                _ => "other",
            };
            f.apt_timers.push((name.to_string(), state.to_string()));
        }
    }
    f
}

/// Разобрать вывод пробы.
pub fn parse(stdout: &str, keys: &[&str]) -> Result<Facts, ProbeError> {
    let out = Output::parse(stdout).map_err(|_| ProbeError::Unreadable)?;
    // Без раздела конца и без `uid` вывод не наш.
    let root = match lines(&out, "uid").first().map(|l| l.trim()) {
        Some("0") => true,
        Some(other) if number(other).is_some() => false,
        _ => return Err(ProbeError::Unreadable),
    };
    let sudo = match lines(&out, "sudo").first().map(|l| l.trim()) {
        Some("root") => Sudo::Root,
        Some("nopasswd") => Sudo::NoPassword,
        Some("needpass") => Sudo::NeedsPassword,
        Some("nosudo") => Sudo::None,
        // `timeout` и всё остальное: что sudo ответил, неизвестно.
        _ => return Err(ProbeError::Unreadable),
    };
    if root != (sudo == Sudo::Root) {
        return Err(ProbeError::Unreadable);
    }
    let groups: Vec<String> = lines(&out, "groups")
        .iter()
        .flat_map(|l| l.split_whitespace())
        .filter(|g| crate::audit::text::is_plain_name(g))
        .take(200)
        .map(str::to_string)
        .collect();
    let unit = {
        let found: Vec<&str> = lines(&out, "units").iter().map(|l| l.trim()).collect();
        if found.contains(&"ssh") {
            Some("ssh")
        } else if found.contains(&"sshd") {
            Some("sshd")
        } else {
            None
        }
    };
    let distro_id = lines(&out, "osrel")
        .iter()
        .find_map(|l| l.strip_prefix("ID="))
        .map(|v| v.trim().trim_matches('"').to_lowercase())
        .filter(|v| crate::audit::text::is_plain_name(v))
        .unwrap_or_default();
    let now = lines(&out, "now")
        .first()
        .and_then(|l| number(l))
        .ok_or(ProbeError::Unreadable)?;

    // sshd -T: строки `ключ значение`; последняя строка `rc=N`, ноль — прочитано.
    let sshd = parse_sshd_t(lines(&out, "sshd_t"));
    let include_dir = lines(&out, "include")
        .iter()
        .any(|l| l.contains("sshd_config.d"));

    let leftover = !lines(&out, "leftover").is_empty();
    let has = |word: &str| lines(&out, "leftover").iter().any(|l| l.trim() == word);
    let (leftover_dir, leftover_timer, leftover_timer_active) =
        (has("dir"), has("timer"), has("timeractive"));
    let lock_age = lines(&out, "lock")
        .first()
        .and_then(|l| number(l))
        .map(|at| (now - at).max(0));

    let mut iface = Vec::new();
    for line in lines(&out, "iface").iter().take(2000) {
        // `/proc/sys/net/ipv4/conf/<имя>/<ключ>:<цифра>`
        let Some(rest) = line.strip_prefix("/proc/sys/net/ipv4/conf/") else {
            continue;
        };
        let Some((path, value)) = rest.rsplit_once(':') else {
            continue;
        };
        let Some((name, key)) = path.split_once('/') else {
            continue;
        };
        let (Some(v), true) = (
            number(value),
            matches!(key, "accept_redirects" | "send_redirects"),
        ) else {
            continue;
        };
        if name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            iface.push((name.to_string(), key.to_string(), v));
        }
    }

    let mut sysctl = HashMap::new();
    for line in lines(&out, "sysctl") {
        if let Some((k, v)) = line.split_once('=') {
            if let (Some(key), Some(value)) = (keys.iter().find(|x| **x == k), number(v)) {
                sysctl.insert((*key).to_string(), value);
            }
        }
    }

    let mut sysctl_files = Vec::new();
    for line in lines(&out, "sysctlfiles").iter().take(3000) {
        // `путь:ключ = значение` (или `ключ=значение`).
        let Some((path, rest)) = line.split_once(':') else {
            continue;
        };
        if !plain_path(path) {
            continue;
        }
        let Some((k, v)) = rest.split_once('=') else {
            continue;
        };
        let key = k.trim().replace('/', ".");
        let Some(known) = keys.iter().find(|x| **x == key) else {
            continue;
        };
        if let Some(value) = number(v) {
            sysctl_files.push((path.to_string(), (*known).to_string(), value));
        }
    }

    Ok(Facts {
        root,
        sudo,
        groups,
        systemd: !lines(&out, "systemd").is_empty(),
        unit,
        distro_id,
        now,
        sshd,
        include_dir,
        our_ssh_hash: hash_of(lines(&out, "ourssh")),
        our_sysctl_hash: hash_of(lines(&out, "oursysctl")),
        our_ssh_lines: own_lines(lines(&out, "oursshlines"), ' '),
        our_sysctl_lines: own_lines(lines(&out, "oursysctllines"), '='),
        our_unreadable: lines(&out, "ourssh").first().map(|l| l.trim()) == Some("unreadable")
            || lines(&out, "oursysctl").first().map(|l| l.trim()) == Some("unreadable"),
        our_ssh_unreadable: lines(&out, "ourssh").first().map(|l| l.trim()) == Some("unreadable"),
        our_sysctl_unreadable: lines(&out, "oursysctl").first().map(|l| l.trim())
            == Some("unreadable"),
        leftover,
        leftover_dir,
        leftover_timer,
        leftover_timer_active,
        lock_age,
        sysctl,
        iface,
        sysctl_files,
        s2: stage2(&out),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: &[&str] = &["kernel.kptr_restrict", "net.ipv4.conf.all.accept_redirects"];

    fn sample(sudo: &str, uid: &str) -> String {
        format!(
            "motd\nDZAUDIT1\n@@uid\n{uid}\n@@groups\nalice sudo docker\n@@sudo\n{sudo}\n@@systemd\nyes\n\
             @@units\nssh\n@@osrel\nID=ubuntu\nID_LIKE=debian\n@@now\n1000\n\
             @@sshd_t\nport 22\npermitrootlogin without-password\npasswordauthentication yes\nrc=0\n\
             @@include\n/etc/ssh/sshd_config:Include /etc/ssh/sshd_config.d/*.conf\n\
             @@ourssh\nnone\n@@oursysctl\n{h}  /etc/sysctl.d/90-darwaza-harden.conf\n\
             @@leftover\n@@lock\n880\n\
             @@iface\n/proc/sys/net/ipv4/conf/all/accept_redirects:1\n/proc/sys/net/ipv4/conf/eth0/send_redirects:1\n\
             @@sysctlfiles\n/etc/sysctl.conf:kernel.kptr_restrict = 0\n/etc/sysctl.d/10-x.conf:net/ipv4/conf/all/accept_redirects=1\n\
             @@sysctl\nkernel.kptr_restrict=1\nnet.ipv4.conf.all.accept_redirects=1\n@@end\n",
            h = "a".repeat(64)
        )
    }

    #[test]
    fn a_normal_output_is_read() {
        let f = parse(&sample("nopasswd", "1000"), KEYS).unwrap();
        assert!(!f.root);
        assert_eq!(f.sudo, Sudo::NoPassword);
        assert_eq!(f.unit, Some("ssh"));
        assert!(f.systemd && f.include_dir && !f.leftover);
        assert_eq!(f.distro_id, "ubuntu");
        assert_eq!(f.lock_age, Some(120));
        assert_eq!(f.sysctl["kernel.kptr_restrict"], 1);
        assert_eq!(f.iface.len(), 2);
        assert_eq!(
            f.sshd.as_ref().unwrap()["permitrootlogin"],
            "without-password"
        );
        assert_eq!(f.our_ssh_hash, None);
        assert_eq!(f.our_sysctl_hash, Some("a".repeat(64)));
        assert_eq!(f.sysctl_files.len(), 2);
        assert_eq!(f.groups, ["alice", "sudo", "docker"]);
    }

    #[test]
    fn garbage_is_not_prepared() {
        for bad in [
            "",
            "hello",
            "DZAUDIT1\n@@end\n",
            "DZAUDIT1\n@@uid\nroot\n@@end\n",
            "DZAUDIT1\n@@uid\n0\n@@sudo\nnopasswd\n@@now\n1\n@@end\n",
            "DZAUDIT1\n@@uid\n0\n@@sudo\nroot\n@@end\n",
        ] {
            assert_eq!(parse(bad, KEYS), Err(ProbeError::Unreadable), "{bad:?}");
        }
        // Вывод без раздела конца оборван.
        let cut = sample("nopasswd", "1000").replace("@@end\n", "");
        assert!(parse(&cut, KEYS).is_err());
    }

    #[test]
    fn sudo_that_timed_out_or_said_something_unknown_is_not_prepared() {
        for word in ["timeout", "maybe", ""] {
            assert!(parse(&sample(word, "1000"), KEYS).is_err(), "{word:?}");
        }
        assert_eq!(
            parse(&sample("needpass", "1000"), KEYS).unwrap().sudo,
            Sudo::NeedsPassword
        );
    }

    #[test]
    fn the_probe_asks_sudo_without_a_cache_and_names_a_password_only_by_its_answer() {
        let s = script(KEYS);
        assert!(s.contains("sudo -k -n true"));
        assert!(s.contains("*\"a password is required\"*) echo needpass"));
        // Любой другой отказ — не «нужен пароль».
        assert!(s.contains("*) echo nosudo"));
        assert!(s.contains("echo timeout"));
        // Каталоги те же, что у шагов: `sshd` лежит в /usr/sbin.
        assert!(s.contains("PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH;"));
    }

    #[test]
    fn our_own_file_lines_are_read_for_the_next_run() {
        let text = sample("root", "0").replace(
            "@@end\n",
            "@@oursshlines\nPermitRootLogin no\nX11Forwarding no\nBanner /etc/issue.net\nweird line here\n\
             @@oursysctllines\nkernel.kptr_restrict = 1\nnet.ipv4.tcp_syncookies=1\n@@end\n",
        );
        let f = parse(&text, KEYS).unwrap();
        assert!(f
            .our_ssh_lines
            .contains(&("PermitRootLogin".into(), "no".into())));
        assert!(f
            .our_ssh_lines
            .contains(&("X11Forwarding".into(), "no".into())));
        assert!(!f.our_ssh_lines.iter().any(|(k, _)| k == "weird"));
        assert!(f
            .our_sysctl_lines
            .contains(&("kernel.kptr_restrict".into(), "1".into())));
        assert!(f
            .our_sysctl_lines
            .contains(&("net.ipv4.tcp_syncookies".into(), "1".into())));
        assert!(!f.our_unreadable);
        let bad = text.replace("@@ourssh\nnone", "@@ourssh\nunreadable");
        assert!(parse(&bad, KEYS).unwrap().our_unreadable);
    }

    #[test]
    fn root_and_the_sudo_word_must_agree() {
        assert!(parse(&sample("root", "0"), KEYS).is_ok());
        assert!(parse(&sample("root", "1000"), KEYS).is_err());
        assert!(parse(&sample("nopasswd", "0"), KEYS).is_err());
    }

    #[test]
    fn server_text_does_not_get_through() {
        let evil = sample("nopasswd", "1000")
            .replace("ID=ubuntu", "ID=ubuntu; reboot")
            .replace(
                "/proc/sys/net/ipv4/conf/eth0/send_redirects:1",
                "/proc/sys/net/ipv4/conf/eth0 ; rm -rf //send_redirects:1",
            )
            .replace("alice sudo docker", "alice $(id) docker");
        let f = parse(&evil, KEYS).unwrap();
        assert_eq!(f.distro_id, "", "слово не из набора знаков");
        assert_eq!(f.iface.len(), 1, "странное имя интерфейса отброшено");
        assert_eq!(f.groups, ["alice", "docker"]);
    }

    #[test]
    fn sshd_without_its_usual_keys_is_unread() {
        let bad = sample("nopasswd", "1000").replace("permitrootlogin without-password\n", "");
        assert_eq!(parse(&bad, KEYS).unwrap().sshd, None);
        let failed = sample("nopasswd", "1000").replace("rc=0", "rc=1");
        assert_eq!(parse(&failed, KEYS).unwrap().sshd, None);
    }

    #[test]
    fn the_probe_is_constant_text_without_forbidden_characters() {
        let s = script(KEYS);
        assert!(s.starts_with("echo DZAUDIT1;"));
        assert!(s.ends_with("@@end\""));
        for bad in ['\'', '!', '\\', '`'] {
            assert!(!s.contains(bad), "{bad}");
        }
        assert!(!s.contains("curl") && !s.contains("wget") && !s.contains(">/etc"));
        // Единственное, что подставляется, — ключи каталога.
        assert!(s.contains("for k in kernel.kptr_restrict net.ipv4.conf.all.accept_redirects;"));
        // sudo только проверкой и для `sshd -T`, без паролей и записи.
        assert!(s.contains("sudo -k -n true"));
        // Любое `sudo` — метка раздела, проверка наличия, `-k -n true` или `-n sshd -T`.
        let rest = s
            .replace("@@sudo", "")
            .replace("nosudo", "")
            .replace("command -v sudo", "")
            .replace("sudo -k -n true", "")
            .replace("sudo -n sshd -T", "");
        assert!(!rest.contains("sudo"), "sudo не из списка: {rest}");
    }

    #[test]
    fn the_apt_facts_are_read_as_words_and_numbers() {
        let text = sample("nopasswd", "1000").replace(
            "@@sysctl\n",
            "@@apt\napt\npkg\n@@aptconf\nAPT::Periodic::Update-Package-Lists \"1\";\n\
             APT::Periodic::Unattended-Upgrade \"0\";\nUnattended-Upgrade::Automatic-Reboot \"true\";\n\
             @@aptunits\napt-daily.timer enabled\napt-daily-upgrade.timer masked\nevil.timer enabled\n\
             @@ourapt\nunreadable\n@@sysctl\n",
        );
        let f = parse(&text, KEYS).unwrap();
        assert!(f.s2.apt && f.s2.pkg && f.s2.auto_reboot && f.s2.our_apt_unreadable);
        assert_eq!(f.s2.periodic_update.as_deref(), Some("1"));
        assert_eq!(f.s2.periodic_upgrade.as_deref(), Some("0"));
        assert_eq!(
            f.s2.apt_timers,
            [
                ("apt-daily.timer".to_string(), "enabled".to_string()),
                ("apt-daily-upgrade.timer".to_string(), "masked".to_string())
            ],
            "чужие единицы не берутся"
        );
        // Без разделов — всё пусто, мусор не мешает.
        let mut plain = parse(&sample("nopasswd", "1000"), KEYS).unwrap();
        // Порты SSH берутся из `sshd -T` образца — это не раздел apt.
        plain.s2.sshd_ports.clear();
        assert_eq!(plain.s2, Stage2Facts::default());
    }

    #[test]
    fn the_firewall_reading_gives_ports_rules_and_marks_without_trusting_names() {
        let text = "DZAUDIT1\n@@ufwstate\nStatus: inactive\n@@ufwadded\n\
            ufw allow 22/tcp comment 'darwaza'\nufw allow 443\nufw deny out 25\n\
            ufw allow from 10.0.0.0/8 to any port 22 proto tcp\nufw allow OpenSSH\n\
            @@ufwdefaults\nDEFAULT_INPUT_POLICY=\"DROP\"\nDEFAULT_OUTPUT_POLICY=\"ACCEPT\"\n\
            @@docker\ndocker\n@@otherfw\n-A DOCKER -j RETURN\n@@nft\n\
            @@listen\ntcp LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=1,fd=3))\n\
            tcp LISTEN 0 4096 [::]:22 [::]:* users:((\"sshd\",pid=1,fd=4))\n\
            tcp LISTEN 0 4096 127.0.0.1:5432 0.0.0.0:*\n\
            tcp LISTEN 0 4096 0.0.0.0:8080 0.0.0.0:* users:((\"docker-proxy\",pid=9,fd=4))\n\
            udp UNCONN 0 0 0.0.0.0:68 0.0.0.0:* users:((\"bad name;rm\",pid=2,fd=6))\n@@end\n";
        let f = parse_firewall(text).expect("читается");
        assert!(!f.ufw_active && f.docker && !f.other_firewall);
        assert_eq!((f.input_drop, f.output_accept), (Some(true), Some(true)));
        assert_eq!(f.rules.len(), 5);
        assert!(f.rules[0].ours && f.rules[0].port == Some((22, Some("tcp"))));
        assert_eq!(f.rules[1].port, Some((443, None)));
        assert!(!f.rules[2].incoming);
        assert_eq!(f.rules[3].port, None, "правило с from — не простое");
        assert_eq!(f.rules[4].port, None);
        // Понятны не все: правило с адресом и профиль.
        assert!(f.unparsed_rules);
        let with = |rules: &str| {
            let all = format!("DZAUDIT1\n@@ufwstate\nStatus: inactive\n@@ufwadded\n{rules}@@end\n");
            parse_firewall(&all).unwrap().unparsed_rules
        };
        assert!(!with(""));
        assert!(!with("Added user rules (see 'ufw status' for running firewall):\n(None)\n"));
        assert!(!with("ufw allow 22/tcp comment 'darwaza'\nufw deny 25\nufw deny out to 10.0.0.1\n"));
        for rule in [
            "ufw allow OpenSSH",
            "ufw allow 6000:6010/tcp",
            "ufw allow 80,443/tcp",
            "ufw deny from 10.0.0.1",
            "ufw allow in on eth0 to any port 80",
            "ufw route allow in on eth0 out on eth1",
        ] {
            assert!(with(&format!("ufw allow 22/tcp\n{rule}\n")), "{rule}");
        }
        assert!(with(&"ufw allow 22/tcp\n".repeat(300)), "список обрезан");
        let ports: Vec<(u16, &str)> = f.listening.iter().map(|l| (l.port, l.proto)).collect();
        assert_eq!(ports, [(22, "tcp"), (68, "udp"), (8080, "tcp")], "loopback и повтор v6 не в счёт");
        assert_eq!(f.listening[0].process.as_deref(), Some("sshd"));
        assert!(f.listening[2].via_docker);
        assert_eq!(f.listening[1].process, None, "имя со странными знаками не берётся");
        // Чужие правила iptables (не Docker) и firewalld — «другой файрвол».
        let other = text.replace("-A DOCKER -j RETURN", "-A INPUT -p tcp --dport 22 -j ACCEPT");
        assert!(parse_firewall(&other).unwrap().other_firewall);
        let fwd = text.replace("-A DOCKER -j RETURN", "firewalld");
        assert!(parse_firewall(&fwd).unwrap().other_firewall);
        assert!(parse_firewall("мусор").is_none());
    }

    #[test]
    fn the_ssh_ports_come_from_sshd_and_from_the_login() {
        let text = sample("nopasswd", "1000").replace(
            "@@sysctl\n",
            "@@sshconn\n10.0.0.2 51234 10.0.0.1 2222\n@@ufwbin\nufw\n@@sysctl\n",
        )
        .replace("port 22\n", "port 22\nport 2200\n");
        let f = parse(&text, KEYS).unwrap();
        assert_eq!(f.s2.sshd_ports, [22, 2200]);
        assert_eq!(f.s2.login_port, Some(2222));
        assert!(f.s2.ufw_installed);
        let all = crate::protect::plan::ssh_ports(&f);
        assert_eq!(all, [22, 2200, 2222]);
    }

    #[test]
    fn nft_forwarding_and_tunnel_facts_are_read_separately() {
        let base = |extra: &str| {
            format!("DZAUDIT1\n@@ufwstate\nStatus: inactive\n{extra}@@end\n")
        };
        // iptables-nft сам кладёт правила в ip filter: чужими они не считаются.
        let ours = parse_firewall(&base("@@otherfw\n-A ufw-before-input -j ACCEPT\n@@nft\ntable ip filter {\ntcp dport 22 accept\n")).unwrap();
        assert!(!ours.other_firewall);
        let foreign = parse_firewall(&base("@@nft\ntable inet mine {\ntcp dport 22 accept\n")).unwrap();
        assert!(foreign.other_firewall);
        let docker_only = parse_firewall(&base(
            "@@docker\ndocker\n@@forward\nv4 1\nv6 0\nnat -A POSTROUTING -s 172.17.0.0/16 ! -o docker0 -j MASQUERADE\nbridge docker0:\n",
        ))
        .unwrap();
        assert!(!docker_only.forwards_foreign);
        let router = parse_firewall(&base("@@forward\nv4 1\nv6 0\n")).unwrap();
        assert!(router.forwards_foreign, "пересылка без Docker");
        let virbr = parse_firewall(&base("@@docker\ndocker\n@@forward\nv4 1\nv6 0\nbridge virbr0:\n")).unwrap();
        assert!(virbr.forwards_foreign, "чужой мост");
        let t = parse_firewall(&base("@@addrs\nwg0 10.8.0.1/24\neth0 192.0.2.5/24\n@@ufwipv6\nIPV6=no\n")).unwrap();
        assert_eq!(t.addrs[0], ("wg0".to_string(), "10.8.0.1".to_string()));
        assert!(t.ipv6_off);
        // Без явного Status — не прочитано.
        assert!(parse_firewall("DZAUDIT1\n@@ufwstate\n@@end\n").is_none());
    }

    #[test]
    fn docker_nat_and_f2b_tables_are_not_foreign() {
        // Настоящий вывод `iptables -t nat -S` с опубликованным портом 8080.
        let nat = "nat -A PREROUTING -m addrtype --dst-type LOCAL -j DOCKER\n\
            nat -A POSTROUTING -s 172.17.0.0/16 ! -o docker0 -j MASQUERADE\n\
            nat -A POSTROUTING -s 172.17.0.2/32 -d 172.17.0.2/32 -p tcp -m tcp --dport 80 -j MASQUERADE\n\
            nat -A DOCKER ! -i docker0 -p tcp -m tcp --dport 8080 -j DNAT --to-destination 172.17.0.2:80\n";
        let text = format!(
            "DZAUDIT1\n@@ufwstate\nStatus: inactive\n@@docker\ndocker\n@@forward\nv4 1\nv6 0\n{nat}bridge docker0:\n@@end\n"
        );
        let f = parse_firewall(&text).unwrap();
        assert!(!f.forwards_foreign, "правила Docker не чужие");
        // Чужой MASQUERADE (разные адреса) остаётся чужим.
        let other = text.replace("-s 172.17.0.2/32 -d 172.17.0.2/32", "-s 10.1.0.0/24 -d 10.2.0.0/24");
        assert!(parse_firewall(&other).unwrap().forwards_foreign);
        // Таблицы fail2ban.
        let f2b = parse_firewall(
            "DZAUDIT1\n@@ufwstate\nStatus: inactive\n@@nft\ntable ip f2b-table {\ntcp dport 22 drop\n@@end\n",
        )
        .unwrap();
        assert!(!f2b.other_firewall);
        // Своя ip filter с правилами при пустом iptables — чужая.
        let own = parse_firewall(
            "DZAUDIT1\n@@ufwstate\nStatus: inactive\n@@nft\ntable ip filter {\ntcp dport 22 accept\n@@end\n",
        )
        .unwrap();
        assert!(own.other_firewall);
        // IPv6 включён только при явном IPV6=yes.
        let v6 = |extra: &str| {
            parse_firewall(&format!("DZAUDIT1\n@@ufwstate\nStatus: inactive\n{extra}@@end\n")).unwrap()
        };
        assert!(v6("").ipv6_off);
        assert!(!v6("@@ufwipv6\nIPV6=yes\n").ipv6_off);
    }

    #[test]
    fn only_docker_bridges_with_twelve_hex_digits_are_docker() {
        assert!(is_docker_bridge("br-0123456789ab"));
        assert!(!is_docker_bridge("br-lan"));
        assert!(!is_docker_bridge("br-ex"));
        assert!(!is_docker_bridge("br-0123456789abc"));
        let ipv6 = |extra: &str| {
            parse_firewall(&format!("DZAUDIT1\n@@ufwstate\nStatus: inactive\n{extra}@@end\n"))
                .unwrap()
                .ipv6_off
        };
        assert!(!ipv6("@@ufwipv6\nipv6=\"Yes\"\n"));
        // Решает последняя строка.
        assert!(ipv6("@@ufwipv6\nIPV6=yes\nIPV6=no\n"));
    }

    /// Проба целиком, от переменной окружения до фактов: настоящая оболочка, та
    /// же обёртка. Вход root, sudo без пароля и sudo с паролем.
    #[cfg(unix)]
    #[test]
    fn the_login_address_reaches_the_facts_for_root_and_for_sudo() {
        const READ: &str = "echo \"@@sshconn\"; echo \"$SSH_CONNECTION\"; ";
        let whole = script(KEYS);
        assert_eq!(whole.matches("SSH_CONNECTION").count(), 1);
        assert!(whole.contains(READ), "читает сама проба, не команда под sudo");

        let section = |connection: &str| {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(wrap(READ))
                .env("SSH_CONNECTION", connection)
                .output()
                .expect("оболочка");
            assert!(out.status.success());
            String::from_utf8(out.stdout).expect("текст")
        };
        for (sudo, uid) in [("root", "0"), ("nopasswd", "1000"), ("needpass", "1000")] {
            let text = sample(sudo, uid).replace(
                "@@sysctl\n",
                &format!("{}@@sysctl\n", section("203.0.113.7 5000 10.0.0.1 2222")),
            );
            let f = parse(&text, KEYS).unwrap();
            assert_eq!(f.s2.client_addr.as_deref(), Some("203.0.113.7"), "{sudo}");
            assert_eq!(f.s2.server_addr.as_deref(), Some("10.0.0.1"), "{sudo}");
            assert_eq!(f.s2.login_port, Some(2222), "{sudo}");
        }
        assert_eq!(section(""), "@@sshconn\n\n");
    }

    #[test]
    fn the_bruteforce_facts_are_words_and_the_address_must_be_an_ip() {
        let text = sample("nopasswd", "1000").replace(
            "@@sysctl\n",
            "@@sshconn\n203.0.113.7 5000 10.0.0.1 22\n@@f2b\ncmd\nunit\nmark\nactive\nnft\nevil\n\
             @@ourf2b\nunreadable\n@@sysctl\n",
        );
        let f = parse(&text, KEYS).unwrap();
        assert!(f.s2.f2b_cmd && f.s2.f2b_unit && f.s2.f2b_mark && f.s2.f2b_active && f.s2.nft);
        assert!(!f.s2.sshguard && !f.s2.iptables);
        assert!(f.s2.our_f2b_unreadable && f.s2.our_f2b_hash.is_none());
        assert_eq!(f.s2.client_addr.as_deref(), Some("203.0.113.7"));
        let bad = sample("nopasswd", "1000")
            .replace("@@sysctl\n", "@@sshconn\n1.2.3.4;reboot 5 6 22\n@@sysctl\n");
        assert_eq!(parse(&bad, KEYS).unwrap().s2.client_addr, None);
    }
}
