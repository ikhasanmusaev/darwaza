//! Быстрое чтение файла по SFTP (конвейер запросов).
//!
//! `russh_sftp::client::fs::File` читает **по одному запросу за раз**: послал
//! чтение, дождался ответа, послал следующее. На каждые 32 КиБ — полный
//! круговой путь до сервера (RTT). При RTT в 400 мс это 75 КиБ/с, сколько бы
//! ни давал канал, а обычный `ssh` до того же сервера летает. OpenSSH `sftp`
//! держит в полёте 64 запроса — и скорость упирается в канал, а не в задержку.
//!
//! Здесь то же достигается иначе: файл открывается несколько раз (по
//! дескриптору на «работника»), каждый читает свои блоки по смещению, а
//! читатель отдаёт блоки **по порядку**. Снаружи это обычный `AsyncRead`, так
//! что любой цикл «прочитал — записал» ускоряется заменой одной строки.
//! Записи конвейеризует сама библиотека (до `max_concurrent_writes`).
//!
//! Что соблюдается:
//! - **Порядок.** Блоки приходят как попало, отдаются по номерам.
//! - **Предел вперёд.** Работники не уходят дальше `MAX_AHEAD` блоков от
//!   читателя: медленный получатель не раздувает память.
//! - **Конец файла** — по короткому блоку; размер из `stat` только подсказка.
//! - **Остановка.** Закрыли читателя — работники сворачиваются, дескрипторы
//!   закрываются.
//! - **Мало данных — без затей.** Файлы до `MIN_PARALLEL` читаются обычно.

use russh_sftp::client::{fs::File, SftpSession};
use std::collections::BTreeMap;
use std::future::Future;
use std::io::SeekFrom;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinHandle;

/// Размер блока: столько сервер OpenSSH отдаёт за один ответ.
pub const BLOCK: usize = 64 * 1024;
/// Сколько дескрипторов (запросов в полёте) держим. Окно — `WORKERS * BLOCK`
/// (1,5 МиБ при 24): у OpenSSH `sftp` 2 МиБ. Лимит дескрипторов у
/// `sftp-server` по умолчанию 100, так что запас есть.
pub const WORKERS: usize = 24;
/// Ниже этого размера конвейер не нужен: открытие дескрипторов дороже выигрыша.
pub const MIN_PARALLEL: u64 = 512 * 1024;
/// На сколько блоков работники могут уйти вперёд читателя.
const MAX_AHEAD: usize = WORKERS * 2;

/// Источник блоков по смещению. Вынесен, чтобы порядок и остановку можно было
/// проверить без сервера.
#[async_trait::async_trait]
pub trait BlockSource: Send + 'static {
    /// Прочитать до `BLOCK` байт с `offset`. Короче `BLOCK` — файл кончился.
    async fn read_block(&mut self, offset: u64) -> Result<Vec<u8>, String>;
}

#[async_trait::async_trait]
impl BlockSource for File {
    async fn read_block(&mut self, offset: u64) -> Result<Vec<u8>, String> {
        self.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; BLOCK];
        let mut filled = 0;
        // Сервер вправе ответить меньше запрошенного — дочитываем до блока.
        while filled < BLOCK {
            let n = self
                .read(&mut buf[filled..])
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(buf)
    }
}

type Delivery = (u64, Result<Vec<u8>, String>);

/// Читатель блоков из нескольких источников, отдающий их по порядку.
pub struct Pipelined {
    rx: mpsc::Receiver<Delivery>,
    /// Пришло не по порядку.
    pending: BTreeMap<u64, Vec<u8>>,
    /// Какой блок отдаём следующим.
    want: u64,
    total_blocks: u64,
    current: Vec<u8>,
    pos: usize,
    /// Предыдущий блок был коротким — после него конец.
    ended: bool,
    ahead: Arc<Semaphore>,
    tasks: Vec<JoinHandle<()>>,
    /// Для журнала: сколько работников, сколько отдано, как долго.
    workers: usize,
    delivered: u64,
    started: std::time::Instant,
    /// Суммарное время ответов на блоки (мкс) и их число: по ним видно, чем
    /// ограничена скорость — задержкой (RTT) или полосой.
    block_micros: Arc<AtomicU64>,
    block_count: Arc<AtomicU64>,
}

impl Pipelined {
    /// Запустить работников по одному на источник. `size` — подсказка о длине.
    /// В приложении всегда нужна докачка (`start_from`); эта форма — для тестов.
    #[cfg(test)]
    pub fn start<S: BlockSource>(sources: Vec<S>, size: u64) -> Self {
        Self::start_from(sources, size, 0)
    }

    /// То же, но с блока `first_block` (докачка): всё до него считается уже
    /// прочитанным.
    pub fn start_from<S: BlockSource>(sources: Vec<S>, size: u64, first_block: u64) -> Self {
        let total_blocks = size.div_ceil(BLOCK as u64).max(1);
        let (tx, rx) = mpsc::channel(MAX_AHEAD);
        let ahead = Arc::new(Semaphore::new(MAX_AHEAD));
        let next = Arc::new(AtomicU64::new(first_block));
        let block_micros = Arc::new(AtomicU64::new(0));
        let block_count = Arc::new(AtomicU64::new(0));
        let tasks: Vec<JoinHandle<()>> = sources
            .into_iter()
            .map(|source| {
                tokio::spawn(worker(
                    source,
                    next.clone(),
                    total_blocks,
                    ahead.clone(),
                    tx.clone(),
                    block_micros.clone(),
                    block_count.clone(),
                ))
            })
            .collect();
        Pipelined {
            rx,
            pending: BTreeMap::new(),
            want: first_block,
            total_blocks,
            current: Vec::new(),
            pos: 0,
            ended: false,
            ahead,
            workers: tasks.len(),
            tasks,
            delivered: 0,
            started: std::time::Instant::now(),
            block_micros,
            block_count,
        }
    }
}

async fn worker<S: BlockSource>(
    mut source: S,
    next: Arc<AtomicU64>,
    total: u64,
    ahead: Arc<Semaphore>,
    tx: mpsc::Sender<Delivery>,
    block_micros: Arc<AtomicU64>,
    block_count: Arc<AtomicU64>,
) {
    loop {
        // Разрешение — до номера блока: так блок, которого ждёт читатель,
        // всегда уже взят кем-то из работников, и все не упрутся в предел.
        let Ok(permit) = ahead.acquire().await else { return };
        permit.forget();
        let index = next.fetch_add(1, Ordering::SeqCst);
        if index >= total {
            return;
        }
        let asked = std::time::Instant::now();
        let result = source.read_block(index * BLOCK as u64).await;
        block_micros.fetch_add(asked.elapsed().as_micros() as u64, Ordering::Relaxed);
        block_count.fetch_add(1, Ordering::Relaxed);
        let failed = result.is_err();
        if tx.send((index, result)).await.is_err() || failed {
            return;
        }
    }
}

impl Drop for Pipelined {
    fn drop(&mut self) {
        // Итог для журнала: при жалобе «качает медленно» из него видно, сколько
        // работников было и сколько занимает один блок. Блок за T секунд при W
        // работниках — это W×64 КиБ/T; сильно меньше ожидаемого — упираемся в
        // полосу или в окно канала, а не в число запросов.
        let blocks = self.block_count.load(Ordering::Relaxed);
        if self.delivered > 0 && blocks > 0 {
            let secs = self.started.elapsed().as_secs_f64().max(0.001);
            let avg_ms = self.block_micros.load(Ordering::Relaxed) as f64 / blocks as f64 / 1000.0;
            tracing::info!(
                target: "sftp",
                "чтение конвейером: {} работников, {} КиБ за {:.1} с ({:.0} КиБ/с), блоков {}, ответ на блок {:.0} мс в среднем",
                self.workers,
                self.delivered / 1024,
                secs,
                self.delivered as f64 / 1024.0 / secs,
                blocks,
                avg_ms
            );
        }
        self.ahead.close();
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl AsyncRead for Pipelined {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        loop {
            if this.pos < this.current.len() {
                let n = (this.current.len() - this.pos).min(out.remaining());
                out.put_slice(&this.current[this.pos..this.pos + n]);
                this.pos += n;
                return Poll::Ready(Ok(()));
            }
            if this.ended || this.want >= this.total_blocks {
                return Poll::Ready(Ok(()));
            }
            if let Some(block) = this.pending.remove(&this.want) {
                this.want += 1;
                this.delivered += block.len() as u64;
                this.ahead.add_permits(1);
                if block.len() < BLOCK {
                    this.ended = true;
                }
                this.current = block;
                this.pos = 0;
                continue;
            }
            match this.rx.poll_recv(cx) {
                Poll::Ready(Some((index, Ok(data)))) => {
                    this.pending.insert(index, data);
                }
                Poll::Ready(Some((_, Err(e)))) => {
                    return Poll::Ready(Err(std::io::Error::other(e)));
                }
                Poll::Ready(None) => {
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "работники чтения закончились раньше файла",
                    )));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// Открыть удалённый файл для чтения: конвейером, если файл достаточно велик.
///
/// Первый дескриптор открывается отдельно и его ошибка — ошибка открытия
/// (нет файла, нет прав). Остальные — все сразу одним кругом запросов;
/// не открывшиеся (лимит дескрипторов на сервере) просто уменьшают число
/// работников.
pub async fn open(sftp: &SftpSession, path: &str) -> Result<FastReader, String> {
    open_from(sftp, path, 0).await
}

/// Открыть файл с места `offset` (докачка). Смещение должно быть кратно
/// `BLOCK`: докачка начинается с границы блока.
pub async fn open_from(sftp: &SftpSession, path: &str, offset: u64) -> Result<FastReader, String> {
    debug_assert!(offset % BLOCK as u64 == 0, "смещение докачки не на границе блока");
    let size = sftp
        .metadata(path.to_string())
        .await
        .ok()
        .and_then(|m| m.size)
        .unwrap_or(0);
    let mut first = sftp
        .open(path.to_string())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    if size < MIN_PARALLEL {
        if offset > 0 {
            first
                .seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| format!("{path}: {e}"))?;
        }
        return Ok(FastReader::Plain(first));
    }

    let mut files = vec![first];
    let mut first_failure: Option<String> = None;
    for opened in open_many(sftp, path, WORKERS - 1).await {
        match opened {
            Ok(f) => files.push(f),
            Err(e) => {
                first_failure.get_or_insert_with(|| e.to_string());
            }
        }
    }
    // Сколько дескрипторов реально открылось: если сервер ограничивает их
    // число, окно запросов меньше задуманного, и скорость упрётся в это.
    match first_failure {
        None => tracing::info!(target: "sftp", "{path}: открыто {} дескрипторов из {WORKERS}", files.len()),
        Some(why) => tracing::warn!(
            target: "sftp",
            "{path}: открыто {} дескрипторов из {WORKERS}, остальные отказали: {why}",
            files.len()
        ),
    }
    Ok(FastReader::Parallel(Pipelined::start_from(
        files,
        size,
        offset / BLOCK as u64,
    )))
}

/// Открыть файл `n` раз сразу: все запросы уходят в первом опросе, а не друг
/// за другом, — иначе старт стоил бы `n` круговых путей.
async fn open_many(
    sftp: &SftpSession,
    path: &str,
    n: usize,
) -> Vec<Result<File, russh_sftp::client::error::Error>> {
    type Open<'a> =
        Pin<Box<dyn Future<Output = Result<File, russh_sftp::client::error::Error>> + Send + 'a>>;
    let mut futures: Vec<Open<'_>> = (0..n)
        .map(|_| Box::pin(sftp.open(path.to_string())) as Open<'_>)
        .collect();
    let mut results: Vec<Option<Result<File, russh_sftp::client::error::Error>>> =
        (0..n).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut all_done = true;
        for (i, f) in futures.iter_mut().enumerate() {
            if results[i].is_none() {
                match f.as_mut().poll(cx) {
                    Poll::Ready(r) => results[i] = Some(r),
                    Poll::Pending => all_done = false,
                }
            }
        }
        if all_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    results.into_iter().flatten().collect()
}

/// Читатель удалённого файла: обычный дескриптор или конвейер.
pub enum FastReader {
    Plain(File),
    Parallel(Pipelined),
}

impl AsyncRead for FastReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            FastReader::Plain(f) => Pin::new(f).poll_read(cx, buf),
            FastReader::Parallel(p) => Pin::new(p).poll_read(cx, buf),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Файл в памяти с задержкой на каждый запрос — как канал с большим RTT.
    struct Fake {
        data: Arc<Vec<u8>>,
        latency: Duration,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        /// Сколько блоков всего запросили.
        calls: Arc<AtomicUsize>,
        /// Сколько источников (дескрипторов) ещё живо: падает, когда задача
        /// работника отменена и источник отпущен — как закрывается `File`.
        alive: Arc<AtomicUsize>,
        fail_at: Option<u64>,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.alive.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Счётчик «в полёте», который уменьшается и при отмене задачи посреди
    /// ожидания: простой `fetch_sub` после `sleep` при `abort()` не выполнялся
    /// бы, и тест принимал бы отменённых работников за живых.
    struct InFlight(Arc<AtomicUsize>);

    impl Drop for InFlight {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl BlockSource for Fake {
        async fn read_block(&mut self, offset: u64) -> Result<Vec<u8>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            let _in_flight = InFlight(self.in_flight.clone());
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            // Разная задержка: блоки приходят не по порядку.
            let jitter = (offset / BLOCK as u64 % 5) as u32;
            tokio::time::sleep(self.latency + Duration::from_millis(3) * jitter).await;
            if self.fail_at == Some(offset) {
                return Err("обрыв".to_string());
            }
            let start = (offset as usize).min(self.data.len());
            let end = (start + BLOCK).min(self.data.len());
            Ok(self.data[start..end].to_vec())
        }
    }

    fn content(len: usize) -> Arc<Vec<u8>> {
        Arc::new((0..len).map(|i| (i * 31 % 251) as u8).collect())
    }

    fn fakes(
        data: &Arc<Vec<u8>>,
        n: usize,
        latency: Duration,
        fail_at: Option<u64>,
    ) -> (Vec<Fake>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let alive = Arc::new(AtomicUsize::new(n));
        let sources = (0..n)
            .map(|_| Fake {
                data: data.clone(),
                latency,
                in_flight: in_flight.clone(),
                max_in_flight: max.clone(),
                calls: calls.clone(),
                alive: alive.clone(),
                fail_at,
            })
            .collect();
        (sources, max, calls)
    }

    async fn read_all(mut reader: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        reader.read_to_end(&mut out).await?;
        Ok(out)
    }

    /// Блоки приходят вперемешку, а читатель отдаёт файл байт в байт.
    #[tokio::test]
    async fn the_file_comes_out_in_order_even_when_blocks_arrive_shuffled() {
        // Не кратно блоку: последний блок короткий.
        let data = content(BLOCK * 37 + 1234);
        let (sources, _, _) = fakes(&data, 8, Duration::from_millis(5), None);
        let reader = Pipelined::start(sources, data.len() as u64);
        assert_eq!(read_all(reader).await.unwrap(), *data);
    }

    #[tokio::test]
    async fn a_file_that_is_an_exact_multiple_of_the_block_ends_cleanly() {
        let data = content(BLOCK * 9);
        let (sources, _, _) = fakes(&data, 4, Duration::from_millis(1), None);
        assert_eq!(read_all(Pipelined::start(sources, data.len() as u64)).await.unwrap(), *data);
    }

    /// Файл короче, чем сказал `stat` (его урезали): читаем сколько есть.
    #[tokio::test]
    async fn a_file_that_shrank_is_read_up_to_its_real_end() {
        let data = content(BLOCK * 3 + 10);
        let (sources, _, _) = fakes(&data, 4, Duration::from_millis(1), None);
        let reader = Pipelined::start(sources, (BLOCK * 20) as u64);
        assert_eq!(read_all(reader).await.unwrap(), *data);
    }

    /// Главное: запросов в полёте больше одного, и на канале с задержкой это
    /// даёт кратный выигрыш по скорости. Один запрос за раз (как было) на
    /// этих 64 блоках занял бы 64 × 20 мс = 1,3 с.
    #[tokio::test]
    async fn many_requests_are_in_flight_and_latency_is_not_paid_per_block() {
        let data = content(BLOCK * 64);
        let latency = Duration::from_millis(20);
        let (sources, max_in_flight, _) = fakes(&data, WORKERS, latency, None);

        let started = Instant::now();
        let out = read_all(Pipelined::start(sources, data.len() as u64)).await.unwrap();
        let took = started.elapsed();

        assert_eq!(out.len(), data.len());
        assert!(
            max_in_flight.load(Ordering::SeqCst) > 8,
            "в полёте было {} запросов",
            max_in_flight.load(Ordering::SeqCst)
        );
        let sequential = latency * 64;
        assert!(
            took < sequential / 4,
            "конвейер {took:?} против последовательного {sequential:?}"
        );
    }

    #[tokio::test]
    async fn an_error_in_any_block_reaches_the_reader() {
        let data = content(BLOCK * 20);
        let (sources, _, _) = fakes(&data, 6, Duration::from_millis(2), Some(BLOCK as u64 * 7));
        let err = read_all(Pipelined::start(sources, data.len() as u64)).await.unwrap_err();
        assert!(err.to_string().contains("обрыв"), "{err}");
    }

    /// Бросили читателя на полпути — работники останавливаются, а источники
    /// (в жизни — дескрипторы на сервере) отпускаются: `File` при этом
    /// закрывает свой дескриптор. Проверяется и «ничего не в полёте», и «ни
    /// один источник не жив».
    #[tokio::test]
    async fn dropping_the_reader_stops_the_workers_and_releases_the_sources() {
        let data = content(BLOCK * 400);
        let (sources, _, _) = fakes(&data, 8, Duration::from_millis(5), None);
        let in_flight = sources[0].in_flight.clone();
        let alive = sources[0].alive.clone();
        let mut reader = Pipelined::start(sources, data.len() as u64);
        let mut first = vec![0u8; 1000];
        reader.read_exact(&mut first).await.unwrap();
        assert_eq!(alive.load(Ordering::SeqCst), 8, "условие теста: все источники живы");
        drop(reader);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(in_flight.load(Ordering::SeqCst), 0, "работники ещё читают");
        assert_eq!(alive.load(Ordering::SeqCst), 0, "источники не отпущены");
    }

    /// Медленный получатель не заставляет работников читать весь файл заранее.
    #[tokio::test]
    async fn a_slow_consumer_does_not_make_the_workers_run_ahead_without_limit() {
        let data = content(BLOCK * 300);
        let (sources, _, calls) = fakes(&data, 8, Duration::from_millis(1), None);
        let mut reader = Pipelined::start(sources, data.len() as u64);
        let mut first = vec![0u8; 10];
        reader.read_exact(&mut first).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Окно `MAX_AHEAD` плюс один освобождённый прочитанным блоком — и всё:
        // остальные 250 блоков ещё не запрашивались.
        assert!(
            calls.load(Ordering::SeqCst) <= MAX_AHEAD + 2,
            "запрошено блоков: {}",
            calls.load(Ordering::SeqCst)
        );
    }

    /// Докачка: чтение с блока `n` отдаёт ровно хвост файла.
    #[tokio::test]
    async fn reading_can_start_from_a_block() {
        let data = content(BLOCK * 10 + 77);
        let (sources, _, _) = fakes(&data, 4, Duration::from_millis(1), None);
        let reader = Pipelined::start_from(sources, data.len() as u64, 4);
        assert_eq!(read_all(reader).await.unwrap(), data[BLOCK * 4..].to_vec());
    }
}
