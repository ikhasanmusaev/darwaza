//! Сведения о хосте, которые не вводит человек: ОС сервера и аватарка.
//!
//! Всё, что пришло с сервера, — чужой текст. В базу и в окно уходит только
//! значение из закрытого списка либо «неизвестно» (`None`), сырой ответ не
//! хранится нигде.

/// Закрытый список значений `hosts.os_id`. Окно рисует знаки только для них.
pub const OS_IDS: &[&str] = &[
    "ubuntu",
    "debian",
    "centos",
    "rhel",
    "rocky",
    "almalinux",
    "fedora",
    "alpine",
    "arch",
    "opensuse",
    "amzn",
    "freebsd",
    "openbsd",
    "netbsd",
    "macos",
    "windows",
];

/// Постоянная команда: только чтение `/etc/os-release` (не больше 4 КиБ) и
/// `uname -s` для macOS и BSD. Без подстановок и без ввода человека.
pub const OS_PROBE: &str = "head -c 4096 /etc/os-release 2>/dev/null; uname -s 2>/dev/null";

/// Привести значение к списку: известное — как есть, прочее — `None`.
pub fn clean_os(value: &str) -> Option<&'static str> {
    OS_IDS.iter().copied().find(|id| *id == value)
}

/// Сопоставить значение `ID=` или слово из `ID_LIKE=` с общим списком.
fn map_release_id(id: &str) -> Option<&'static str> {
    let id = id.trim().trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
    // `opensuse-leap`, `opensuse-tumbleweed`, `sles` — одна семья.
    if id.starts_with("opensuse") || id == "sles" || id == "sled" {
        return Some("opensuse");
    }
    // Amazon Linux: `amzn`; `ol` (Oracle) и `centos` — RHEL-семья, но каждая
    // известная из списка называется сама.
    clean_os(&id)
}

/// Разобрать ответ `OS_PROBE`. `None` — ОС не распознана (или ответ мусорный).
pub fn parse_os(output: &str) -> Option<&'static str> {
    let mut id: Option<&str> = None;
    let mut like: Option<&str> = None;
    let mut uname: Option<&str> = None;
    for line in output.lines().take(64) {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("ID=") {
            id = Some(v);
        } else if let Some(v) = line.strip_prefix("ID_LIKE=") {
            like = Some(v);
        } else if !line.contains('=') && !line.is_empty() && line.len() <= 32 {
            // Последняя «голая» строка — вывод `uname -s`.
            uname = Some(line);
        }
    }
    if let Some(found) = id.and_then(map_release_id) {
        return Some(found);
    }
    // Производные (Mint, Manjaro, Rocky без своего значения): первое известное
    // слово из ID_LIKE.
    if let Some(like) = like {
        let like = like.trim().trim_matches(|c| c == '"' || c == '\'');
        if let Some(found) = like.split_whitespace().find_map(map_release_id) {
            return Some(found);
        }
    }
    match uname?.to_ascii_lowercase().as_str() {
        "darwin" => Some("macos"),
        "freebsd" => Some("freebsd"),
        "openbsd" => Some("openbsd"),
        "netbsd" => Some("netbsd"),
        _ => None,
    }
}

/// Аватарка хоста: `gen:<seed>`, seed — `[a-z0-9]{6,12}`. Пусто — «Авто».
/// Проверяется и при записи, и при чтении: позже значение может прийти и
/// через синхронизацию.
pub fn valid_avatar(value: &str) -> bool {
    value.strip_prefix("gen:").is_some_and(|seed| {
        (6..=12).contains(&seed.len())
            && seed.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_os_release_ids_map_and_the_rest_is_unknown() {
        assert_eq!(parse_os("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nLinux\n"), Some("ubuntu"));
        assert_eq!(parse_os("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\nLinux"), Some("rocky"));
        assert_eq!(parse_os("ID=opensuse-leap\nLinux"), Some("opensuse"));
        // Производная: своего значения нет, берётся семья.
        assert_eq!(parse_os("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nLinux"), Some("ubuntu"));
        assert_eq!(parse_os("ID=somethingnew\nLinux"), None);
        // Нет os-release: решает uname.
        assert_eq!(parse_os("Darwin\n"), Some("macos"));
        assert_eq!(parse_os("FreeBSD\n"), Some("freebsd"));
        assert_eq!(parse_os("Linux\n"), None);
    }

    #[test]
    fn raw_server_text_never_comes_out() {
        let evil = "ID=<script>alert(1)</script>\nID_LIKE=../../etc\nSunOS";
        assert_eq!(parse_os(evil), None);
        assert_eq!(clean_os("ubuntu\n"), None);
        assert_eq!(clean_os("UBUNTU"), None);
        assert_eq!(parse_os(&"x\n".repeat(10_000)), None);
    }

    #[test]
    fn avatar_seed_is_checked_by_format() {
        assert!(valid_avatar("gen:abc123"));
        assert!(valid_avatar("gen:abcdefghij12"));
        assert!(!valid_avatar("gen:abc12"));
        assert!(!valid_avatar("gen:abcdefghij123"));
        assert!(!valid_avatar("gen:ABC123"));
        assert!(!valid_avatar("gen:abc 123"));
        assert!(!valid_avatar("gen:abc123\n"));
        assert!(!valid_avatar("img:abc123"));
        assert!(!valid_avatar(""));
    }
}
