//! Постоянные скрипты. Ядро подставляет только `token` (32 знака hex): больше в
//! них нет ни одной подстановки. Внутри нет одинарных кавычек и обратной косой —
//! скрипт идёт в `wrap()` (`/bin/sh -c '...'`) и мимо разбора сторожа «Защиты».
//!
//! Что не охвачено, говорит `NOT_COVERED` постоянной строкой: cron.hourly/daily/
//! weekly, crontab других пользователей (без sudo), пользовательские службы
//! systemd, rc.local, профили оболочки.

use super::attacks::{BYTES_CAP, LINES_CAP};
use super::{valid_token, PASSWD_LIMIT};

/// Постоянный перечень того, что сверка не смотрит.
pub const NOT_COVERED: &[&str] = &[
    "other users keys without sudo",
    "unit contents",
    "cron.hourly",
    "cron.daily",
    "cron.weekly",
    "user crontabs",
    "systemd user units",
    "rc.local",
    "shell profiles",
];

fn m(token: &str, name: &str) -> String {
    format!("echo \"@@{token}:{name}\"; ")
}

/// Цикл по файлам из перечня: ссылка не читается, не обычный файл — «особый»,
/// нечитаемый — «unreadable». `head -c 65537` — на один байт больше предела,
/// чтобы отличить «ровно предел» от «больше».
fn file_loop(token: &str, list: &str, skip_links: bool) -> String {
    let link = if skip_links {
        format!("if [ -L \"$f\" ]; then echo \"@@{token}:symlink $f\"; elif ")
    } else {
        String::from("if ")
    };
    format!(
        "for f in {list}; do {link}[ -f \"$f\" ]; then if [ -r \"$f\" ]; then echo \"@@{token}:file $f\"; head -c 65537 \"$f\"; echo; else echo \"@@{token}:unreadable $f\"; fi; elif [ -e \"$f\" ]; then echo \"@@{token}:special $f\"; fi; done; "
    )
}

/// Скрипт «Следов». `full` — под sudo: добавляются crontab-файлы всех
/// пользователей, ключи читаются теми же путями, `sshd -T`, `fail2ban-client`
/// и счётчик неудачных входов.
pub fn traces_script(token: &str, full: bool) -> Option<String> {
    if !valid_token(token) {
        return None;
    }
    let t = token;
    let mut s = String::new();
    s.push_str(&format!("echo DZTRACE1 {t}; "));
    s.push_str(&m(t, "uid"));
    s.push_str("id -u; ");
    s.push_str(&m(t, "passwd"));
    s.push_str(&format!("head -c {} /etc/passwd; echo; ", PASSWD_LIMIT + 1));
    s.push_str(&m(t, "keys"));
    s.push_str(&file_loop(
        t,
        "\"$HOME/.ssh/authorized_keys\" \"$HOME/.ssh/authorized_keys2\" \
         /root/.ssh/authorized_keys /root/.ssh/authorized_keys2 \
         /home/*/.ssh/authorized_keys /home/*/.ssh/authorized_keys2",
        true,
    ));
    s.push_str(&m(t, "sudoers"));
    s.push_str(&file_loop(t, "/etc/sudoers /etc/sudoers.d/*", false));
    s.push_str(&format!(
        "if [ -d /etc/sudoers.d ] && [ ! -r /etc/sudoers.d ]; then echo \"@@{t}:unreadable /etc/sudoers.d\"; fi; "
    ));
    s.push_str(&m(t, "ports"));
    s.push_str("ss -ltnup 2>/dev/null; ");
    s.push_str(&m(t, "cron"));
    s.push_str(&format!("echo \"@@{t}:file crontab-user\"; crontab -l 2>/dev/null; echo; "));
    s.push_str(&file_loop(t, "/etc/crontab /etc/cron.d/*", false));
    if full {
        s.push_str(&file_loop(t, "/var/spool/cron/crontabs/*", false));
    }
    s.push_str(&m(t, "timers"));
    s.push_str("systemctl list-timers --all --no-legend --no-pager 2>/dev/null; ");
    s.push_str(&m(t, "units"));
    s.push_str("systemctl list-unit-files --state=enabled --no-legend --no-pager 2>/dev/null; ");
    s.push_str(&m(t, "sshd"));
    s.push_str(&file_loop(
        t,
        "/etc/ssh/sshd_config /etc/ssh/sshd_config.d/*.conf",
        false,
    ));
    s.push_str(&m(t, "preload"));
    s.push_str(&format!(
        "if [ -e /etc/ld.so.preload ]; then if [ -r /etc/ld.so.preload ]; then head -c 65537 /etc/ld.so.preload; echo; else echo \"@@{t}:unreadable /etc/ld.so.preload\"; fi; fi; "
    ));
    s.push_str(&m(t, "ps"));
    s.push_str("ps -eo user,pcpu,comm --sort=-pcpu 2>/dev/null | head -n 16; ");
    if full {
        s.push_str(&m(t, "sshd_t"));
        s.push_str("timeout 8 sshd -T 2>/dev/null; ");
    }
    s.push_str(&format!("echo \"@@{t}:end\""));
    Some(s)
}

/// Последние строки журнала, не больше предела: вывод команды длиннее
/// `EXEC_OUTPUT_LIMIT` обрывается целиком, и на сервере под перебором не было бы
/// видно ничего.
///
/// Обрезка по байтам режет строку посередине, а её остаток может начаться с имени,
/// которое выбирал нападающий, и сойти за настоящую запись. Поэтому впереди идёт
/// пустая строка, а первая после обрезки отбрасывается всегда: без обрезки это
/// пустая, при обрезке — неполная.
fn newest(source: &str) -> String {
    format!(
        "{{ echo; {source}; }} | tail -n {} | tail -c {BYTES_CAP} | tail -n +2",
        LINES_CAP + 1
    )
}

/// Журнал sshd за семь дней. Читаемость решает ядро по `id -nG`; `journalctl`
/// запускается всегда, а «прав нет» — «не проверено», что бы ни пришло.
pub fn journal_script(token: &str) -> Option<String> {
    if !valid_token(token) {
        return None;
    }
    let t = token;
    Some(format!(
        "echo DZTRACE1 {t}; echo \"@@{t}:uid\"; id -u; echo \"@@{t}:groups\"; id -nG; \
         echo \"@@{t}:journal\"; \
         {}; \
         echo \"@@{t}:end\"",
        newest(&format!(
            "timeout 20 journalctl -u ssh -u sshd --since=-7d --no-pager -q -o short-iso 2>/dev/null \
             | grep -E \"{PATTERN}\""
        ))
    ))
}

/// Файл журнала: `/var/log/auth.log` или `/var/log/secure`.
pub fn logfile_script(token: &str, secure: bool) -> Option<String> {
    if !valid_token(token) {
        return None;
    }
    let t = token;
    let path = if secure {
        "/var/log/secure"
    } else {
        "/var/log/auth.log"
    };
    Some(format!(
        "echo DZTRACE1 {t}; echo \"@@{t}:tz\"; date +%z; echo \"@@{t}:logfile\"; \
         if [ -r {path} ]; then echo \"@@{t}:readable\"; \
         {}; \
         elif [ -e {path} ]; then echo \"@@{t}:unreadable\"; \
         else echo \"@@{t}:none\"; fi; \
         echo \"@@{t}:end\"",
        newest(&format!("grep -E \"{PATTERN}\" {path}"))
    ))
}

/// fail2ban и sshguard: активны ли, кто в бане. `full` (под sudo) добавляет
/// счётчик неудачных входов из `lastb`: только число, самих строк нет.
pub fn blocker_script(token: &str, full: bool) -> Option<String> {
    if !valid_token(token) {
        return None;
    }
    let t = token;
    let lastb = if full {
        format!("echo \"@@{t}:lastb\"; lastb -n 5000 2>/dev/null | grep -c .; ")
    } else {
        String::new()
    };
    Some(format!(
        "echo DZTRACE1 {t}; echo \"@@{t}:svc\"; \
         echo \"fail2ban $(systemctl is-active fail2ban 2>/dev/null)\"; \
         echo \"sshguard $(systemctl is-active sshguard 2>/dev/null)\"; \
         echo \"@@{t}:f2b\"; fail2ban-client status sshd 2>/dev/null; {lastb}\
         echo \"@@{t}:end\""
    ))
}

/// Образец строк журнала. «Failed password» не видит неудачных входов по ключу
/// и keyboard-interactive, и перебор без паролей остался бы незамеченным.
pub const PATTERN: &str = "Failed [a-z-]+ for|Invalid user|Accepted |authentication failure|maximum authentication attempts|Connection closed by (authenticating|invalid) user";
