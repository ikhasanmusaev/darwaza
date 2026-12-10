//! Просмотр файла без скачивания (#263).
//!
//! Читается только начало файла (картинка — целиком, но с пределом), и решается,
//! чем это показать: текстом, картинкой или «двоичный файл». Решение — по самим
//! байтам, а не по расширению: имя `readme` без суффикса бывает бинарником, а
//! `photo.jpg` — текстом ошибки сервера.
//!
//! Что намеренно не делается:
//! - **SVG не картинка.** Это XML со скриптами и внешними ссылками; показывается
//!   исходным текстом.
//! - **Ничего не интерпретируется.** Текст отдаётся как есть, включая
//!   управляющие последовательности: окно обязано показывать его как текст, а
//!   не как HTML.

use base64::Engine;
use serde::Serialize;

/// Сколько начала файла читаем для текста.
pub const TEXT_LIMIT: usize = 256 * 1024;
/// Картинку показываем целиком или никак: обрезанная не открывается.
pub const IMAGE_LIMIT: u64 = 4 * 1024 * 1024;
/// Сколько нужно, чтобы узнать картинку по первым байтам.
pub const MAGIC_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PreviewKind {
    Text,
    Image,
    /// Не текст и не известная картинка.
    Binary,
    /// Картинка больше предела: показывать нечем, остаётся скачать.
    TooLarge,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub kind: PreviewKind,
    /// Полный размер файла.
    pub size: u64,
    /// Тип картинки (`image/png`, …) для `Image` и `TooLarge`.
    pub mime: Option<String>,
    /// Начало файла для `Text`.
    pub text: Option<String>,
    /// Показано не всё (для `Text`).
    pub truncated: bool,
    /// Картинка целиком в base64 для `Image`.
    pub data_base64: Option<String>,
}

impl Preview {
    fn empty(kind: PreviewKind, size: u64) -> Self {
        Preview {
            kind,
            size,
            mime: None,
            text: None,
            truncated: false,
            data_base64: None,
        }
    }
}

/// Растровая картинка по первым байтам.
pub fn image_mime(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else if head.starts_with(b"BM") && head.len() >= 6 {
        Some("image/bmp")
    } else {
        None
    }
}

/// Текст ли это. `bytes` — начало файла; `cut` — файл длиннее, и последний
/// символ UTF-8 мог оказаться разрезанным пополам.
///
/// Возвращает строку или `None`, если это двоичные данные: есть нулевой байт,
/// не UTF-8 или слишком много управляющих символов.
pub fn as_text(bytes: &[u8], cut: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        // Разрезанный пополам последний символ — не признак двоичного файла.
        Err(e) if cut && e.error_len().is_none() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    let total = text.chars().count();
    let odd = text
        .chars()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c' | '\x1b'))
        .count();
    // Одна двадцатая: у настоящего текста таких символов почти нет.
    (odd * 20 <= total).then(|| text.to_string())
}

/// Собрать предпросмотр из прочитанного. `head` — не больше `TEXT_LIMIT` для
/// текста; для картинки в пределах `IMAGE_LIMIT` — весь файл.
pub fn describe(head: &[u8], size: u64) -> Preview {
    if let Some(mime) = image_mime(head) {
        if size > IMAGE_LIMIT || (head.len() as u64) < size {
            let mut p = Preview::empty(PreviewKind::TooLarge, size);
            p.mime = Some(mime.to_string());
            return p;
        }
        let mut p = Preview::empty(PreviewKind::Image, size);
        p.mime = Some(mime.to_string());
        p.data_base64 = Some(base64::engine::general_purpose::STANDARD.encode(head));
        return p;
    }
    let shown = &head[..head.len().min(TEXT_LIMIT)];
    // Размер из `stat` бывает нулевым (`/proc`), поэтому «обрезано» — это и
    // «файл длиннее прочитанного», и «прочитали ровно предел».
    let cut = (shown.len() as u64) < size || head.len() > TEXT_LIMIT;
    match as_text(shown, cut) {
        Some(text) => {
            let mut p = Preview::empty(PreviewKind::Text, size);
            p.text = Some(text);
            p.truncated = cut;
            p
        }
        None => Preview::empty(PreviewKind::Binary, size),
    }
}

/// Сколько читать из файла: картинку — целиком (в пределе), остальное — начало
/// на один байт больше предела, чтобы заметить обрезку.
pub fn bytes_to_read(magic: &[u8], size: u64) -> u64 {
    match image_mime(magic) {
        Some(_) if size <= IMAGE_LIMIT => size,
        // Слишком большая картинка: хватает начала, чтобы назвать её тип.
        Some(_) => MAGIC_LEN as u64,
        None => TEXT_LIMIT as u64 + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    #[test]
    fn images_are_recognised_by_their_bytes() {
        assert_eq!(image_mime(PNG), Some("image/png"));
        assert_eq!(image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(image_mime(b"GIF89a..."), Some("image/gif"));
        assert_eq!(image_mime(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_mime(b"<svg xmlns=...>"), None);
        assert_eq!(image_mime(b"hello"), None);
    }

    #[test]
    fn text_stays_text_and_binary_is_called_binary() {
        assert_eq!(as_text("server {\n\tlisten 80;\n}\n".as_bytes(), false).as_deref(), Some("server {\n\tlisten 80;\n}\n"));
        assert_eq!(as_text("привет мир".as_bytes(), false).as_deref(), Some("привет мир"));
        // Цветные логи — тоже текст.
        assert!(as_text(b"\x1b[31merror\x1b[0m\n", false).is_some());
        assert_eq!(as_text(b"\x7fELF\x02\x01\x01\x00\x00", false), None);
        assert_eq!(as_text(&[0xff, 0xfe, 0x41], false), None);
        assert_eq!(as_text(&[1, 2, 3, 4, 5, 6, 7, 8], false), None);
        assert_eq!(as_text(b"", false).as_deref(), Some(""));
    }

    /// Кириллица, разрезанная пределом пополам, не делает файл двоичным.
    #[test]
    fn a_character_cut_by_the_limit_is_dropped_not_fatal() {
        let bytes = "аб".as_bytes();
        assert_eq!(as_text(&bytes[..3], true).as_deref(), Some("а"));
        // А в полном файле это уже битые данные.
        assert_eq!(as_text(&bytes[..3], false), None);
    }

    #[test]
    fn a_long_text_is_cut_and_says_so() {
        let data = vec![b'a'; TEXT_LIMIT + 1];
        let p = describe(&data, 10 * TEXT_LIMIT as u64);
        assert_eq!(p.kind, PreviewKind::Text);
        assert!(p.truncated);
        assert_eq!(p.text.unwrap().len(), TEXT_LIMIT);

        let short = describe(b"ok\n", 3);
        assert!(!short.truncated);
        // `/proc`: stat говорит ноль, а читается много.
        let proc = describe(&vec![b'x'; TEXT_LIMIT + 1], 0);
        assert!(proc.truncated);
    }

    #[test]
    fn a_picture_is_shown_whole_or_not_at_all() {
        let p = describe(PNG, PNG.len() as u64);
        assert_eq!(p.kind, PreviewKind::Image);
        assert_eq!(p.mime.as_deref(), Some("image/png"));
        assert!(p.data_base64.is_some() && p.text.is_none());

        let big = describe(PNG, IMAGE_LIMIT + 1);
        assert_eq!(big.kind, PreviewKind::TooLarge);
        assert!(big.data_base64.is_none());
        // Прочитано не всё — не картинка, а «слишком большая».
        let partial = describe(PNG, 1000);
        assert_eq!(partial.kind, PreviewKind::TooLarge);
    }

    #[test]
    fn the_amount_read_depends_on_what_the_file_is() {
        assert_eq!(bytes_to_read(PNG, 2000), 2000);
        assert_eq!(bytes_to_read(PNG, IMAGE_LIMIT + 5), MAGIC_LEN as u64);
        assert_eq!(bytes_to_read(b"#!/bin/sh", 10), TEXT_LIMIT as u64 + 1);
    }
}
