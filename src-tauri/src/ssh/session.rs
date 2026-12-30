use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// Команды, которые UI шлёт активной сессии (через mpsc).
/// Пароль `sudo` на пути от интерфейса к каналу.
///
/// Свой тип, а не `String`: `SessionCmd` выводит `Debug`, и пароль, попавший в
/// журнал по неосторожности, остался бы там навсегда. Здесь `Debug` молчит, а
/// память затирается, когда пароль больше не нужен.
pub struct SudoPassword(zeroize::Zeroizing<String>);

impl SudoPassword {
    pub fn new(password: String) -> Self {
        SudoPassword(zeroize::Zeroizing::new(password))
    }

    /// Строка для stdin `sudo -S`: пароль и перевод строки.
    pub fn stdin_line(&self) -> zeroize::Zeroizing<Vec<u8>> {
        let mut line = Vec::with_capacity(self.0.len() + 1);
        line.extend_from_slice(self.0.as_bytes());
        line.push(b'\n');
        zeroize::Zeroizing::new(line)
    }
}

impl std::fmt::Debug for SudoPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SudoPassword(***)")
    }
}

#[derive(Debug)]
pub enum SessionCmd {
    /// Послать данные в stdin SSH-канала.
    Send(Vec<u8>),
    /// Изменить размер PTY.
    Resize { cols: u32, rows: u32 },
    /// Корректно закрыть сессию.
    Disconnect,
    /// Открыть дополнительный канал с подсистемой `sftp` (#120).
    ///
    /// Идёт через тот же mpsc, потому что `russh::client::Handle` не `Clone` и
    /// живёт внутри задачи сессии — снаружи к нему не достучаться. Задача
    /// открывает канал и отдаёт его обратно по oneshot; SFTP-рукопожатие и
    /// дальнейшие операции происходят уже вне цикла терминала, чтобы не
    /// блокировать ввод-вывод шелла.
    OpenSftp {
        responder: oneshot::Sender<Result<russh::Channel<russh::client::Msg>, String>>,
    },
    /// Открыть канал, в котором от имени root работает `sftp-server` (#262).
    ///
    /// Всё, что умеет обычный SFTP (список, передачи, правка), после этого
    /// работает с правами root: другого пути дать SFTP файлы root нет, сам
    /// `sftp` под `sudo` не запустить. `password` — пароль `sudo`, если
    /// `NOPASSWD` нет; он уходит в stdin канала одной строкой и нигде не
    /// сохраняется.
    OpenRootSftp {
        command: String,
        password: Option<SudoPassword>,
        responder: oneshot::Sender<Result<russh::Channel<russh::client::Msg>, String>>,
    },
    /// Выполнить одну команду и вернуть результат (#200, доступ агента).
    ///
    /// Отдельно от терминала намеренно. Интерактивный шелл отдаёт поток
    /// вперемешку с приглашениями и управляющими последовательностями —
    /// разобрать оттуда «где закончился вывод и каков код возврата» можно
    /// только угадыванием. Отдельный канал с `exec` даёт и то, и другое
    /// точно, потому что так устроен сам протокол.
    Exec {
        command: String,
        /// Сколько ждать эту команду и что делать, если не дождались.
        ///
        /// Своё значение на каждый вызов, а не общая константа: читающей
        /// команде хватает секунд, а шагу плана — `docker build`, миграции,
        /// `apt upgrade` — нужны минуты. Общий предел в 30 секунд обрывал
        /// такой шаг **посреди изменения** (#213).
        limit: ExecLimit,
        responder: oneshot::Sender<Result<ExecResult, String>>,
    },
    /// Выполнить команду, подав ей данные на вход, и закрыть вход (К5 «Защиты»:
    /// скрипт идёт на `/bin/sh -s`, перед ним — пароль sudo). Данные затираются
    /// после отправки. Всё остальное — как у `Exec`.
    ExecScript {
        command: String,
        stdin: zeroize::Zeroizing<Vec<u8>>,
        limit: ExecLimit,
        responder: oneshot::Sender<Result<ExecResult, String>>,
    },
    /// Открыть `direct-tcpip` канал до `host:port` со стороны сервера (#130).
    ///
    /// Как и `OpenSftp`, идёт через mpsc, потому что `Handle` живёт внутри
    /// задачи сессии. Каждое новое соединение к проброшенному порту просит
    /// отдельный канал.
    OpenDirectTcpip {
        host: String,
        port: u32,
        originator_host: String,
        originator_port: u32,
        responder: oneshot::Sender<Result<russh::Channel<russh::client::Msg>, String>>,
    },
    /// Попросить сервер слушать порт у себя — remote-проброс, `ssh -R` (#130a).
    ///
    /// Возвращает фактический порт: при запросе нулевого его выбирает сервер.
    RequestRemoteForward {
        address: String,
        port: u32,
        responder: oneshot::Sender<Result<u32, String>>,
    },
    /// Снять remote-проброс.
    CancelRemoteForward { address: String, port: u32 },
    /// Начать запись сессии в файл (#144). Возвращает путь к файлу.
    ///
    /// Идёт через ту же очередь, что и остальное: писать умеет только задача
    /// сессии — именно она видит поток вывода.
    StartRecording {
        responder: oneshot::Sender<Result<String, String>>,
    },
    /// Остановить запись. Возвращает путь к закрытому файлу.
    StopRecording {
        responder: oneshot::Sender<Result<String, String>>,
    },
    /// Измерить задержку до сервера, миллисекунды (#229).
    ///
    /// Мерим открытием и закрытием пустого канала: подтверждение приходит
    /// от сервера, то есть это настоящий круг туда и обратно. `send_keepalive`
    /// для этого не годится — он только отправляет запрос и ответа не ждёт.
    Latency {
        responder: oneshot::Sender<Result<u64, String>>,
    },
}

/// Статус, который мы отдаём UI событием `session:status`.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionStatus {
    Connecting,
    Authenticating,
    PtyOpening,
    Connected,
    Disconnecting,
    Closed,
    Failed,
}

impl SessionStatus {
    /// Сессия открыта или открывается.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Authenticating | Self::PtyOpening | Self::Connected
        )
    }
}

/// Почему сессия закрылась (поле `reason` у статуса `CLOSED`). По нему окно
/// решает, переподключаться ли: человека и завершившуюся оболочку не
/// догоняем, обрыв — лечим.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    /// Человек попросил отключение.
    Person,
    /// Оболочка или канал завершились сами (`exit`, Ctrl+D).
    Shell,
    /// Связь оборвалась или причина неизвестна.
    Lost,
}

/// События в сторону UI. Сериализуются как Tauri-payload по тегу `event`.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    #[serde(rename_all = "camelCase")]
    Status {
        session_id: Uuid,
        status: SessionStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Только у `CLOSED`.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<CloseReason>,
    },
    #[serde(rename_all = "camelCase")]
    Data { session_id: Uuid, chunk: Vec<u8> },
    #[serde(rename_all = "camelCase")]
    Closed {
        session_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<u32>,
    },
}

/// Хэндл сессии, хранится в `SshManager`.
pub struct SessionHandle {
    pub host_id: i64,
    /// Соединение только для файлов (экран SFTP): без терминала и оболочки.
    /// Во вкладки и в список «активных сессий» не попадает.
    pub files_only: bool,
    /// Открыл агент или сама программа: вкладки у такого соединения нет.
    pub background: bool,
    pub status: SessionStatus,
    /// Куда и кем подключились на самом деле (запись хоста потом могут править).
    pub address: String,
    pub user: String,
    /// Чем вошли на целевой сервер; `None`, пока вход не завершён. Это знает
    /// ядро, а не сервер (#321, К2).
    pub login: Option<super::login_method::LoginMethod>,
    pub cmd_tx: mpsc::Sender<SessionCmd>,
}

/// Результат одиночного выполнения команды.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    /// Код возврата. `None` — команду прервал сигнал, а не завершение.
    pub exit_code: Option<u32>,
    /// Вывод обрезан по пределу: команда напечатала больше, чем разумно
    /// передавать целиком.
    pub truncated: bool,
    /// Команду остановили по времени, а не она завершилась сама (#218).
    ///
    /// Для наблюдения за выводом это нормальный исход, и отличать его надо:
    /// без этой отметки `exit_code: null` читается как «что-то пошло не так».
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stopped_by_time: bool,
}

/// Что делать, если команда не уложилась в отведённое время.
///
/// Разница принципиальная. Обычную команду, которая не закончилась, нельзя
/// считать выполненной: её результат неизвестен, и отдавать половину вывода
/// как ответ — значит соврать. А наблюдение за выводом (#218) и **не должно**
/// заканчиваться само: `journalctl -f` смотрят сколько нужно и отпускают, и
/// собранное за это время — как раз то, за чем смотрели.
#[derive(Debug, Clone, Copy)]
pub enum ExecLimit {
    /// Не уложилась — ошибка.
    Fail(std::time::Duration),
    /// Не уложилась — отдать собранное.
    Collect(std::time::Duration),
    /// Шаг подтверждённого плана: не уложился — ошибка, как у `Fail`, но на
    /// пределе вывода канал не закрывается, команда дочитывается до конца
    /// (лишний вывод отбрасывается). Закрытый канал убил бы `tar`, `rsync` или
    /// `docker build` сигналом посреди изменения.
    Step(std::time::Duration),
}

impl ExecLimit {
    pub fn duration(&self) -> std::time::Duration {
        match self {
            ExecLimit::Fail(d) | ExecLimit::Collect(d) | ExecLimit::Step(d) => *d,
        }
    }

    /// Закрывать ли канал, когда вывод дошёл до предела. Только у читающих
    /// команд и аудита: им незачем слушать дальше. Шаг плана дочитывается.
    pub fn closes_on_output_limit(&self) -> bool {
        !matches!(self, ExecLimit::Step(_))
    }
}

#[cfg(test)]
mod sudo_password_tests {
    use super::*;

    /// Пароль не должен попасть в журнал через `Debug` команды сессии.
    #[test]
    fn the_sudo_password_never_shows_up_in_debug_output() {
        let secret = SudoPassword::new("hunter2-секрет".to_string());
        assert!(!format!("{secret:?}").contains("hunter2"));
        assert_eq!(&secret.stdin_line()[..], "hunter2-секрет\n".as_bytes());
    }
}

#[cfg(test)]
mod exec_limit_tests {
    use super::*;

    /// Шаг плана на пределе вывода не закрывается, чтение и аудит — закрываются.
    #[test]
    fn only_a_plan_step_reads_to_the_end() {
        let d = std::time::Duration::from_secs(1);
        assert!(ExecLimit::Fail(d).closes_on_output_limit());
        assert!(ExecLimit::Collect(d).closes_on_output_limit());
        assert!(!ExecLimit::Step(d).closes_on_output_limit());
    }
}
