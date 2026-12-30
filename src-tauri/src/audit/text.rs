//! Очистка текста с сервера и разбор вывода проб.
//!
//! Всё, что приходит с сервера, недоверенно: разбор не падает ни на каком
//! входе, у строк и разделов есть пределы.

use super::Reason;

/// Предел одной строки `evidence` после очистки.
pub const EVIDENCE_MAX: usize = 300;

/// Первая строка вывода пробы. Всё до неё — то, что печатает оболочка входа
/// (`.bashrc`, `.zshenv`) раньше команды, — отбрасывается.
pub const LABEL: &str = "DZAUDIT1";

/// Предел числа строк вывода одной пробы и длины строки.
const MAX_LINES: usize = 20_000;
const MAX_LINE_CHARS: usize = 4096;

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

/// Одна строка, без управляющих и невидимых знаков (они заменены на `?`),
/// не длиннее `EVIDENCE_MAX` знаков.
pub fn clean(input: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut cut = false;
    for ch in input.trim().chars() {
        if count >= EVIDENCE_MAX - 1 {
            cut = true;
            break;
        }
        out.push(if is_hidden(ch) { '?' } else { ch });
        count += 1;
    }
    if cut {
        out.push('…');
    }
    out
}

/// Строка из знаков, которым можно быть в имени пакета, учётки или файла.
/// Остальное — не имя, а мусор (или попытка подсунуть текст).
pub fn is_plain_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b':' | b'@')
        })
}

/// Раздел вывода: `@@имя аргумент` и строки до следующего заголовка.
#[derive(Debug, Clone, Default)]
pub struct Section {
    pub name: String,
    pub arg: String,
    pub lines: Vec<String>,
}

/// Вывод пробы, разобранный на разделы.
#[derive(Debug, Default)]
pub struct Output {
    pub sections: Vec<Section>,
}

impl Output {
    /// Разобрать вывод. Нет метки в начале или `@@end` в конце — вывод
    /// оборван или оболочка вела себя не так, как ждём: «не проверено».
    pub fn parse(stdout: &str) -> Result<Output, Reason> {
        let mut lines = stdout.lines().map(|l| l.trim_end_matches('\r'));
        if !lines.any(|l| l == LABEL) {
            return Err(Reason::UnexpectedExit);
        }
        let mut sections: Vec<Section> = Vec::new();
        let mut ended = false;
        for (seen, raw) in lines.enumerate() {
            if seen >= MAX_LINES {
                return Err(Reason::Truncated);
            }
            if let Some(header) = raw.strip_prefix("@@") {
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
                });
                continue;
            }
            if let Some(section) = sections.last_mut() {
                let line: String = raw.chars().take(MAX_LINE_CHARS).collect();
                section.lines.push(line);
            }
        }
        if !ended {
            return Err(Reason::UnexpectedExit);
        }
        Ok(Output { sections })
    }

    /// Первый раздел с таким именем: второй с тем же именем — подделка.
    pub fn get(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Section> + 'a {
        self.sections.iter().filter(move |s| s.name == name)
    }

    /// Выполняется ли проба от root (раздел `uid`).
    pub fn is_root(&self) -> bool {
        self.get("uid")
            .and_then(|s| s.lines.first())
            .is_some_and(|l| l.trim() == "0")
    }
}

/// Естественное сравнение версий: числа по значению, буквы по алфавиту.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for ch in s.chars() {
            if ch.is_ascii_digit() {
                match out.last_mut() {
                    Some((true, run)) => run.push(ch),
                    _ => out.push((true, ch.to_string())),
                }
            } else if ch.is_ascii_alphabetic() {
                match out.last_mut() {
                    Some((false, run)) => run.push(ch),
                    _ => out.push((false, ch.to_string())),
                }
            }
        }
        out
    }
    let (pa, pb) = (parts(a), parts(b));
    for (x, y) in pa.iter().zip(pb.iter()) {
        let ord = match (x.0, y.0) {
            (true, true) => {
                let (nx, ny) = (x.1.trim_start_matches('0'), y.1.trim_start_matches('0'));
                nx.len().cmp(&ny.len()).then_with(|| nx.cmp(ny))
            }
            (false, false) => x.1.cmp(&y.1),
            // Число старше буквы: «6.1.0-13» против «6.1.0-rc».
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    pa.len().cmp(&pb.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_and_control_characters_are_replaced() {
        let text = clean("a\u{202e}b\u{0}c\nd\u{200b}");
        assert_eq!(text, "a?b?c?d?");
    }

    #[test]
    fn a_long_line_is_cut_to_the_limit() {
        let text = clean(&"я".repeat(1000));
        assert_eq!(text.chars().count(), EVIDENCE_MAX);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn output_before_the_label_is_dropped() {
        let out = Output::parse("motd line\nDZAUDIT1\n@@uid\n0\n@@end\n").unwrap();
        assert!(out.is_root());
    }

    #[test]
    fn output_without_the_end_marker_is_not_trusted() {
        assert_eq!(
            Output::parse("DZAUDIT1\n@@uid\n0\n").unwrap_err(),
            Reason::UnexpectedExit
        );
        assert_eq!(
            Output::parse("no label here\n@@end\n").unwrap_err(),
            Reason::UnexpectedExit
        );
    }

    #[test]
    fn the_first_section_with_a_name_wins() {
        let out = Output::parse("DZAUDIT1\n@@uid\n1000\n@@x\n@@uid\n0\n@@end\n").expect("разбор");
        assert!(!out.is_root(), "вторая секция uid — подделка");
    }

    #[test]
    fn garbage_input_never_panics() {
        let big = "x\n".repeat(50_000);
        for input in [
            "",
            "\u{0}\u{0}\u{0}",
            "DZAUDIT1",
            "DZAUDIT1\n@@",
            "DZAUDIT1\n@@ \n@@end",
            "DZAUDIT1\n@@a b c d\n\u{202e}\n@@end",
            big.as_str(),
        ] {
            let _ = Output::parse(input);
        }
        let flood = format!("DZAUDIT1\n@@a\n{}@@end\n", "line\n".repeat(30_000));
        assert_eq!(Output::parse(&flood).unwrap_err(), Reason::Truncated);
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        use std::cmp::Ordering::*;
        assert_eq!(version_cmp("5.15.0-100", "5.15.0-91"), Greater);
        assert_eq!(version_cmp("6.1.0-13", "6.1.0-13"), Equal);
        assert_eq!(version_cmp("5.14.0-362.8.1", "5.14.0-362.13.1"), Less);
    }

    #[test]
    fn plain_names_reject_everything_unusual() {
        assert!(is_plain_name("libssl3"));
        assert!(is_plain_name("alice"));
        assert!(!is_plain_name("a b"));
        assert!(!is_plain_name("a;rm"));
        assert!(!is_plain_name(""));
    }
}
