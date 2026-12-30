//! Текущая папка терминала по OSC 7 (#133).
//!
//! Оболочка, которой это включили, после каждой команды печатает
//! `ESC ] 7 ; file://<хост>/<путь> BEL`. Мы читаем поток вывода, достаём путь
//! и отдаём окну событием, чтобы панель файлов шла за терминалом. Сам поток
//! не меняется: xterm получает его целиком.
//!
//! Чужой поток — недоверенный: путь только абсолютный, без управляющих
//! символов, до 4096 байт. «Тот же хост»: первое имя хоста запоминается, и
//! пути с другим именем (вложенный `ssh` на третью машину) игнорируются —
//! они не про тот сервер, к которому открыта панель.

const PREFIX: &[u8] = b"\x1b]7;";
/// Весь OSC не длиннее: путь + имя хоста + схема с запасом.
const MAX_OSC: usize = 4096 + 512;
pub const MAX_PATH: usize = 4096;

#[derive(Debug, Default)]
pub struct Osc7Scanner {
    /// Недочитанный хвост прошлого куска (начало OSC или часть префикса).
    carry: Vec<u8>,
    /// Имя хоста из первого принятого OSC 7.
    host: Option<String>,
    last: Option<String>,
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Сколько байт в конце буфера могут оказаться началом префикса.
fn partial_prefix_len(buf: &[u8]) -> usize {
    (1..PREFIX.len())
        .rev()
        .find(|&n| buf.len() >= n && buf[buf.len() - n..] == PREFIX[..n])
        .unwrap_or(0)
}

/// Конец OSC: BEL или ESC `\`. `(длина тела, длина терминатора)`.
fn terminator(body: &[u8]) -> Option<(usize, usize)> {
    for (i, &b) in body.iter().enumerate() {
        match b {
            0x07 => return Some((i, 1)),
            0x1b => {
                return match body.get(i + 1) {
                    Some(b'\\') => Some((i, 2)),
                    // ESC не от терминатора: это не наш OSC, дальше не ищем.
                    Some(_) => Some((i, 0)),
                    None => None,
                };
            }
            _ => {}
        }
    }
    None
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

impl Osc7Scanner {
    /// Разобрать тело `file://хост/путь`. `None` — не годится.
    fn accept(&mut self, payload: &[u8]) -> Option<String> {
        let text = std::str::from_utf8(payload).ok()?;
        let rest = text.strip_prefix("file://")?;
        let slash = rest.find('/')?;
        let host = rest[..slash].to_ascii_lowercase();
        let path = percent_decode(&rest[slash..])?;
        if path.is_empty()
            || path.len() > MAX_PATH
            || !path.starts_with('/')
            || path.chars().any(|c| c.is_control())
        {
            return None;
        }
        match &self.host {
            Some(first) if *first != host => return None,
            Some(_) => {}
            None => self.host = Some(host),
        }
        Some(path)
    }

    /// Скормить кусок вывода. Возвращает новые папки (без повторов подряд).
    pub fn feed(&mut self, data: &[u8]) -> Vec<String> {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = 0;
        loop {
            let Some(i) = find(&buf[pos..], PREFIX) else {
                let keep = partial_prefix_len(&buf[pos..]);
                self.carry = buf[buf.len() - keep..].to_vec();
                return out;
            };
            let start = pos + i;
            let body = start + PREFIX.len();
            match terminator(&buf[body..]) {
                Some((len, term)) => {
                    if term > 0 {
                        let found = self.accept(&buf[body..body + len]);
                        if let Some(path) = found {
                            if self.last.as_deref() != Some(&path) {
                                self.last = Some(path.clone());
                                out.push(path);
                            }
                        }
                    }
                    pos = body + len + term;
                }
                None if buf.len() - start > MAX_OSC => pos = body,
                None => {
                    self.carry = buf[start..].to_vec();
                    return out;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osc(host: &str, path: &str) -> Vec<u8> {
        format!("\x1b]7;file://{host}/{path}\x07").into_bytes()
    }

    #[test]
    fn takes_the_path_and_decodes_it() {
        let mut s = Osc7Scanner::default();
        assert_eq!(s.feed(&osc("srv", "var/www")), ["/var/www"]);
        assert_eq!(
            s.feed(&osc("srv", "home/%D0%BC%D0%BE%D0%B9%20%D0%B4%D0%BE%D0%BC")),
            ["/home/мой дом"]
        );
        // ST вместо BEL, пустое имя хоста у того же — другое имя, не принимается.
        assert!(s.feed(b"\x1b]7;file:///etc\x1b\\").is_empty());
        let mut s = Osc7Scanner::default();
        assert_eq!(s.feed(b"\x1b]7;file:///etc\x1b\\"), ["/etc"]);
    }

    #[test]
    fn works_across_chunk_boundaries_and_amid_other_output() {
        let mut s = Osc7Scanner::default();
        let full = [b"prompt$ ".as_slice(), &osc("srv", "tmp"), b"\r\nnext"].concat();
        let mut got = Vec::new();
        for byte in &full {
            got.extend(s.feed(std::slice::from_ref(byte)));
        }
        assert_eq!(got, ["/tmp"]);
    }

    #[test]
    fn repeats_are_not_reported_twice() {
        let mut s = Osc7Scanner::default();
        assert_eq!(s.feed(&osc("srv", "a")).len(), 1);
        assert!(s.feed(&osc("srv", "a")).is_empty());
        assert_eq!(s.feed(&osc("srv", "b")), ["/b"]);
        assert_eq!(s.feed(&osc("srv", "a")), ["/a"]);
    }

    /// Вложенный ssh на другую машину сообщает другое имя — это не наш сервер.
    #[test]
    fn another_host_name_is_ignored() {
        let mut s = Osc7Scanner::default();
        assert_eq!(s.feed(&osc("Srv", "a")), ["/a"]);
        assert!(s.feed(&osc("other", "b")).is_empty());
        assert_eq!(s.feed(&osc("SRV", "c")), ["/c"], "регистр имени не важен");
    }

    #[test]
    fn bad_payloads_are_dropped() {
        let mut s = Osc7Scanner::default();
        for bad in [
            "\x1b]7;http://srv/x\x07",
            "\x1b]7;file://srv\x07",
            "\x1b]7;file://srv/a%00b\x07",
            "\x1b]7;file://srv/a%0Ab\x07",
            "\x1b]7;file://srv/%ZZ\x07",
            "\x1b]7;file://srv/%FF\x07",
            "\x1b]7;file://srv/a\x1b[0mb\x07",
        ] {
            assert!(s.feed(bad.as_bytes()).is_empty(), "{bad:?}");
        }
        let huge = format!("\x1b]7;file://srv/{}\x07", "a".repeat(MAX_PATH + 1));
        assert!(s.feed(huge.as_bytes()).is_empty());
        // После мусора сканер жив.
        assert_eq!(s.feed(&osc("srv", "ok")), ["/ok"]);
    }

    #[test]
    fn an_unterminated_osc_does_not_grow_without_bound() {
        let mut s = Osc7Scanner::default();
        let mut junk = b"\x1b]7;file://srv/".to_vec();
        junk.extend(std::iter::repeat(b'a').take(MAX_OSC * 3));
        assert!(s.feed(&junk).is_empty());
        assert!(s.carry.len() <= MAX_OSC);
    }
}
