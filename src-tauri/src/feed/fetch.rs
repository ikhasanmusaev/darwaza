//! Скачивание ленты. Один адрес, только https, без перенаправлений, без cookie
//! и без заголовков с данными о машине и версии программы.

use super::format::MAX_BYTES;
use std::time::Duration;

/// Единственный адрес, по которому программа ходит за лентой.
pub const FEED_URL: &str = "https://darwaza.uz/feed/threats-v1.txt";
const TIMEOUT: Duration = Duration::from_secs(30);
/// Общий для всех пользователей: ни версии, ни идентификаторов.
const USER_AGENT: &str = "Darwaza";

#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Body {
        bytes: Vec<u8>,
        /// Заголовок `Last-Modified` ровно как прислал сервер.
        last_modified: Option<String>,
    },
}

/// Почему не скачалось. Коды идут в журнал.
#[derive(Debug, PartialEq, Eq)]
pub enum FetchError {
    /// В сборке нет открытых ключей: проверить ленту нечем, запроса не было.
    NoKeys,
    Network,
    Status(u16),
    Redirect,
    /// Сжатый ответ: лента отдаётся как есть, сжатие запрещено.
    Encoded,
    TooBig,
}

impl FetchError {
    pub fn code(&self) -> String {
        match self {
            FetchError::NoKeys => "no_keys".into(),
            FetchError::Network => "network".into(),
            FetchError::Status(code) => format!("status_{code}"),
            FetchError::Redirect => "redirect".into(),
            FetchError::Encoded => "encoded".into(),
            FetchError::TooBig => "too_big".into(),
        }
    }
}

/// Значение `Last-Modified` берём только таким, какое можно вернуть обратно
/// в `If-Modified-Since` без изменений: печатные ASCII, не длиннее 64 знаков.
pub fn clean_http_date(value: &str) -> Option<String> {
    let ok = !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| (0x20..0x7f).contains(&b));
    ok.then(|| value.to_string())
}

fn client() -> Result<reqwest::Client, FetchError> {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| FetchError::Network)
}

/// Скачать ленту. `since` — `Last-Modified` прежнего ответа, дословно.
pub async fn download(since: Option<&str>) -> Result<Fetched, FetchError> {
    if !super::has_keys() {
        return Err(FetchError::NoKeys);
    }
    let mut request = client()?
        .get(FEED_URL)
        // Сжатие запрещено: предел размера считается по тем байтам, что в памяти.
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    if let Some(date) = since.and_then(clean_http_date) {
        request = request.header(reqwest::header::IF_MODIFIED_SINCE, date);
    }
    let mut response = request.send().await.map_err(|_| FetchError::Network)?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(Fetched::NotModified);
    }
    if status.is_redirection() {
        return Err(FetchError::Redirect);
    }
    if !status.is_success() {
        return Err(FetchError::Status(status.as_u16()));
    }
    let encoded = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"));
    if encoded {
        return Err(FetchError::Encoded);
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err(FetchError::TooBig);
    }
    let last_modified = response
        .headers()
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .and_then(clean_http_date);
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(FetchError::TooBig);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Fetched::Body {
        bytes,
        last_modified,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_https_on_our_own_site() {
        assert!(FEED_URL.starts_with("https://darwaza.uz/feed/"));
    }

    #[test]
    fn last_modified_goes_back_verbatim_or_not_at_all() {
        let date = "Wed, 21 Oct 2026 07:28:00 GMT";
        assert_eq!(clean_http_date(date).as_deref(), Some(date));
        assert_eq!(clean_http_date(""), None);
        assert_eq!(clean_http_date("a\r\nb: c"), None);
        assert_eq!(clean_http_date("дата"), None);
        assert_eq!(clean_http_date(&"a".repeat(65)), None);
    }

    #[test]
    fn the_user_agent_carries_no_version() {
        assert!(!USER_AGENT.chars().any(|c| c.is_ascii_digit() || c == '/'));
    }
}
