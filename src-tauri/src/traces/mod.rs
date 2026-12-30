//! «Следы взлома» и «Атаки на сервер»: только чтение, постоянные команды.
//!
//! Всё, что приходит с сервера, — текст противника: имена, которые перебирают,
//! комментарий ключа, строка cron. Разбор строгий, по образцу; что не
//! разобралось, считается в «не разобрано», а не пропускается молча. Агенту
//! (MCP) ничего из этого не отдаётся: новых инструментов нет, в ответы
//! существующих эти данные не попадают.
//!
//! Границы секций в выводе — со случайной строкой (`token`), которую ядро
//! выдаёт на каждый запуск. Содержимое файлов пишет противник и может
//! изобразить начало следующей секции; без токена такая строка секцию не
//! открывает и не закрывает. Токен виден в списке процессов сервера, пока идёт
//! проба: от заранее записанного текста он защищает, от процесса, который
//! следит за `/proc` и успевает переписать свой файл, — нет. Это принятый
//! предел.

pub mod attacks;
pub mod diff;
pub mod parse;
pub mod script;
pub mod store;

#[cfg(test)]
mod tests;

/// Сколько читаем из одного файла. Больше — «проверен частично».
pub const FILE_LIMIT: usize = 65_536;
/// `/etc/passwd` читаем длиннее: новые учётные записи дописываются в конец, и на
/// сервере с тысячей пользователей сверка не видела бы как раз их.
pub const PASSWD_LIMIT: usize = 262_144;
/// Предел строк вывода и длины одной строки.
const MAX_LINES: usize = 60_000;
const MAX_LINE_CHARS: usize = 4_096;

/// Почему сверку не удалось выполнить целиком.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    /// Нет метки в начале или `end` в конце: вывод оборван или оболочка вела
    /// себя не так, как ждём.
    Incomplete,
    /// Вывод упёрся в предел.
    Truncated,
}

/// Случайная строка для границ секций: 16 байт из ОС, только hex.
pub fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("нет случайных чисел: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Токен годится для вставки в скрипт: ровно 32 знака hex.
pub fn valid_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Раздел вывода: `@@T:имя аргумент` и строки до следующей метки с тем же `T`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub arg: String,
    pub lines: Vec<String>,
    /// Строка длиннее предела была обрезана: раздел прочитан не целиком.
    pub cut: bool,
}

/// Разобрать вывод. Метку начала (`DZTRACE1 T`) ищем в любом месте до первой
/// секции: оболочка входа может напечатать своё раньше. Нет `@@T:end` — вывод
/// неполный, частичный разбор «без изменений» не годится.
pub fn split(stdout: &str, token: &str) -> Result<Vec<Section>, Fail> {
    if !valid_token(token) {
        return Err(Fail::Incomplete);
    }
    let begin = format!("DZTRACE1 {token}");
    let prefix = format!("@@{token}:");
    let mut lines = stdout.lines().map(|l| l.trim_end_matches('\r'));
    if !lines.any(|l| l == begin) {
        return Err(Fail::Incomplete);
    }
    let mut sections: Vec<Section> = Vec::new();
    let mut ended = false;
    for (seen, raw) in lines.enumerate() {
        if seen >= MAX_LINES {
            return Err(Fail::Truncated);
        }
        if let Some(header) = raw.strip_prefix(&prefix) {
            let header = header.trim();
            if header == "end" {
                ended = true;
                break;
            }
            let (name, arg) = match header.split_once(' ') {
                Some((n, a)) => (n.to_string(), a.trim().to_string()),
                None => (header.to_string(), String::new()),
            };
            sections.push(Section {
                name,
                arg,
                lines: Vec::new(),
                cut: false,
            });
            continue;
        }
        if let Some(section) = sections.last_mut() {
            if raw.chars().count() > MAX_LINE_CHARS {
                // Молча резать нельзя: такой файл — «проверен частично».
                section.cut = true;
            }
            section.lines.push(raw.chars().take(MAX_LINE_CHARS).collect());
        }
    }
    if ended {
        Ok(sections)
    } else {
        Err(Fail::Incomplete)
    }
}

/// Для видимых пределов: строка без управляющих и разворачивающих знаков,
/// не длиннее `max` знаков (в конце `…`, если обрезана).
pub fn clean(input: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in input.trim().chars() {
        if count >= max {
            out.push('…');
            break;
        }
        out.push(if is_hidden(ch) { '?' } else { ch });
        count += 1;
    }
    out
}

fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// Путь из метки: без управляющих знаков и пробелов, абсолютный, не длиннее 200.
pub fn valid_label_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 200
        && path.bytes().all(|b| b > 0x20 && b < 0x7f)
        && !path.contains("..")
}

/// Хеш в hex (SHA-256).
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Короткий хеш строки для имён находок (первые 16 знаков hex).
pub fn short_hash(data: &str) -> String {
    sha256_hex(data.as_bytes())[..16].to_string()
}

/// Ключ сервера, которым он подтвердился в этой сессии: `тип отпечаток`. Его
/// записывает обработчик SSH после проверки ключа. Только в памяти: у сессии,
/// которую уже закрыли, записи нет.
fn session_keys() -> &'static std::sync::Mutex<std::collections::HashMap<uuid::Uuid, String>> {
    static KEYS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, String>>> =
        std::sync::OnceLock::new();
    KEYS.get_or_init(Default::default)
}

pub fn note_server_key(session: uuid::Uuid, key: String) {
    if let Ok(mut map) = session_keys().lock() {
        // Закрытые сессии не убирают себя сами: предел, чтобы карта не росла.
        if map.len() > 512 {
            map.clear();
        }
        map.insert(session, key);
    }
}

pub fn server_key(session: uuid::Uuid) -> Option<String> {
    session_keys().lock().ok()?.get(&session).cloned()
}

/// Под каким именем лежит снимок: полная проверка (sudo) видит больше и ведёт
/// отдельный снимок, иначе её первый запуск дал бы десятки «добавлено».
pub fn snapshot_user(user: &str, full: bool) -> String {
    if full {
        format!("{user}+sudo")
    } else {
        user.to_string()
    }
}
