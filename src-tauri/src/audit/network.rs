//! E. Сеть и файрвол.
//!
//! Без root видно «слушает на всех адресах», а не «доступно из интернета» —
//! так и пишем (`listenOnly`). «Все адреса» в `ss` — `0.0.0.0`, `[::]`, `*`.
//! Имя службы по номеру порта — догадка (`guessedByPort`): без root `ss`
//! чужой процесс не назовёт. Порты Docker без userland-proxy в `ss` не видны.

use super::facts::Collected;
use super::{ssh_checks, CheckRow, Level, Reason};

const DB_PORTS: [u16; 7] = [5432, 3306, 6379, 27017, 9200, 11211, 5984];
const DOCKER_PORTS: [u16; 2] = [2375, 2376];
const MAX_LISTEN: usize = 2000;

const FIX_GUARD_APT: &str = "sudo apt-get install fail2ban";
const FIX_GUARD_DNF: &str = "sudo dnf install fail2ban";

/// Кому доступен адрес, на котором слушает порт.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 127.0.0.0/8 и ::1 — снаружи не виден.
    Loopback,
    /// Частная сеть и link-local: виден соседям по сети, не интернету.
    Private,
    /// Все адреса или конкретный публичный адрес (и всё, что не удалось
    /// разобрать): считается доступным.
    Open,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listen {
    pub tcp: bool,
    pub addr: String,
    pub scope: Scope,
    pub port: u16,
}

fn scope_of(addr: &str) -> Scope {
    let bare = addr
        .split('%')
        .next()
        .unwrap_or(addr)
        .trim_start_matches('[')
        .trim_end_matches(']');
    if bare == "::1" || bare.starts_with("127.") {
        return Scope::Loopback;
    }
    if let Ok(v4) = bare.parse::<std::net::Ipv4Addr>() {
        if v4.is_unspecified() {
            return Scope::Open;
        }
        return if v4.is_private() || v4.is_link_local() {
            Scope::Private
        } else {
            Scope::Open
        };
    }
    if let Ok(v6) = bare.parse::<std::net::Ipv6Addr>() {
        let first = v6.segments()[0];
        // fc00::/7 — уникальные локальные, fe80::/10 — link-local.
        return if (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 {
            Scope::Private
        } else {
            Scope::Open
        };
    }
    // `*`, `::`, непонятное: не «пройдено».
    Scope::Open
}

/// Строки `ss -tuln`: `Netid State Recv-Q Send-Q Local:Port Peer:Port`.
pub fn parse_ss(lines: &[String]) -> Vec<Listen> {
    let mut found = Vec::new();
    for line in lines.iter().take(MAX_LISTEN) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 || fields[0] == "Netid" {
            continue;
        }
        let tcp = fields[0] == "tcp";
        if tcp && fields[1] != "LISTEN" {
            continue;
        }
        let local = fields[4];
        let Some((addr, port)) = local.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        found.push(Listen {
            tcp,
            addr: addr.to_string(),
            scope: scope_of(addr),
            port,
        });
    }
    found
}

/// TCP-порты, слушающие не только на loopback.
fn open_ports(listen: &[Listen]) -> Vec<u16> {
    let mut ports: Vec<u16> = listen
        .iter()
        .filter(|l| l.tcp && l.scope != Scope::Loopback)
        .map(|l| l.port)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Порты из `TLS_PORTS`, которые слушают (для пробы сертификатов).
pub fn tls_ports(collected: &Collected) -> Vec<u16> {
    let Some(Ok(out)) = &collected.network else {
        return Vec::new();
    };
    let Some(section) = out.get("ss") else {
        return Vec::new();
    };
    let listen = parse_ss(&section.lines);
    let mut ports: Vec<u16> = listen
        .iter()
        .filter(|l| l.tcp && super::probes::tls_port_allowed(l.port))
        .map(|l| l.port)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Порт слушает только на частных адресах (уровень находки ниже на ступень).
fn private_only(listen: &[Listen], port: u16) -> bool {
    let scopes: Vec<Scope> = listen
        .iter()
        .filter(|l| l.tcp && l.port == port && l.scope != Scope::Loopback)
        .map(|l| l.scope)
        .collect();
    !scopes.is_empty() && scopes.iter().all(|s| *s == Scope::Private)
}

fn lowered(level: Level) -> Level {
    match level {
        Level::Critical => Level::High,
        Level::High => Level::Medium,
        Level::Medium => Level::Low,
        other => other,
    }
}

/// Строка для цитаты: настоящий адрес из `ss`, а не «все адреса».
fn listen_line(listen: &[Listen], port: u16) -> String {
    let addr = listen
        .iter()
        .find(|l| l.tcp && l.port == port && l.scope != Scope::Loopback)
        .map_or("*", |l| l.addr.as_str());
    format!("tcp {addr}:{port}")
}

fn ports_text(ports: &[u16]) -> String {
    ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn marker(lines: &[String], key: &str) -> Option<String> {
    lines
        .iter()
        .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_string()))
}

/// Видна ли защита в правилах (под root). Одно правило DROP с условием
/// (порт, адрес, интерфейс) файрволом не считается: нужна политика INPUT
/// DROP/REJECT, правило без условий или `policy drop` в хуке input nftables.
pub fn rules_protect(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        let l = l.trim().to_ascii_lowercase();
        if l.starts_with("-p input drop") || l.starts_with("-p input reject") {
            return true;
        }
        if let Some(rest) = l.strip_prefix("-a input") {
            // Без условий: после цепочки сразу действие.
            let rest = rest.trim();
            return rest == "-j drop" || rest == "-j reject" || rest.starts_with("-j reject ");
        }
        l.contains("hook input") && l.contains("policy drop")
    })
}

pub fn rows(collected: &Collected) -> Vec<CheckRow> {
    const IDS: [&str; 5] = ["E1", "E2", "E3", "E5", "E6"];
    let out = match &collected.network {
        None => return Vec::new(),
        Some(Err(reason)) => {
            return IDS
                .into_iter()
                .map(|id| CheckRow::not_checked(id, *reason))
                .collect()
        }
        Some(Ok(out)) => out,
    };
    let root = out.is_root();
    let ss_lines = out.get("ss").map(|s| s.lines.clone()).unwrap_or_default();
    let have_ss = ss_lines.first().is_some_and(|l| l.trim() == "have");
    let listen = if have_ss {
        parse_ss(&ss_lines)
    } else {
        Vec::new()
    };
    let open = open_ports(&listen);

    let docker = out
        .get("docker")
        .map(|s| s.lines.clone())
        .unwrap_or_default();
    let docker_hidden = docker.first().is_some_and(|l| l.trim() == "have")
        && marker(&docker, "rc=").is_none_or_nonzero();

    let mut rows = Vec::new();

    // E1
    rows.push(if !have_ss {
        CheckRow::not_checked("E1", Reason::NoTool)
    } else {
        let hits: Vec<u16> = open
            .iter()
            .copied()
            .filter(|p| DB_PORTS.contains(p))
            .collect();
        let mut row = if hits.is_empty() {
            CheckRow::passed("E1")
        } else {
            let level = if hits.iter().all(|p| private_only(&listen, *p)) {
                lowered(Level::High)
            } else {
                Level::High
            };
            let mut row = CheckRow::finding("E1", level)
                .qual("listenOnly")
                .qual("guessedByPort")
                .text("ports", &ports_text(&hits));
            for port in &hits {
                row = row.quote(&listen_line(&listen, *port));
            }
            row
        };
        if docker_hidden {
            row = row.qual("dockerHidden");
        }
        row
    });

    // E2
    rows.push(if !have_ss {
        CheckRow::not_checked("E2", Reason::NoTool)
    } else {
        let hits: Vec<u16> = open
            .iter()
            .copied()
            .filter(|p| DOCKER_PORTS.contains(p))
            .collect();
        if hits.is_empty() {
            CheckRow::passed("E2")
        } else {
            // 2375 — root на сервере без пароля; 2376 идёт по TLS.
            let base = if hits.contains(&2375) {
                Level::Critical
            } else {
                Level::Medium
            };
            let level = if hits.iter().all(|p| private_only(&listen, *p)) {
                lowered(base)
            } else {
                base
            };
            let mut row = CheckRow::finding("E2", level)
                .qual("listenOnly")
                .text("ports", &ports_text(&hits));
            for port in &hits {
                row = row.quote(&listen_line(&listen, *port));
            }
            row
        }
    });

    // E3
    let ufw = out
        .get("ufw")
        .and_then(|s| marker(&s.lines, "ENABLED="))
        .map(|v| v.eq_ignore_ascii_case("yes"));
    // Политика входящих по умолчанию: включённый ufw с `ACCEPT` ничего не закрывает.
    // Не прочитана — прежнее решение по `ENABLED`.
    let ufw_incoming_closed = out
        .get("ufw")
        .and_then(|s| marker(&s.lines, "DEFAULT_INPUT_POLICY="))
        .map(|v| {
            let v = v.trim().trim_matches('"').to_ascii_uppercase();
            v == "DROP" || v == "REJECT"
        })
        .unwrap_or(true);
    let ufw_open_policy = ufw == Some(true) && !ufw_incoming_closed;
    let services = out
        .get("services")
        .map(|s| s.lines.clone())
        .unwrap_or_default();
    let firewalld = marker(&services, "firewalld ").is_some_and(|v| v == "active");
    let rules = out
        .get("rules")
        .map(|s| s.lines.clone())
        .unwrap_or_default();
    let exposed_old: Vec<u16> = open
        .iter()
        .copied()
        .filter(|p| *p == 23 || OLD_PORTS.contains(p) || (5900..=5909).contains(p))
        .collect();
    rows.push(
        if (ufw == Some(true) && ufw_incoming_closed) || firewalld || (root && rules_protect(&rules)) {
            CheckRow::passed("E3")
        } else if !root && !ufw_open_policy {
            // Правила nftables и iptables читает только root.
            CheckRow::not_checked("E3", Reason::NeedsPrivileges)
        } else {
            let has_exposed = open.iter().any(|p| DB_PORTS.contains(p)) || !exposed_old.is_empty();
            let level = if has_exposed {
                Level::High
            } else {
                Level::Medium
            };
            // ufw включён, но входящие разрешены: файрвол виден и ничего не закрывает,
            // оговорка про файрвол провайдера тут была бы неправдой.
            CheckRow::finding("E3", level).qual(if ufw_open_policy {
                "ufwAllowsIncoming"
            } else {
                "providerFirewall"
            })
        },
    );

    // E5
    let guard_active = ["fail2ban ", "sshguard ", "crowdsec "]
        .iter()
        .any(|k| marker(&services, k).is_some_and(|v| v == "active"));
    rows.push(if guard_active {
        CheckRow::passed("E5")
    } else {
        match ssh_checks::password_possible(collected) {
            Some(true) => {
                let row = CheckRow::finding("E5", Level::Medium);
                // Команда только для известного менеджера пакетов.
                match super::updates::uses_apt(collected) {
                    Some(true) => row.fix(FIX_GUARD_APT),
                    Some(false) => row.fix(FIX_GUARD_DNF),
                    None => row,
                }
            }
            // При выключенном пароле перебор безвреден: ставить ради галочки незачем.
            Some(false) => CheckRow::finding("E5", Level::Info),
            None => CheckRow::not_checked("E5", Reason::Incomplete),
        }
    });

    // E6
    rows.push(if !have_ss {
        CheckRow::not_checked("E6", Reason::NoTool)
    } else if exposed_old.is_empty() {
        CheckRow::passed("E6")
    } else {
        let base = if exposed_old.contains(&23) {
            Level::High
        } else {
            Level::Medium
        };
        let level = if exposed_old.iter().all(|p| private_only(&listen, *p)) {
            lowered(base)
        } else {
            base
        };
        let mut row = CheckRow::finding("E6", level)
            .qual("listenOnly")
            .qual("guessedByPort")
            .text("ports", &ports_text(&exposed_old));
        for port in &exposed_old {
            row = row.quote(&listen_line(&listen, *port));
        }
        row
    });
    rows
}

/// FTP, rpcbind, SMB.
const OLD_PORTS: [u16; 4] = [21, 111, 139, 445];

/// `rc=0` у `docker ps`: доступен ли он. Нет `rc` или не ноль — порты Docker не видны.
trait RcExt {
    fn is_none_or_nonzero(&self) -> bool;
}

impl RcExt for Option<String> {
    fn is_none_or_nonzero(&self) -> bool {
        match self {
            Some(v) => v != "0",
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::text::Output;
    use crate::audit::Status;

    fn collected(root: bool, body: &str) -> Collected {
        let uid = if root { 0 } else { 1000 };
        Collected {
            network: Some(Output::parse(&format!(
                "DZAUDIT1\n@@uid\n{uid}\n{body}@@end\n"
            ))),
            ..Collected::default()
        }
    }

    fn row(c: &Collected, id: &str) -> CheckRow {
        rows(c).into_iter().find(|r| r.id == id).unwrap()
    }

    const SS: &str = "@@ss\nhave\nNetid State Recv-Q Send-Q Local Address:Port Peer Address:Port\ntcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:*\ntcp LISTEN 0 128 *:6379 *:*\ntcp LISTEN 0 128 127.0.0.1:5432 0.0.0.0:*\ntcp LISTEN 0 128 [::]:2375 [::]:*\ntcp LISTEN 0 128 0.0.0.0:23 0.0.0.0:*\nudp UNCONN 0 0 0.0.0.0:111 0.0.0.0:*\n";

    #[test]
    fn open_databases_are_found_but_loopback_ones_are_not() {
        let c = collected(false, &format!("{SS}@@services\n"));
        let e1 = row(&c, "E1");
        assert_eq!(e1.severity, Some(Level::High));
        assert!(matches!(
            e1.params.get("ports"),
            Some(crate::audit::Param::Text(v)) if v == "6379"
        ));
        assert!(e1.qualifiers.contains(&"listenOnly"));
        assert!(e1.qualifiers.contains(&"guessedByPort"));
    }

    #[test]
    fn the_docker_api_without_tls_is_critical_and_telnet_is_high() {
        let c = collected(false, &format!("{SS}@@services\n"));
        assert_eq!(row(&c, "E2").severity, Some(Level::Critical));
        assert_eq!(row(&c, "E6").severity, Some(Level::High));
    }

    #[test]
    fn port_2376_alone_is_medium() {
        let ss = "@@ss\nhave\ntcp LISTEN 0 1 0.0.0.0:2376 0.0.0.0:*\n@@services\n";
        assert_eq!(
            row(&collected(false, ss), "E2").severity,
            Some(Level::Medium)
        );
    }

    #[test]
    fn without_root_the_firewall_is_not_judged_by_a_missing_service() {
        let c = collected(
            false,
            &format!("{SS}@@ufw\nENABLED=no\n@@services\nfirewalld inactive\n"),
        );
        let e3 = row(&c, "E3");
        assert_eq!(e3.status, Status::NotChecked);
        assert_eq!(e3.not_checked_reason, Some(Reason::NeedsPrivileges));
    }

    #[test]
    fn ufw_decides_by_the_config_not_by_the_unit() {
        let on = collected(false, "@@ss\nhave\n@@ufw\nENABLED=yes\n@@services\n");
        assert_eq!(row(&on, "E3").status, Status::Passed);
    }

    #[test]
    fn an_enabled_ufw_that_allows_incoming_by_default_is_not_a_firewall() {
        let open = collected(
            false,
            "@@ss\nhave\n@@ufw\nENABLED=yes\nDEFAULT_INPUT_POLICY=\"ACCEPT\"\n@@services\n",
        );
        assert_eq!(row(&open, "E3").status, Status::Finding);
        assert!(row(&open, "E3").qualifiers.contains(&"ufwAllowsIncoming"));
        assert!(!row(&open, "E3").qualifiers.contains(&"providerFirewall"));
        let closed = collected(
            false,
            "@@ss\nhave\n@@ufw\nENABLED=yes\nDEFAULT_INPUT_POLICY=\"DROP\"\n@@services\n",
        );
        assert_eq!(row(&closed, "E3").status, Status::Passed);
    }

    #[test]
    fn root_without_any_protection_sees_a_finding_with_the_provider_note() {
        let c = collected(
            true,
            "@@ss\nhave\n@@ufw\n@@services\nfirewalld inactive\n@@rules\n",
        );
        let e3 = row(&c, "E3");
        assert_eq!(e3.severity, Some(Level::Medium));
        assert!(e3.qualifiers.contains(&"providerFirewall"));

        let rules = collected(
            true,
            "@@ss\nhave\n@@ufw\n@@services\n@@rules\n-P INPUT DROP\n",
        );
        assert_eq!(row(&rules, "E3").status, Status::Passed);
    }

    #[test]
    fn a_server_without_ss_is_unchecked_not_clean() {
        let c = collected(false, "@@ss\n@@services\n");
        assert_eq!(row(&c, "E1").not_checked_reason, Some(Reason::NoTool));
    }

    #[test]
    fn hidden_docker_ports_are_said_aloud() {
        let c = collected(false, "@@ss\nhave\n@@services\n@@docker\nhave\nrc=1\n");
        assert!(row(&c, "E1").qualifiers.contains(&"dockerHidden"));
    }

    #[test]
    fn specific_addresses_are_not_passes_and_private_ones_are_lower() {
        let ss = "@@ss\nhave\ntcp LISTEN 0 1 203.0.113.5:6379 0.0.0.0:*\ntcp LISTEN 0 1 10.0.0.5:5432 0.0.0.0:*\ntcp LISTEN 0 1 127.0.0.1:3306 0.0.0.0:*\n@@services\n";
        let e1 = row(&collected(false, ss), "E1");
        assert_eq!(
            e1.severity,
            Some(Level::High),
            "публичный адрес — не «пройдено»"
        );
        let private = "@@ss\nhave\ntcp LISTEN 0 1 10.0.0.5:5432 0.0.0.0:*\n@@services\n";
        assert_eq!(
            row(&collected(false, private), "E1").severity,
            Some(Level::Medium)
        );
        let loopback = "@@ss\nhave\ntcp LISTEN 0 1 [::1]:5432 [::]:*\n@@services\n";
        assert_eq!(
            row(&collected(false, loopback), "E1").status,
            Status::Passed
        );
    }

    #[test]
    fn one_conditional_drop_rule_is_not_a_firewall() {
        let lines = |t: &str| t.lines().map(str::to_string).collect::<Vec<_>>();
        assert!(!rules_protect(&lines(
            "-P INPUT ACCEPT\n-A INPUT -p tcp --dport 23 -j DROP"
        )));
        assert!(rules_protect(&lines("-P INPUT DROP")));
        assert!(rules_protect(&lines("-P INPUT ACCEPT\n-A INPUT -j DROP")));
        assert!(rules_protect(&lines(
            "-P INPUT ACCEPT\n-A INPUT -j REJECT --reject-with icmp-port-unreachable"
        )));
    }

    #[test]
    fn garbage_in_ss_output_never_panics() {
        let lines: Vec<String> = [
            "",
            "tcp",
            "tcp LISTEN a b c",
            "tcp LISTEN 0 0 :::99999 x",
            "\u{0}",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let _ = parse_ss(&lines);
    }
}
