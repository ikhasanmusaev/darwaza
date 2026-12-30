//! Вес задачи агента: что не ждёт очереди сервера (#333).
//!
//! Правила — `docs/06-web/13-queue-and-notify-rules.md`, пп. 20–29. Лёгкое —
//! только то, что узнано по спискам ниже; всё остальное тяжёлое. Вес решает
//! одно ожидание: окно, доверие, запреты, сверка перед запуском, срок и журнал
//! у лёгкой задачи те же.
//!
//! Списки программ и ключей меняются только вместе с ревью безопасности.

use super::safety::{self, Word, PROGRAM_DIRS, TRUST_CRITICAL_UNITS};
use super::PlanStep;

/// Вес задачи в очереди сервера.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Weight {
    /// Ждёт своей очереди и порога нагрузки.
    #[default]
    Heavy,
    /// Идёт рядом с тяжёлой и не ждёт порога нагрузки.
    Light,
    /// Лёгкая, но перезапускает службу: рядом с чужой идущей задачей — только
    /// если человек видел в окне именно её.
    LightService,
}

impl Weight {
    pub fn is_light(self) -> bool {
        self != Self::Heavy
    }
}

/// Самая большая загрузка или копия, которая ещё считается лёгкой.
const LIGHT_TRANSFER_MAX: u64 = 50 * 1024 * 1024;

/// Передача одного файла. Размер ноль — неизвестный: сервер мог его не назвать.
pub fn of_transfer(size: u64) -> Weight {
    if (1..=LIGHT_TRANSFER_MAX).contains(&size) {
        Weight::Light
    } else {
        Weight::Heavy
    }
}

/// План лёгкий, если лёгкий каждый его шаг.
pub fn of_plan(steps: &[PlanStep]) -> Weight {
    if steps.is_empty() || steps.iter().any(|s| !s.will_run()) {
        return Weight::Heavy;
    }
    let mut all = Weight::Light;
    for step in steps {
        match of_command(&step.title) {
            Weight::Heavy => return Weight::Heavy,
            Weight::LightService => all = Weight::LightService,
            Weight::Light => {}
        }
    }
    all
}

/// Меняющая программа, её допустимые короткие ключи и точное число путей.
///
/// Рекурсии нет ни у одной. Размер у `cp` и `mv` ядро не знает, а `mv` каталога
/// на другой раздел копирует всё дерево: их держит предел `queue::LIGHT_MAX`.
const CHANGE: [(&str, &str, Option<usize>); 10] = [
    // Буквы прав тоже пишутся через чёрточку: `chmod -x файл`.
    ("chmod", "vcfrwxXst", None),
    ("chown", "vcfh", None),
    ("chgrp", "vcfh", None),
    ("mkdir", "pvm", None),
    ("rmdir", "pv", None),
    ("touch", "acm", None),
    ("ln", "sfnvT", None),
    ("mv", "fnuvT", Some(2)),
    ("cp", "pfnuvT", Some(2)),
    ("rm", "fv", Some(1)),
];

/// Читающие, которые не обходят дерево и не ждут новых строк. Полную проверку
/// «только читает» они проходят отдельно.
const READ: [&str; 20] = [
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "stat",
    "file",
    "readlink",
    "realpath",
    "pwd",
    "df",
    "free",
    "uptime",
    "ps",
    "id",
    "whoami",
    "hostname",
    "uname",
    "date",
    "systemctl",
];

/// Службы, перезапуск которых задевает всё, что на сервере работает.
const HEAVY_UNITS: &[&str] = &[
    "docker",
    "containerd",
    "podman",
    "k3s",
    "k3s-agent",
    "kubelet",
    "crio",
    "lxd",
    "incus",
    "libvirtd",
    "dbus",
    "dbus-broker",
];

/// Вес одной команды — по тем же словам, что выполнит оболочка.
pub fn of_command(command: &str) -> Weight {
    known(command).unwrap_or_default()
}

/// `None` — не узнали, значит тяжёлая.
fn known(command: &str) -> Option<Weight> {
    let words = safety::simple_words(command).ok()?;
    // Маска раскрывается в неизвестное число файлов.
    if words.iter().any(|w| w.glob) {
        return None;
    }
    let words = match safety::strip_sudo(&words) {
        Some(rest) => rest.ok()?,
        None => &words[..],
    };
    let (head, args) = words.split_first()?;
    let program = listed_name(&head.text)?;

    if let Some((_, flags, paths)) = CHANGE.iter().find(|(p, ..)| *p == program) {
        let count = operands(args, flags)?;
        return match paths {
            Some(exact) => count == *exact,
            None => count > 0,
        }
        .then_some(Weight::Light);
    }
    if program == "systemctl" {
        if let Some(weight) = service(args) {
            return Some(weight);
        }
    }
    (READ.contains(&program) && reads_little(program, args))
        .then(|| safety::read_only_words(words).ok())
        .flatten()
        .map(|()| Weight::Light)
}

/// Имя программы, если она названа просто или лежит в системном каталоге.
fn listed_name(head: &str) -> Option<&str> {
    match head.rsplit_once('/') {
        None => Some(head),
        Some((dir, name)) => PROGRAM_DIRS.contains(&dir).then_some(name),
    }
}

/// Сколько слов — не ключи. `None` — есть ключ не из списка; длинный — всегда.
fn operands(args: &[Word], flags: &str) -> Option<usize> {
    let mut count = 0;
    let mut only_paths = false;
    for word in args {
        let text = word.text.as_str();
        if only_paths || !text.starts_with('-') || text == "-" {
            count += 1;
        } else if text == "--" {
            only_paths = true;
        } else if text.starts_with("--") || !text[1..].chars().all(|c| flags.contains(c)) {
            return None;
        }
    }
    Some(count)
}

/// `daemon-reload` и перезапуск или перечитывание одной обычной службы.
fn service(args: &[Word]) -> Option<Weight> {
    match args {
        [action] if action.text == "daemon-reload" => Some(Weight::Light),
        [action, unit] if matches!(action.text.as_str(), "restart" | "reload") => {
            ordinary_unit(&unit.text).then_some(Weight::LightService)
        }
        _ => None,
    }
}

/// Одна служба, от которой не зависят вход на сервер и другие службы. Цели,
/// сокеты и срезы systemd (`.target`, `.slice`) — нет; маска в имени — тоже: её
/// раскрыл бы сам `systemctl`, даже взятую в кавычки.
fn ordinary_unit(unit: &str) -> bool {
    let lower = unit.to_ascii_lowercase();
    let name = lower.strip_suffix(".service").unwrap_or(&lower);
    let base = name.split('@').next().unwrap_or(name);
    !base.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '@'))
        && !TRUST_CRITICAL_UNITS.contains(&base)
        && !HEAVY_UNITS.contains(&base)
        // Сеансы пользователей и службы самого systemd (`logind`, `resolved`).
        && base != "user"
        && !base.starts_with("systemd-")
}

fn reads_little(program: &str, args: &[Word]) -> bool {
    args.iter()
        .map(|w| w.text.as_str())
        .filter(|w| w.starts_with('-') && w.len() > 1)
        .all(|flag| match program {
            "systemctl" => flag == "--no-pager",
            _ if flag.starts_with("--") => false,
            "ls" => !flag.contains('R'),
            // `-F` ждёт новых строк без конца.
            "tail" => !flag.contains(['f', 'F']),
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::classify_steps;

    fn plan(steps: &[&str]) -> Weight {
        let steps: Vec<String> = steps.iter().map(|s| s.to_string()).collect();
        of_plan(&classify_steps(&steps))
    }

    #[test]
    fn small_known_commands_are_light() {
        for command in [
            "chown www-data:www-data /srv/app/config.yml",
            "sudo chown -h www-data /srv/app/current",
            "sudo -n chmod 640 /srv/app/config.yml /srv/app/other.yml",
            "chmod -x /srv/app/run.sh",
            "mkdir -p /srv/app/releases",
            "ln -sfn /srv/app/releases/7 /srv/app/current",
            "mv /srv/app/a.conf /srv/app/b.conf",
            "cp -p '/srv/my app/a.conf' /srv/app/a.conf.bak",
            "rm -f /srv/app/old.log",
            "rm -- -странное-имя",
            "/usr/bin/touch /srv/app/restart.txt",
            "sudo systemctl daemon-reload",
            "systemctl status nginx --no-pager",
            "ls -la /srv",
            "cat /etc/hostname",
        ] {
            assert_eq!(of_command(command), Weight::Light, "{command}");
        }
    }

    #[test]
    fn recursion_masks_and_anything_unparsed_are_heavy() {
        for command in [
            "",
            "chown -R www-data /srv/app",
            "chmod -vR 640 /srv/app",
            "chown --recursive www-data /srv/app",
            "chown -'R' www-data /srv/app",
            "chown -\\R www-data /srv/app",
            "chmod 640 /srv/app/*",
            "rm -f /srv/app/log?",
            "cp -a /srv/app /srv/copy",
            "cp /a /b /srv/dir",
            "rm /srv/a /srv/b",
            "rm -rf /srv/app/cache",
            "ls -laR /srv",
            "find /srv -name x",
            "du -sh /srv",
            "grep -r x /srv",
            "tail -F /var/log/syslog",
            "mkdir /srv/a && mkdir /srv/b",
            "cat /etc/hostname | wc -l",
            "touch /srv/$(date)",
            "touch /srv/{a,b}",
            "touch /srv/a > /srv/b",
            "touch /srv/a &",
            "touch 'незакрытая",
            "sudo -u app touch /srv/a",
            "env touch /srv/a",
            "UMASK=0 touch /srv/a",
            "/tmp/x/chmod 640 /srv/a",
            "sudo /tmp/x/chmod 640 /srv/a",
            "git pull",
            "systemd-run touch /srv/a",
            "bash fix.sh",
            "npm ci",
            "apt-get update",
        ] {
            assert_eq!(of_command(command), Weight::Heavy, "{command}");
        }
    }

    #[test]
    fn only_one_ordinary_service_may_be_restarted_beside_another_task() {
        for command in [
            "systemctl restart nginx",
            "sudo systemctl reload nginx.service",
            "sudo systemctl restart postgresql@16-main",
        ] {
            assert_eq!(of_command(command), Weight::LightService, "{command}");
        }
        for command in [
            "systemctl restart sshd",
            "systemctl restart SSH.service",
            "systemctl restart ssh@1",
            "systemctl restart docker",
            "systemctl restart docker.socket",
            "systemctl restart containerd.service",
            "systemctl restart podman",
            "systemctl restart k3s",
            "systemctl restart kubelet",
            "systemctl restart libvirtd",
            "systemctl restart tailscaled",
            "systemctl restart wg-quick@wg0",
            "systemctl restart openvpn@server",
            "systemctl reload strongswan",
            "systemctl restart cloudflared.service",
            "systemctl restart user@1000",
            "systemctl restart systemd-logind",
            "systemctl restart multi-user.target",
            "systemctl restart 'php*'",
            "systemctl restart nginx php-fpm",
            "systemctl --no-block restart nginx",
            "systemctl stop nginx",
            "systemctl start nginx",
        ] {
            assert_eq!(of_command(command), Weight::Heavy, "{command}");
        }
        for unit in HEAVY_UNITS.iter().chain(TRUST_CRITICAL_UNITS) {
            for form in [
                unit.to_string(),
                format!("{unit}.service"),
                format!("{unit}@x"),
            ] {
                let command = format!("sudo systemctl restart {form}");
                assert_eq!(of_command(&command), Weight::Heavy, "{command}");
            }
        }
    }

    #[test]
    fn a_plan_is_as_heavy_as_its_heaviest_step() {
        assert_eq!(
            plan(&["mkdir -p /srv/a", "chown app /srv/a"]),
            Weight::Light
        );
        assert_eq!(
            plan(&["cp /srv/a.conf /srv/b.conf", "systemctl reload nginx"]),
            Weight::LightService
        );
        assert_eq!(plan(&["mkdir -p /srv/a", "npm ci"]), Weight::Heavy);
        assert_eq!(plan(&["systemctl reload nginx", "npm ci"]), Weight::Heavy);
        // Запрещённый шаг останавливает план: такой не торопим.
        assert_eq!(plan(&["mkdir /srv/a", "mkfs /dev/sdb"]), Weight::Heavy);
        assert_eq!(plan(&[]), Weight::Heavy);
    }

    #[test]
    fn a_transfer_is_light_up_to_the_limit_and_only_with_a_known_size() {
        assert_eq!(of_transfer(5 * 1024 * 1024), Weight::Light);
        assert_eq!(of_transfer(LIGHT_TRANSFER_MAX), Weight::Light);
        assert_eq!(of_transfer(LIGHT_TRANSFER_MAX + 1), Weight::Heavy);
        assert_eq!(of_transfer(0), Weight::Heavy);
    }
}
