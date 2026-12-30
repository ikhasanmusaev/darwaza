//! Закрытый набор команд аудита.
//!
//! Каждая проба — постоянная строка; единственный параметр — номер порта
//! (`tls_probe`), и это число. Из вывода сервера в команды не попадает ничего
//! другого. Сторожевой тест внизу проверяет: нет `sudo`, нет записи в файл
//! кроме `/dev/null`, нет `!`, обратной косой и одинарных кавычек (csh и fish
//! читают их по-своему даже внутри кавычек), а первая программа каждой части
//! конвейера — из `AUDIT_PROGRAMS`. Этот список — не `READ_ONLY` агента.

use std::time::Duration;

/// Срок одной пробы и чуть меньший срок на самом сервере (`timeout`): иначе
/// после обрыва процесс остаётся висеть.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
pub const UPDATES_TIMEOUT: Duration = Duration::from_secs(60);

/// Какая проба какие проверки кормит.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeKind {
    Ssh,
    Accounts,
    Updates,
    Kernel,
    Network,
    Certs,
}

pub const STAGE_ONE: [ProbeKind; 6] = [
    ProbeKind::Ssh,
    ProbeKind::Accounts,
    ProbeKind::Updates,
    ProbeKind::Kernel,
    ProbeKind::Network,
    ProbeKind::Certs,
];

impl ProbeKind {
    pub fn timeout(self) -> Duration {
        match self {
            ProbeKind::Updates => UPDATES_TIMEOUT,
            _ => PROBE_TIMEOUT,
        }
    }

    /// Какие проверки берут данные из этой пробы.
    pub fn checks(self) -> &'static [&'static str] {
        match self {
            ProbeKind::Ssh => &["A1", "A2", "A3", "A6", "A7", "A9"],
            ProbeKind::Accounts => &["B1", "B3", "B7", "B8", "B9"],
            ProbeKind::Updates => &["C1", "C2", "C3", "C4", "C5", "C6"],
            ProbeKind::Kernel => &["D1", "D2", "D4", "D6", "D7", "D8", "G2"],
            ProbeKind::Network => &["E1", "E2", "E3", "E5", "E6"],
            ProbeKind::Certs => &["G1"],
        }
    }

    pub fn script(self) -> &'static str {
        match self {
            ProbeKind::Ssh => SSH,
            ProbeKind::Accounts => ACCOUNTS,
            ProbeKind::Updates => UPDATES,
            ProbeKind::Kernel => KERNEL,
            ProbeKind::Network => NETWORK,
            ProbeKind::Certs => CERTS,
        }
    }
}

/// Порты, на которых пробуем TLS: только эти и только если слушают.
pub const TLS_PORTS: [u16; 6] = [443, 8443, 993, 995, 465, 636];

const SSH: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@sshd_t\"; ",
    "if [ \"$(id -u)\" = 0 ]; then timeout 25 sshd -T 2>/dev/null; echo \"rc=$?\"; fi; ",
    "echo \"@@main\"; ",
    "if [ -r /etc/ssh/sshd_config ]; then grep -H . /etc/ssh/sshd_config; else echo unreadable; fi; ",
    "echo \"@@dropin\"; ",
    "for f in /etc/ssh/sshd_config.d/*.conf; do ",
    "if [ -e \"$f\" ]; then if [ -r \"$f\" ]; then grep -H . \"$f\"; else echo \"unreadable $f\"; fi; fi; ",
    "done; ",
    "echo \"@@end\""
);

const ACCOUNTS: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@passwd\"; cat /etc/passwd; ",
    "echo \"@@group\"; cat /etc/group; ",
    "echo \"@@sshkeys\"; ",
    "find \"$HOME/.ssh\" -maxdepth 1 -type f -name \"id_*\" -perm /044 2>/dev/null; ",
    "find \"$HOME/.ssh\" -maxdepth 1 -type f -name \"*.pem\" -perm /044 2>/dev/null; ",
    "echo \"@@authkeys\"; ",
    "if [ -r \"$HOME/.ssh/authorized_keys\" ]; then ",
    "if command -v ssh-keygen >/dev/null 2>&1; then echo have; ssh-keygen -lf \"$HOME/.ssh/authorized_keys\" 2>/dev/null; else echo notool; fi; ",
    "elif [ -e \"$HOME/.ssh/authorized_keys\" ]; then echo unreadable; else echo none; fi; ",
    "echo \"@@end\""
);

const UPDATES: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@osrel\"; cat /etc/os-release; ",
    "echo \"@@uname\"; uname -r; ",
    "echo \"@@now\"; date +%s; ",
    "echo \"@@kernels\"; ls /boot; ",
    "echo \"@@reboot\"; if [ -e /var/run/reboot-required ]; then echo yes; fi; ",
    "echo \"@@pm\"; ",
    "if command -v apt-get >/dev/null 2>&1; then echo apt; fi; ",
    "if command -v dnf >/dev/null 2>&1; then echo dnf; fi; ",
    // dnf5 (Fedora 41+): кэш в /var/cache/libdnf5, а `dnf -C` читает его иначе. Узнаём по
    // первой строке `dnf --version`: у dnf5 она начинается с «dnf5 version». По каталогам
    // нельзя: после обновления Fedora 40→41 старый /var/cache/dnf остаётся.
    "if command -v dnf >/dev/null 2>&1; then if dnf --version 2>/dev/null | head -n 1 | grep -q \"^dnf5 version\"; then echo dnf5; fi; fi; ",
    "echo \"@@aptstamp\"; ",
    "if [ -f /var/lib/apt/periodic/update-success-stamp ]; then stat -c %Y /var/lib/apt/periodic/update-success-stamp; ",
    "elif [ -d /var/lib/apt/lists ]; then stat -c %Y /var/lib/apt/lists; fi; ",
    "echo \"@@aptsim\"; ",
    "if command -v apt-get >/dev/null 2>&1; then ",
    "r=$(timeout 50 apt-get -s dist-upgrade -o Debug::NoLocking=true 2>/dev/null; echo \"RC=$?\"); ",
    "echo \"$r\" | grep -e \"^Inst \" -e \"^RC=\"; fi; ",
    "echo \"@@periodic\"; ",
    "if command -v apt-config >/dev/null 2>&1; then apt-config dump APT::Periodic 2>/dev/null; fi; ",
    "echo \"@@uu\"; ",
    "if command -v dpkg >/dev/null 2>&1; then dpkg -s unattended-upgrades 2>/dev/null | grep -e \"^Status:\"; fi; ",
    "echo \"@@esm\"; ",
    "ls /etc/apt/sources.list.d 2>/dev/null | grep -e \"ubuntu-esm-infra\"; ",
    "echo \"@@dnfcache\"; ",
    // Свежесть — по `*primary.xml*`: dnf 4 обновляет время именно у него, а
    // `repomd.xml` при неизменном зеркале остаётся старым и зря давал «устарел».
    "if [ -n \"$(find /var/cache/dnf -maxdepth 4 -name \"*primary.xml*\" 2>/dev/null | head -n 1)\" ]; then ",
    "if [ -n \"$(find /var/cache/dnf -maxdepth 4 -name \"*primary.xml*\" -mtime -7 2>/dev/null | head -n 1)\" ]; then echo fresh; else echo stale; fi; fi; ",
    "echo \"@@dnfsim\"; ",
    "if [ \"$(id -u)\" = 0 ]; then if command -v dnf >/dev/null 2>&1; then ",
    "r=$(timeout 50 dnf -C check-update --security 2>/dev/null; echo \"RC=$?\"); ",
    "echo \"$r\" | tail -n 1; echo \"$r\" | head -n 400; fi; fi; ",
    "echo \"@@dnfauto\"; ",
    "echo \"timer $(systemctl is-enabled dnf-automatic.timer 2>/dev/null)\"; ",
    "echo \"timer $(systemctl is-enabled dnf-automatic-install.timer 2>/dev/null)\"; ",
    "echo \"@@needsrestart\"; ",
    "if command -v needs-restarting >/dev/null 2>&1; then timeout 25 needs-restarting -r >/dev/null 2>&1; echo \"rc=$?\"; fi; ",
    "echo \"@@end\""
);

const KERNEL: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@sysctl\"; ",
    "grep -H . /proc/sys/kernel/randomize_va_space /proc/sys/fs/protected_symlinks ",
    "/proc/sys/fs/protected_hardlinks /proc/sys/kernel/kptr_restrict /proc/sys/kernel/dmesg_restrict ",
    // Постоянные пути — до масок: у сервера с сотнями интерфейсов вывод масок
    // длинный, а разбор берёт ограниченное число строк.
    "/proc/sys/net/ipv4/tcp_syncookies /proc/sys/net/ipv4/ip_forward ",
    "/proc/sys/net/ipv4/conf/all/accept_source_route /proc/sys/net/ipv4/conf/default/accept_source_route ",
    "/proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects 2>/dev/null; ",
    "echo \"@@ntp\"; ",
    "if command -v timedatectl >/dev/null 2>&1; then timedatectl show -p NTPSynchronized 2>/dev/null; fi; ",
    "echo \"@@end\""
);

const NETWORK: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@ss\"; ",
    "if command -v ss >/dev/null 2>&1; then echo have; ss -tuln 2>/dev/null; fi; ",
    "echo \"@@ufw\"; ",
    "if [ -r /etc/ufw/ufw.conf ]; then grep -e \"^ENABLED=\" /etc/ufw/ufw.conf; fi; ",
    "if [ -r /etc/default/ufw ]; then grep -iE \"^DEFAULT_INPUT_POLICY=\" /etc/default/ufw | tail -n 1; fi; ",
    "echo \"@@services\"; ",
    "echo \"firewalld $(systemctl is-active firewalld 2>/dev/null)\"; ",
    "echo \"fail2ban $(systemctl is-active fail2ban 2>/dev/null)\"; ",
    "echo \"sshguard $(systemctl is-active sshguard 2>/dev/null)\"; ",
    "echo \"crowdsec $(systemctl is-active crowdsec 2>/dev/null)\"; ",
    "echo \"@@rules\"; ",
    "if [ \"$(id -u)\" = 0 ]; then iptables -S INPUT 2>/dev/null | head -n 100; nft list ruleset 2>/dev/null | head -n 200; fi; ",
    "echo \"@@docker\"; ",
    "if command -v docker >/dev/null 2>&1; then echo have; timeout 10 docker ps -q >/dev/null 2>&1; echo \"rc=$?\"; fi; ",
    "echo \"@@end\""
);

const CERTS: &str = concat!(
    "echo DZAUDIT1; ",
    "echo \"@@uid\"; id -u; ",
    "echo \"@@tool\"; ",
    "if command -v openssl >/dev/null 2>&1; then echo have; fi; ",
    "if [ \"$(id -u)\" = 0 ]; then for f in /etc/letsencrypt/live/*/cert.pem; do ",
    "if [ -r \"$f\" ]; then echo \"@@cert $f\"; openssl x509 -noout -enddate -in \"$f\" 2>/dev/null; fi; ",
    "done; fi; ",
    "echo \"@@end\""
);

/// Проба TLS одного порта на `127.0.0.1`. Порт — число, вставляемое сюда
/// единственным параметром; адрес не из вывода и не имя.
pub fn tls_probe(port: u16) -> String {
    format!(
        concat!(
            "echo DZAUDIT1; ",
            "echo \"@@tool\"; ",
            "if command -v openssl >/dev/null 2>&1; then echo have; fi; ",
            "echo \"@@tls {port}\"; ",
            "timeout 20 openssl s_client -connect 127.0.0.1:{port} </dev/null 2>/dev/null ",
            "| timeout 10 openssl x509 -noout -enddate -issuer -subject; ",
            "echo \"@@end\""
        ),
        port = port
    )
}

/// Только эти порты допускаются в пробе TLS.
pub fn tls_port_allowed(port: u16) -> bool {
    TLS_PORTS.contains(&port)
}

/// Обёртка: одна и та же для всех оболочек входа. `env -i` убирает функции и
/// переменные из `.bashrc`, а `PATH` с `/usr/sbin` находит утилиты, которых у
/// не-root в `PATH` нет. `HOME` передаётся, чтобы найти `~/.ssh`.
pub fn wrap(script: &str) -> String {
    format!(
        "/usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C \"HOME=$HOME\" /bin/sh -c '{script}'"
    )
}

/// Программы, которые аудиту разрешено звать (и слова языка оболочки, из
/// которых собраны пробы). Своя константа: `READ_ONLY` агента этим не
/// расширяется.
pub const AUDIT_PROGRAMS: &[&str] = &[
    "echo",
    "id",
    "cat",
    "grep",
    "ls",
    "find",
    "uname",
    "date",
    "stat",
    "sshd",
    "ss",
    "systemctl",
    "command",
    "timeout",
    "apt-get",
    "apt-config",
    "dpkg",
    "dnf",
    "needs-restarting",
    "ssh-keygen",
    "openssl",
    "timedatectl",
    "docker",
    "head",
    "tail",
    "iptables",
    "nft",
    "[",
    // Слова оболочки.
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "do",
    "done",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn all_scripts() -> Vec<String> {
        let mut scripts: Vec<String> = STAGE_ONE.iter().map(|k| k.script().to_string()).collect();
        scripts.push(tls_probe(443));
        scripts
    }

    /// Первая программа каждой части конвейера и списка команд: без слов
    /// `if`/`then`/`else`/`elif`/`do` перед ней и без `timeout N`.
    fn first_words(script: &str) -> Vec<String> {
        commands(script).into_iter().map(|c| c[0].clone()).collect()
    }

    /// Команды пробы целиком: программа и её слова (после `if`/`timeout N`).
    fn commands(script: &str) -> Vec<Vec<String>> {
        let mut flat = script.replace("$(", " ; ");
        for sep in ["&&", "||"] {
            flat = flat.replace(sep, ";");
        }
        let mut found = Vec::new();
        for segment in flat.split(|c| matches!(c, ';' | '|' | '\n' | ')')) {
            let mut words: Vec<&str> = segment.split_whitespace().collect();
            while words
                .first()
                .is_some_and(|w| matches!(*w, "if" | "then" | "else" | "elif" | "do"))
            {
                words.remove(0);
            }
            if words.first() == Some(&"timeout")
                && words
                    .get(1)
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            {
                words.drain(..2);
            }
            let Some(first) = words.first() else { continue };
            // Присваивание `r=` без команды и хвост строки в кавычках — не программы.
            if first.ends_with('=') || first.starts_with('"') {
                continue;
            }
            found.push(words.iter().map(|w| (*w).to_string()).collect());
        }
        found
    }

    /// Первый аргумент у программ с опасными режимами закреплён: `apt-get -s`
    /// (не установка), `systemctl is-active|is-enabled` (не запуск), `docker ps`,
    /// `iptables -S`, `nft list`, `dnf -C` (только кэш), `find` без `-exec`.
    #[test]
    fn dangerous_programs_have_their_first_argument_pinned() {
        for script in all_scripts() {
            for words in commands(&script) {
                let second = words.get(1).map(String::as_str);
                match words[0].as_str() {
                    "apt-get" => assert_eq!(second, Some("-s"), "{words:?}"),
                    "systemctl" => assert!(
                        matches!(second, Some("is-active" | "is-enabled")),
                        "{words:?}"
                    ),
                    "docker" => assert_eq!(second, Some("ps"), "{words:?}"),
                    "iptables" => assert_eq!(second, Some("-S"), "{words:?}"),
                    "nft" => assert_eq!(second, Some("list"), "{words:?}"),
                    "dnf" if second == Some("--version") => {}
                    "dnf" => {
                        assert_eq!(second, Some("-C"), "{words:?}");
                        assert_eq!(words.get(2).map(String::as_str), Some("check-update"));
                    }
                    "sshd" => assert_eq!(second, Some("-T"), "{words:?}"),
                    "timedatectl" => assert_eq!(second, Some("show"), "{words:?}"),
                    "find" => assert!(
                        !words.iter().any(|w| w == "-exec" || w == "-delete"),
                        "{words:?}"
                    ),
                    _ => {}
                }
            }
        }
    }

    /// Каждая проба — постоянная строка без запрещённого; первые программы из списка.
    #[test]
    fn every_probe_uses_only_audit_programs() {
        for script in all_scripts() {
            for word in first_words(&script) {
                let word = word.as_str();
                assert!(
                    AUDIT_PROGRAMS.contains(&word),
                    "программа не из списка аудита: {word:?} в {script}"
                );
            }
        }
    }

    #[test]
    fn probes_have_no_sudo_no_writes_and_no_shell_hazards() {
        for script in all_scripts() {
            assert!(!script.contains("sudo"), "sudo в пробе: {script}");
            assert!(!script.contains("doas"));
            assert!(!script.contains('!'), "восклицательный знак в пробе");
            assert!(!script.contains('\\'), "обратная косая в пробе");
            assert!(!script.contains('\''), "одинарная кавычка в пробе");
            assert!(!script.contains('\n'), "перевод строки в пробе");
            // Запись допустима только в /dev/null и дубль потока (`2>&1`).
            for (at, _) in script.match_indices('>') {
                let rest = script[at + 1..].trim_start();
                assert!(
                    rest.starts_with("/dev/null") || rest.starts_with("&1"),
                    "запись не в /dev/null: {rest:.30}"
                );
            }
        }
    }

    #[test]
    fn probes_start_with_the_label_and_end_with_the_marker() {
        for script in all_scripts() {
            assert!(script.starts_with("echo DZAUDIT1; "));
            assert!(script.ends_with("echo \"@@end\""));
        }
    }

    #[test]
    fn only_listed_ports_can_be_probed_and_the_address_is_fixed() {
        assert!(tls_port_allowed(443) && tls_port_allowed(636));
        assert!(!tls_port_allowed(22) && !tls_port_allowed(80));
        let script = tls_probe(8443);
        assert!(script.contains("127.0.0.1:8443"));
        assert_eq!(script.matches("127.0.0.1").count(), 1);
    }

    #[test]
    fn the_wrapper_fixes_the_environment() {
        let line = wrap("echo DZAUDIT1");
        assert!(line.starts_with("/usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C "));
        assert!(line.ends_with("/bin/sh -c 'echo DZAUDIT1'"));
    }
}
