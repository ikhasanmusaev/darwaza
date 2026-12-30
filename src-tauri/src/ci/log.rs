//! Лог задания: чужой текст превращается в строки из кусков «текст, цвет, флаги».
//!
//! Лог пишет кто угодно (вывод сборки, чужие зависимости), поэтому наружу
//! не уходит ни одна управляющая последовательность. Из всего, что умеет
//! терминал, применяется только закрытый список SGR (цвет и начертание), всё
//! остальное съедается. Лог живёт в памяти: на диск, в журнал и в отчёт о
//! сбое он не попадает.

use serde::Serialize;
use std::collections::VecDeque;

/// Знаков в одной строке; остальное отрезается с пометкой `cut`.
const MAX_LINE_CHARS: usize = 2000;
/// Строк в ответе: при избытке остаются последние (ошибка обычно в конце).
const MAX_LINES: usize = 10_000;
/// Кусков с оформлением на весь лог. Лог из тысяч цветных слов иначе давал бы
/// сотни тысяч объектов в ответе; дальше текст идёт без оформления.
const MAX_STYLED_CHUNKS: usize = 40_000;
/// Длина CSI-последовательности; дальше она считается оборванной.
const MAX_CSI: usize = 64;
/// Длина строковой последовательности (OSC, DCS, APC, PM, SOS).
const MAX_STRING_SEQ: usize = 4096;

pub const BOLD: u8 = 1;
pub const DIM: u8 = 2;
pub const ITALIC: u8 = 4;
pub const UNDERLINE: u8 = 8;
pub const INVERSE: u8 = 16;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub text: String,
    /// Цвет текста 0–15 или обычный.
    pub fg: Option<u8>,
    /// Цвет фона 0–15 или обычный.
    pub bg: Option<u8>,
    /// Биты `BOLD`, `DIM`, `ITALIC`, `UNDERLINE`, `INVERSE`.
    pub flags: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub chunks: Vec<Chunk>,
    /// Строка длиннее предела: хвост отрезан.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Parsed {
    pub lines: Vec<Line>,
    /// Начало лога отброшено (размер или число строк).
    pub truncated: bool,
    /// Оформление (цвет, жирный) кончилось на пределе кусков: остальной текст
    /// показан обычным.
    pub unstyled: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Style {
    fg: Option<u8>,
    bg: Option<u8>,
    flags: u8,
}

struct Builder {
    lines: VecDeque<Line>,
    chunks: Vec<Chunk>,
    buf: String,
    style: Style,
    line_chars: usize,
    cut: bool,
    truncated: bool,
    /// Сколько кусков уже выдано.
    chunk_total: usize,
    unstyled: bool,
}

impl Builder {
    fn new(truncated: bool) -> Self {
        Self {
            lines: VecDeque::new(),
            chunks: Vec::new(),
            buf: String::new(),
            style: Style::default(),
            line_chars: 0,
            cut: false,
            truncated,
            chunk_total: 0,
            unstyled: false,
        }
    }

    fn push(&mut self, c: char) {
        if self.line_chars >= MAX_LINE_CHARS {
            self.cut = true;
            return;
        }
        self.line_chars += 1;
        self.buf.push(c);
    }

    fn push_str(&mut self, text: &str) {
        for c in text.chars() {
            self.push(c);
        }
    }

    fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        if self.chunk_total >= MAX_STYLED_CHUNKS {
            self.unstyled = true;
        }
        // Цвет текста, равный фону, прячет текст: показываем обычным. После
        // предела кусков оформление не применяется вовсе.
        let style = if self.unstyled {
            Style::default()
        } else {
            self.style
        };
        let fg = match (style.fg, style.bg) {
            (Some(f), Some(b)) if f == b => None,
            (f, _) => f,
        };
        let text = std::mem::take(&mut self.buf);
        if let Some(last) = self.chunks.last_mut() {
            if last.fg == fg && last.bg == style.bg && last.flags == style.flags {
                last.text.push_str(&text);
                return;
            }
        }
        self.chunk_total += 1;
        self.chunks.push(Chunk {
            text,
            fg,
            bg: style.bg,
            flags: style.flags,
        });
    }

    fn newline(&mut self) {
        self.flush();
        let line = Line {
            chunks: std::mem::take(&mut self.chunks),
            cut: self.cut,
        };
        self.lines.push_back(line);
        if self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.truncated = true;
        }
        self.line_chars = 0;
        self.cut = false;
    }

    fn finish(mut self) -> Parsed {
        self.flush();
        if !self.chunks.is_empty() || self.cut {
            self.newline();
        }
        Parsed {
            lines: self.lines.into(),
            truncated: self.truncated,
            unstyled: self.unstyled,
        }
    }
}

/// Разобрать байты лога. `head_cut` — начало уже отброшено при чтении:
/// первая строка (обрезанная) не показывается.
pub fn parse_bytes(raw: &[u8], head_cut: bool) -> Parsed {
    let mut raw = raw;
    if head_cut {
        raw = match raw.iter().position(|b| *b == b'\n') {
            Some(at) => &raw[at + 1..],
            None => &[],
        };
    }
    let text = String::from_utf8_lossy(raw);
    parse(&text, head_cut)
}

pub fn parse(raw: &str, truncated: bool) -> Parsed {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let chars: Vec<char> = raw.chars().collect();
    let mut out = Builder::new(truncated);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\n' => out.newline(),
            // Одиночный `\r` — перевод строки, а не возврат каретки: иначе
            // «прогресс» затирал бы уже напечатанное.
            '\r' => {
                if chars.get(i) == Some(&'\n') {
                    i += 1;
                }
                out.newline();
            }
            '\t' => out.push(c),
            '\u{1b}' => i = escape(&chars, i, &mut out),
            // C1 как одиночные знаки: CSI и строковые последовательности.
            '\u{9b}' => i = csi(&chars, i, &mut out),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => i = skip_string(&chars, i),
            // Остальные C0 (в том числе `\b`), DEL и C1.
            c if c.is_control() => {}
            // Нужны для составных эмодзи.
            '\u{200d}' | '\u{fe0f}' => out.push(c),
            // Знаки, меняющие направление, и нулевой ширины — видимыми.
            c if crate::agent::is_invisible(c) => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c => out.push(c),
        }
    }
    out.finish()
}

/// После ESC: вернуть позицию, с которой продолжать.
fn escape(chars: &[char], i: usize, out: &mut Builder) -> usize {
    match chars.get(i) {
        None => i,
        Some('[') => csi(chars, i + 1, out),
        Some(']' | 'P' | '_' | '^' | 'X') => skip_string(chars, i + 1),
        // Конец строки оборвёт последовательность, но сам остаётся.
        Some('\n' | '\r') => i,
        // ESC, промежуточные знаки и завершающий (`ESC ( B`, `ESC # 8`).
        Some(c) if ('\u{20}'..='\u{2f}').contains(c) => {
            let mut j = i;
            while j < chars.len() && j - i < MAX_CSI && ('\u{20}'..='\u{2f}').contains(&chars[j]) {
                j += 1;
            }
            match chars.get(j) {
                Some(f) if ('\u{30}'..='\u{7e}').contains(f) => j + 1,
                _ => j,
            }
        }
        // Двухзнаковые (`ESC 7`, `ESC c`): съедается знак; остальное — текст.
        Some(c) if ('\u{30}'..='\u{7e}').contains(c) => i + 1,
        Some(_) => i,
    }
}

/// Тело CSI после `ESC [` или U+009B.
fn csi(chars: &[char], start: usize, out: &mut Builder) -> usize {
    let mut j = start;
    while j < chars.len() && j - start < MAX_CSI {
        let c = chars[j];
        if ('\u{20}'..='\u{3f}').contains(&c) {
            j += 1;
            continue;
        }
        if ('\u{40}'..='\u{7e}').contains(&c) {
            if c == 'm' {
                let params: String = chars[start..j].iter().collect();
                out.flush();
                apply_sgr(&params, &mut out.style);
            }
            return j + 1;
        }
        // Конец строки, управляющий или обычный знак: последовательность
        // оборвана, знак остаётся в тексте (или переводит строку).
        return j;
    }
    j
}

/// OSC, DCS, APC, PM, SOS: до BEL, ST (`ESC \` или U+009C), предела или конца строки.
fn skip_string(chars: &[char], start: usize) -> usize {
    let mut j = start;
    while j < chars.len() && j - start < MAX_STRING_SEQ {
        match chars[j] {
            '\u{7}' | '\u{9c}' => return j + 1,
            '\u{1b}' => {
                return if chars.get(j + 1) == Some(&'\\') {
                    j + 2
                } else {
                    j
                }
            }
            '\n' | '\r' => return j,
            _ => j += 1,
        }
    }
    j
}

const PALETTE: [(i32, i32, i32); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn nearest16(r: i32, g: i32, b: i32) -> u8 {
    PALETTE
        .iter()
        .enumerate()
        .min_by_key(|(_, (pr, pg, pb))| (r - pr).pow(2) + (g - pg).pow(2) + (b - pb).pow(2))
        .map(|(n, _)| n as u8)
        .unwrap_or(7)
}

fn from_256(n: u16) -> Option<u8> {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    match n {
        0..=15 => Some(n as u8),
        16..=231 => {
            let k = (n - 16) as usize;
            Some(nearest16(
                LEVELS[k / 36],
                LEVELS[(k / 6) % 6],
                LEVELS[k % 6],
            ))
        }
        232..=255 => {
            let v = 8 + 10 * (i32::from(n) - 232);
            Some(nearest16(v, v, v))
        }
        _ => None,
    }
}

/// Закрытый список SGR. Мигание (5, 6), скрытие (8) и всё прочее игнорируются.
fn apply_sgr(params: &str, style: &mut Style) {
    // Двоеточие (подпараметры) и любые знаки кроме цифр и `;` — не наш случай.
    if !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
        return;
    }
    let values: Vec<u16> = if params.is_empty() {
        vec![0]
    } else {
        params
            .split(';')
            .map(|p| {
                p.parse::<u16>()
                    .unwrap_or(if p.is_empty() { 0 } else { u16::MAX })
            })
            .collect()
    };
    let mut k = 0;
    while k < values.len() {
        let v = values[k];
        k += 1;
        match v {
            0 => *style = Style::default(),
            1 => style.flags |= BOLD,
            2 => style.flags |= DIM,
            3 => style.flags |= ITALIC,
            4 => style.flags |= UNDERLINE,
            7 => style.flags |= INVERSE,
            22 => style.flags &= !(BOLD | DIM),
            23 => style.flags &= !ITALIC,
            24 => style.flags &= !UNDERLINE,
            27 => style.flags &= !INVERSE,
            30..=37 => style.fg = Some((v - 30) as u8),
            90..=97 => style.fg = Some((v - 90) as u8 + 8),
            39 => style.fg = None,
            40..=47 => style.bg = Some((v - 40) as u8),
            100..=107 => style.bg = Some((v - 100) as u8 + 8),
            49 => style.bg = None,
            38 | 48 => {
                let color = match values.get(k) {
                    Some(5) => {
                        let c = values.get(k + 1).copied().and_then(from_256);
                        k += 2;
                        c
                    }
                    Some(2) => {
                        let rgb = values.get(k + 1..k + 4);
                        k += 4;
                        rgb.filter(|c| c.iter().all(|x| *x <= 255))
                            .map(|c| nearest16(c[0].into(), c[1].into(), c[2].into()))
                    }
                    _ => {
                        // Незнакомая форма: дальше параметры не разобрать.
                        return;
                    }
                };
                if let Some(c) = color {
                    if v == 38 {
                        style.fg = Some(c);
                    } else {
                        style.bg = Some(c);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(p: &Parsed) -> Vec<String> {
        p.lines
            .iter()
            .map(|l| l.chunks.iter().map(|c| c.text.as_str()).collect())
            .collect()
    }

    fn plain(raw: &str) -> Vec<String> {
        text_of(&parse(raw, false))
    }

    #[test]
    fn plain_text_and_line_breaks_survive() {
        assert_eq!(plain("one\ntwo\r\nthree"), ["one", "two", "three"]);
        assert_eq!(plain("a\tb"), ["a\tb"]);
        assert_eq!(plain("Привет, мир ✓ 日本"), ["Привет, мир ✓ 日本"]);
        assert_eq!(plain("a\n"), ["a"]);
    }

    #[test]
    fn a_lone_carriage_return_is_a_line_break() {
        // Перезапись `\r` не стирает прежний текст: он остаётся строкой выше.
        assert_eq!(plain("10%\r50%\r100%\n"), ["10%", "50%", "100%"]);
    }

    #[test]
    fn backspace_and_delete_are_removed() {
        assert_eq!(plain("a\u{8}b\u{7f}c"), ["abc"]);
    }

    #[test]
    fn colours_and_flags_come_from_the_closed_list() {
        let p = parse("\u{1b}[1;31mred\u{1b}[0m plain\u{1b}[92mgreen", false);
        let c = &p.lines[0].chunks;
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].fg, c[0].flags), (Some(1), BOLD));
        assert_eq!((c[1].fg, c[1].flags), (None, 0));
        assert_eq!(c[2].fg, Some(10));
    }

    #[test]
    fn extended_colours_map_to_the_nearest_of_sixteen() {
        let p = parse("\u{1b}[38;5;196mA\u{1b}[48;2;0;0;250mB", false);
        let c = &p.lines[0].chunks;
        assert_eq!(c[0].fg, Some(9));
        assert_eq!(c[1].bg, Some(4));
        assert_eq!(from_256(244), Some(8));
        assert_eq!(from_256(5), Some(5));
        assert_eq!(from_256(300), None);
    }

    #[test]
    fn blink_conceal_and_unknown_codes_are_ignored() {
        let p = parse("\u{1b}[5;6;8;53mtext", false);
        assert_eq!(p.lines[0].chunks[0].flags, 0);
        assert_eq!(plain("\u{1b}[5;6;8mtext"), ["text"]);
    }

    #[test]
    fn text_in_the_background_colour_is_shown_plain() {
        let p = parse("\u{1b}[31;41mhidden", false);
        let c = &p.lines[0].chunks[0];
        assert_eq!((c.fg, c.bg), (None, Some(1)));
    }

    #[test]
    fn other_sequences_are_eaten() {
        assert_eq!(plain("a\u{1b}[2Jb\u{1b}[10;5Hc\u{1b}[?25lx"), ["abcx"]);
        // OSC 52 (буфер обмена) и OSC 8 (ссылки): остаётся только видимый текст.
        assert_eq!(plain("\u{1b}]52;c;SGVsbG8=\u{7}done"), ["done"]);
        assert_eq!(
            plain("\u{1b}]8;;http://evil.example\u{1b}\\link\u{1b}]8;;\u{1b}\\"),
            ["link"]
        );
        assert_eq!(plain("\u{1b}Pq data\u{1b}\\z\u{1b}_apc\u{7}y"), ["zy"]);
        assert_eq!(plain("x\u{1b}7y\u{1b}(Bz"), ["xyz"]);
    }

    #[test]
    fn c1_controls_are_eaten_including_a_c1_csi() {
        assert_eq!(plain("a\u{9b}31mb\u{85}c\u{9d}0;title\u{9c}d"), ["abcd"]);
        let p = parse("\u{9b}31mred", false);
        assert_eq!(p.lines[0].chunks[0].fg, Some(1));
    }

    #[test]
    fn an_unterminated_sequence_stops_at_the_end_of_the_line() {
        assert_eq!(plain("a\u{1b}]0;never closed\nnext"), ["a", "next"]);
        assert_eq!(plain("a\u{1b}[31\nnext"), ["a", "next"]);
        assert_eq!(plain("a\u{1b}"), ["a"]);
        let long = format!("\u{1b}]0;{}tail", "x".repeat(MAX_STRING_SEQ + 10));
        assert!(!plain(&long)[0].contains("tail") || plain(&long)[0].len() < long.len());
    }

    #[test]
    fn direction_marks_are_shown_not_applied() {
        assert_eq!(plain("a\u{202e}b"), ["a<U+202E>b"]);
        assert_eq!(plain("👨\u{200d}👩\u{fe0f}"), ["👨\u{200d}👩\u{fe0f}"]);
        assert_eq!(plain("\u{feff}first"), ["first"]);
    }

    #[test]
    fn long_lines_and_long_logs_are_cut_with_a_mark() {
        let p = parse(&"x".repeat(MAX_LINE_CHARS + 50), false);
        assert!(p.lines[0].cut);
        assert_eq!(p.lines[0].chunks[0].text.chars().count(), MAX_LINE_CHARS);
        let many: String = (0..MAX_LINES + 5).map(|n| format!("{n}\n")).collect();
        let p = parse(&many, false);
        assert!(p.truncated);
        assert_eq!(p.lines.len(), MAX_LINES);
        assert_eq!(
            p.lines.last().unwrap().chunks[0].text,
            (MAX_LINES + 4).to_string()
        );
    }

    #[test]
    fn a_cut_head_drops_the_partial_first_line() {
        let p = parse_bytes(b"partial\nwhole\n", true);
        assert!(p.truncated);
        assert_eq!(text_of(&p), ["whole"]);
    }

    /// Сторожевой: на выходе нет ESC, C1 и C0 кроме `\t`, а каждый обычный
    /// знак вне последовательностей сохранён.
    #[test]
    fn nothing_dangerous_comes_out_of_any_input() {
        let alphabet: Vec<char> = "\u{1b}[]\\;:0123456789mABCHJ?PX_^\u{7}\u{8}\u{7f}\r\n\t \u{9b}\u{9d}\u{9c}\u{85}\u{202e}\u{200b}éя"
            .chars()
            .collect();
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..3000 {
            let len = {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 33) % 80
            };
            let mut input = String::new();
            for _ in 0..len {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                input.push(alphabet[(seed >> 33) as usize % alphabet.len()]);
            }
            let p = parse(&input, false);
            for line in &p.lines {
                for chunk in &line.chunks {
                    for c in chunk.text.chars() {
                        assert!(
                            c == '\t' || !c.is_control(),
                            "управляющий знак {:?} в выводе для {input:?}",
                            c
                        );
                        assert!(c != '\u{202e}' && c != '\u{200b}', "невидимый знак");
                    }
                    assert!(chunk.fg.map_or(true, |n| n < 16) && chunk.bg.map_or(true, |n| n < 16));
                }
            }
        }
        // Обычные знаки не теряются: буквы между последовательностями на месте.
        assert_eq!(
            plain("\u{1b}[1mA\u{1b}[0m\u{1b}]0;t\u{7}B\u{1b}[2KC"),
            ["ABC"]
        );
    }

    #[test]
    fn a_log_of_endless_colour_changes_loses_styling_instead_of_growing() {
        // Строка режется на MAX_LINE_CHARS знаков, поэтому цветных слов кладём
        // по 500 на строку (1000 знаков) и строк столько, чтобы перешагнуть предел.
        const PER_LINE: usize = 500;
        let lines = MAX_STYLED_CHUNKS / PER_LINE + 10;
        let mut raw = String::new();
        for _ in 0..lines {
            for i in 0..PER_LINE {
                // Цвет меняется на каждом слове: слитых кусков не получится.
                raw.push_str(&format!("\u{1b}[3{}mw ", 1 + i % 2));
            }
            raw.push('\n');
        }
        let p = parse(&raw, false);
        assert!(p.unstyled);
        let total: usize = p.lines.iter().map(|l| l.chunks.len()).sum();
        assert!(total <= MAX_STYLED_CHUNKS + lines, "{total}");
        // Текст не потерян.
        let words: usize = p
            .lines
            .iter()
            .flat_map(|l| l.chunks.iter())
            .map(|c| c.text.matches('w').count())
            .sum();
        assert_eq!(words, lines * PER_LINE);
        assert!(!parse("\u{1b}[31mred\n", false).unstyled);
    }
}
