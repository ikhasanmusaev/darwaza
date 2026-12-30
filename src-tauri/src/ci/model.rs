//! Нормализованная модель: окно не знает, чьё это API.

use serde::Serialize;

/// Сколько знаков чужой строки (заголовок коммита, имя workflow) показываем.
const TEXT_MAX_CHARS: usize = 200;

/// Очистить строку из ответа API: управляющие и невидимые знаки (в том числе
/// переопределяющие направление текста) заменяются на `?`, длина обрезается.
/// Строка недоверенная: заголовок коммита пишет кто угодно.
pub fn clean(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(TEXT_MAX_CHARS)
        .map(|c| {
            // Невидимые знаки — тот же список, что у окна плана агента.
            if c.is_control() || crate::agent::is_invisible(c) {
                '?'
            } else {
                c
            }
        })
        .collect();
    // Переводы строки уже заменены на `?`; края без пробелов.
    out = out.trim().to_string();
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Queued,
    Running,
    Success,
    Failed,
    Cancelled,
    Skipped,
    /// Ждёт решения человека (одобрение окружения, ручной шаг).
    Manual,
    Unknown,
}

/// Причина, по которой списка запусков нет. Не ошибка команды, а состояние.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    NoToken,
    Forbidden,
    TokenRejected,
    NotFound,
    Offline,
    RateLimited,
    /// Сервер ответил перенаправлением (хост — в `problem_host`).
    Redirected,
    /// Репозиторий переименован или перенесён: GitHub отвечает 301 на тот же адрес.
    Renamed,
    /// Сертификат сервера не принят системным хранилищем.
    Certificate,
    /// Хранилище секретов под мастер-паролем заблокировано.
    Locked,
    /// Действие не подходит состоянию запуска (409): уже идёт, уже закончен.
    Conflict,
    /// Сервис отказался принять ввод (422): нет `workflow_dispatch`, нет ветки.
    Unprocessable,
    /// Лог больше предела чтения (64 МиБ): целиком его не показать.
    TooLarge,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRun {
    pub id: String,
    /// Номер запуска, который человек видит в интерфейсе сервиса (`#123`).
    pub number: Option<i64>,
    pub name: String,
    pub status: RunStatus,
    pub branch: String,
    pub sha: String,
    pub title: String,
    pub actor: String,
    /// Секунды Unix.
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Только `https://github.com/…`, иначе `None`.
    pub url: Option<String>,
    /// Запуск из чужого форка: `owner/name` репозитория, откуда пришёл код.
    /// Такой запуск запускает чужой человек, и его итог не про наш сервер:
    /// в «последний статус» и уведомления он не входит.
    pub fork: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiJob {
    pub id: String,
    pub name: String,
    pub status: RunStatus,
}

/// Шаг задания: название и состояние (для идущего задания лога ещё нет).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiStep {
    pub name: String,
    pub status: RunStatus,
}

/// Ответ `ci_runs`: список либо причина, по которой его нет.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsResult {
    pub runs: Vec<CiRun>,
    pub fetched_at: i64,
    pub problem: Option<Problem>,
    /// Для `redirected`: хост, куда отправляет сервер (очищенный, строчными).
    pub problem_host: Option<String>,
    /// Когда можно повторить (секунды Unix), если упёрлись в лимит.
    pub retry_at: Option<i64>,
}

/// `owner/name` по строгому шаблону GitHub: только буквы, цифры, `-`, `_`, `.`;
/// в адрес запроса попадают только эти две части.
pub fn parse_repo(text: &str) -> Option<(&str, &str)> {
    let (owner, name) = text.split_once('/')?;
    let ok = |part: &str, max: usize| {
        !part.is_empty()
            && part.len() <= max
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (ok(owner, 39) && ok(name, 100)).then_some((owner, name))
}

/// Ветка: то, что допускает `git check-ref-format` в разумном подмножестве.
pub fn branch_ok(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 200
        && !text.starts_with('/')
        && !text.contains("..")
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// Имя файла workflow (`ci.yml`) без каталога или его номер.
pub fn workflow_ok(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('.')
        && text.len() <= 100
        && !text.contains("..")
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Ссылка для окна: только страницы GitHub.
pub fn safe_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://github.com/")?;
    let ok = !rest.is_empty()
        && url.len() <= 300
        && url
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'`'));
    ok.then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_text_is_cleaned_and_cut() {
        assert_eq!(clean("fix\u{202e}evil\nnext"), "fix?evil?next");
        assert_eq!(clean(&"я".repeat(500)).chars().count(), TEXT_MAX_CHARS);
    }

    #[test]
    fn the_repository_name_is_strict() {
        assert_eq!(parse_repo("octo/cat.rs"), Some(("octo", "cat.rs")));
        for bad in [
            "", "octo", "octo/", "/cat", "a/b/c", "a/..", "../b", "o o/cat", "o/ca?t", "o/c#t",
            "o%2f/x",
        ] {
            assert_eq!(parse_repo(bad), None, "{bad}");
        }
    }

    #[test]
    fn branch_and_workflow_have_no_surprises() {
        assert!(branch_ok("feature/x-1"));
        assert!(!branch_ok("a..b") && !branch_ok("a b") && !branch_ok("a?b=c"));
        assert!(workflow_ok("ci.yml") && !workflow_ok("../x") && !workflow_ok("a/b"));
    }

    #[test]
    fn only_github_pages_are_links() {
        assert!(safe_url("https://github.com/o/r/actions/runs/1").is_some());
        for bad in [
            "http://github.com/o/r",
            "https://github.com.evil.example/x",
            "https://evil.example/github.com/",
            "javascript:alert(1)",
            "https://github.com/",
            "https://github.com/a b",
        ] {
            assert!(safe_url(bad).is_none(), "{bad}");
        }
    }
}
