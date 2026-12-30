//! Тексты системных уведомлений на шести языках (#319).
//!
//! Язык — настройка `app.locale`, которую окно записывает при запуске и при
//! смене языка (источник — `src/i18n.ts`). Не записана или незнакома — `en`.
//! Тексты — `&'static str`: собрать их из данных агента на лету по типу нельзя.
//! Слова «Подтвердить» и «Отклонить» взяты из `agent.approve` / `agent.reject`
//! локалей окна и должны с ними совпадать.

/// Ключ настройки языка интерфейса.
pub const KEY_LOCALE: &str = "app.locale";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Ru,
    Uz,
    Kk,
    Ky,
    Tr,
}

pub struct Texts {
    /// Постоянное уведомление «ждёт решения».
    pub waiting: &'static str,
    /// Задача из очереди стартовала.
    pub started: &'static str,
    /// Агент заменил программу.
    pub replaced: &'static str,
    pub open: &'static str,
    pub approve: &'static str,
    pub reject: &'static str,
    /// Приставка у подтверждаемого запроса, который встанет в очередь.
    pub queued: &'static str,
    /// Приставка у замысла агента, процитированного в уведомлении.
    pub asks: &'static str,
    /// Постоянные тексты событий окна (`attention_event`): без имён, путей и ошибок.
    pub transfer_failed: &'static str,
    pub recording_stopped: &'static str,
    pub session_lost: &'static str,
    pub sync_problem: &'static str,
    pub file_edit_conflict: &'static str,
    /// Сверка «Следов» нашла изменения на сервере.
    pub traces_found: &'static str,
    pub feed_found: &'static str,
    /// Сборка в CI закончилась: без имён сервера, репозитория и ветки —
    /// уведомление видно на заблокированном экране.
    pub ci_failed: &'static str,
    pub ci_done: &'static str,
}

impl Lang {
    pub fn parse(code: &str) -> Self {
        match code.trim() {
            "ru" => Self::Ru,
            "uz" => Self::Uz,
            "kk" => Self::Kk,
            "ky" => Self::Ky,
            "tr" => Self::Tr,
            _ => Self::En,
        }
    }

    pub fn texts(self) -> &'static Texts {
        match self {
            Self::En => &EN,
            Self::Ru => &RU,
            Self::Uz => &UZ,
            Self::Kk => &KK,
            Self::Ky => &KY,
            Self::Tr => &TR,
        }
    }
}

static REMEMBERED: std::sync::Mutex<Option<Lang>> = std::sync::Mutex::new(None);

/// Язык, прочитанный в последний раз: уведомлению, которое показывает
/// блокирующий поток, база недоступна, а подпись кнопки нужна на языке окна.
pub fn remembered() -> Lang {
    REMEMBERED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_default()
}

/// Язык интерфейса из настроек.
pub async fn lang(db: &sqlx::SqlitePool) -> Lang {
    let value = read_lang(db).await;
    *REMEMBERED.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
    value
}

async fn read_lang(db: &sqlx::SqlitePool) -> Lang {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(KEY_LOCALE)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .map(|code| Lang::parse(&code))
        .unwrap_or_default()
}

pub const EN: Texts = Texts {
    waiting: "Darwaza is waiting for your decision",
    started: "Darwaza started an agent task you approved earlier",
    replaced: "The agent replaced the Darwaza program. The new build takes effect after a restart",
    open: "Open",
    approve: "Approve",
    reject: "Reject",
    queued: "queued: ",
    asks: "Agent asks: ",
    transfer_failed: "A file transfer failed",
    recording_stopped: "A session recording stopped",
    session_lost: "A server connection was lost",
    sync_problem: "Synchronization needs your attention",
    file_edit_conflict: "A file you are editing changed on the server",
    traces_found: "Darwaza found changes on a server since its last check",
    feed_found: "Darwaza found new matches with the threat feed on a server",
    ci_failed: "A CI build failed",
    ci_done: "A CI build finished",
};

pub const RU: Texts = Texts {
    waiting: "Darwaza ждёт вашего решения",
    started: "Darwaza запустила подтверждённую ранее задачу агента",
    replaced: "Агент заменил программу Darwaza. Новая сборка начнёт работать после перезапуска",
    open: "Открыть",
    approve: "Подтвердить",
    reject: "Отклонить",
    queued: "в очередь: ",
    asks: "Агент просит: ",
    transfer_failed: "Передача файла не удалась",
    recording_stopped: "Запись сеанса остановилась",
    session_lost: "Соединение с сервером потеряно",
    sync_problem: "Синхронизация требует вашего внимания",
    file_edit_conflict: "Файл, который вы правите, изменился на сервере",
    traces_found: "Darwaza нашла на сервере изменения с прошлой проверки",
    feed_found: "Darwaza нашла на сервере новые совпадения с лентой угроз",
    ci_failed: "Сборка в CI завершилась с ошибкой",
    ci_done: "Сборка в CI завершилась",
};

pub const UZ: Texts = Texts {
    waiting: "Darwaza qaroringizni kutmoqda",
    started: "Darwaza avval tasdiqlangan agent vazifasini ishga tushirdi",
    replaced:
        "Agent Darwaza dasturini almashtirdi. Yangi nashr qayta ishga tushirilgandan keyin ishlaydi",
    open: "Ochish",
    approve: "Tasdiqlash",
    reject: "Rad etish",
    queued: "navbatga: ",
    asks: "Agent so'ramoqda: ",
    transfer_failed: "Fayl uzatish muvaffaqiyatsiz tugadi",
    recording_stopped: "Seans yozuvi to'xtadi",
    session_lost: "Server bilan aloqa uzildi",
    sync_problem: "Sinxronlash e'tiboringizni talab qiladi",
    file_edit_conflict: "Siz tahrirlayotgan fayl serverda o'zgardi",
    traces_found: "Darwaza serverda oxirgi tekshiruvdan keyingi o'zgarishlarni topdi",
    feed_found: "Darwaza serverda tahdidlar tasmasi bilan yangi mos kelishlarni topdi",
    ci_failed: "CI’dagi yig‘ish xato bilan tugadi",
    ci_done: "CI’dagi yig‘ish tugadi",
};

pub const KK: Texts = Texts {
    waiting: "Darwaza сіздің шешіміңізді күтуде",
    started: "Darwaza бұрын расталған агент тапсырмасын іске қосты",
    replaced:
        "Агент Darwaza бағдарламасын ауыстырды. Жаңа жинақ қайта іске қосқаннан кейін жұмыс істейді",
    open: "Ашу",
    approve: "Растау",
    reject: "Бас тарту",
    queued: "кезекке: ",
    asks: "Агент сұрайды: ",
    transfer_failed: "Файл жіберу сәтсіз аяқталды",
    recording_stopped: "Сеанс жазбасы тоқтады",
    session_lost: "Сервермен байланыс үзілді",
    sync_problem: "Синхрондау сіздің назарыңызды қажет етеді",
    file_edit_conflict: "Сіз өңдеп жатқан файл серверде өзгерді",
    traces_found: "Darwaza серверден соңғы тексеруден бергі өзгерістерді тапты",
    feed_found: "Darwaza серверде қауіптер таспасымен жаңа сәйкестіктер тапты",
    ci_failed: "CI құрастыруы қатемен аяқталды",
    ci_done: "CI құрастыруы аяқталды",
};

pub const KY: Texts = Texts {
    waiting: "Darwaza сиздин чечимиңизди күтүүдө",
    started: "Darwaza мурда ырасталган агент тапшырмасын иштетти",
    replaced: "Агент Darwaza программасын алмаштырды. Жаңы курама кайра иштеткенден кийин иштейт",
    open: "Ачуу",
    approve: "Ырастоо",
    reject: "Четке кагуу",
    queued: "кезекке: ",
    asks: "Агент сурайт: ",
    transfer_failed: "Файл жөнөтүү ийгиликсиз аяктады",
    recording_stopped: "Сеанс жазуусу токтоду",
    session_lost: "Сервер менен байланыш үзүлдү",
    sync_problem: "Синхрондоштуруу сиздин көңүлүңүздү талап кылат",
    file_edit_conflict: "Сиз оңдоп жаткан файл серверде өзгөрдү",
    traces_found: "Darwaza сервердеги акыркы текшерүүдөн бери өзгөрүүлөрдү тапты",
    feed_found: "Darwaza серверде коркунучтар тасмасы менен жаңы дал келүүлөрдү тапты",
    ci_failed: "CI жыйноосу ката менен аяктады",
    ci_done: "CI жыйноосу аяктады",
};

pub const TR: Texts = Texts {
    waiting: "Darwaza kararınızı bekliyor",
    started: "Darwaza daha önce onayladığınız bir ajan görevini başlattı",
    replaced: "Ajan Darwaza programını değiştirdi. Yeni sürüm yeniden başlatmadan sonra çalışır",
    open: "Aç",
    approve: "Onayla",
    reject: "Reddet",
    queued: "kuyruğa: ",
    asks: "Ajan istiyor: ",
    transfer_failed: "Dosya aktarımı başarısız oldu",
    recording_stopped: "Oturum kaydı durdu",
    session_lost: "Sunucu bağlantısı koptu",
    sync_problem: "Eşitleme dikkatinizi gerektiriyor",
    file_edit_conflict: "Düzenlediğiniz dosya sunucuda değişti",
    traces_found: "Darwaza sunucuda son kontrolden beri değişiklikler buldu",
    feed_found: "Darwaza sunucuda tehdit akışıyla yeni eşleşmeler buldu",
    ci_failed: "CI derlemesi hatayla bitti",
    ci_done: "CI derlemesi bitti",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_missing_language_is_english() {
        assert_eq!(Lang::parse(""), Lang::En);
        assert_eq!(Lang::parse("fr"), Lang::En);
        assert_eq!(Lang::parse("ru"), Lang::Ru);
        assert_eq!(Lang::default(), Lang::En);
    }

    #[test]
    fn every_language_has_every_text() {
        for lang in [Lang::En, Lang::Ru, Lang::Uz, Lang::Kk, Lang::Ky, Lang::Tr] {
            let t = lang.texts();
            for text in [
                t.waiting, t.started, t.replaced, t.open, t.approve, t.reject, t.queued, t.asks,
                t.ci_failed, t.ci_done,
            ] {
                assert!(!text.trim().is_empty(), "{lang:?}");
            }
            assert!(
                t.waiting.chars().count() <= 60,
                "{lang:?}: тело слишком длинное"
            );
        }
    }
}
