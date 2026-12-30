//! Запуск аудита: пробы на трёх каналах, повтор по одному при отказе канала,
//! общий срок и отмена. Сам исполнитель команд подставляется (`Executor`):
//! настоящий ходит по SSH-сессии, в тестах — подделка.

use super::facts::Collected;
use super::probes::{self, ProbeKind};
use super::text::Output;
use super::{accounts, kernel, network, other, ssh_checks, updates};
use super::{CheckRow, Reason, Stopped, ALL_CHECKS};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Каналов одновременно не больше трёх: у сервера есть свой предел
/// (`MaxSessions` по умолчанию 10, и им пользуется человек).
pub const CHANNELS: usize = 3;

/// Общий срок на весь аудит; сделанное к этому времени показывается.
pub const TOTAL_LIMIT: Duration = Duration::from_secs(4 * 60);

/// Что вернула команда.
pub struct ExecRaw {
    pub stdout: String,
    pub truncated: bool,
    pub exit_code: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExecFailure {
    /// Не уложилась в срок.
    Timeout,
    /// Сервер не дал открыть канал (или ответил ошибкой): повтор по одному.
    Refused,
    /// Сессии больше нет: аудит остановлен с этим кодом ошибки.
    Gone(String),
}

pub type ExecFuture<'a> = Pin<Box<dyn Future<Output = Result<ExecRaw, ExecFailure>> + Send + 'a>>;

pub trait Executor: Send + Sync + 'static {
    fn exec(&self, command: String, limit: Duration) -> ExecFuture<'_>;
}

enum ProbeResult {
    Done(Result<Output, Reason>),
    Refused,
    Fatal(String),
}

async fn run_probe<E: Executor>(exec: &E, script: &str, limit: Duration) -> ProbeResult {
    match exec.exec(probes::wrap(script), limit).await {
        Ok(raw) if raw.truncated => ProbeResult::Done(Err(Reason::Truncated)),
        Ok(raw) if raw.exit_code != Some(0) => ProbeResult::Done(Err(Reason::UnexpectedExit)),
        Ok(raw) => ProbeResult::Done(Output::parse(&raw.stdout)),
        Err(ExecFailure::Timeout) => ProbeResult::Done(Err(Reason::Timeout)),
        Err(ExecFailure::Refused) => ProbeResult::Refused,
        Err(ExecFailure::Gone(code)) => ProbeResult::Fatal(code),
    }
}

/// Одна проба из набора: либо из первой стадии, либо TLS-порт.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Job {
    Probe(ProbeKind),
    Tls(u16),
}

impl Job {
    fn script(self) -> String {
        match self {
            Job::Probe(kind) => kind.script().to_string(),
            Job::Tls(port) => probes::tls_probe(port),
        }
    }

    fn limit(self) -> Duration {
        match self {
            Job::Probe(kind) => kind.timeout(),
            Job::Tls(_) => probes::PROBE_TIMEOUT,
        }
    }
}

/// Все проверки по собранному, в порядке экрана.
pub fn evaluate(collected: &Collected) -> Vec<CheckRow> {
    let mut rows = Vec::new();
    rows.extend(ssh_checks::rows(
        collected,
        accounts::has_empty_password(collected),
    ));
    rows.extend(accounts::rows(collected));
    rows.extend(updates::rows(collected));
    rows.extend(kernel::rows(collected));
    rows.extend(network::rows(collected));
    rows.extend(other::rows(collected));
    rows.sort_by_key(|r| {
        ALL_CHECKS
            .iter()
            .position(|id| *id == r.id)
            .unwrap_or(usize::MAX)
    });
    rows
}

fn store(collected: &mut Collected, job: Job, result: Result<Output, Reason>) {
    match job {
        Job::Probe(ProbeKind::Ssh) => collected.ssh = Some(result),
        Job::Probe(ProbeKind::Accounts) => collected.accounts = Some(result),
        Job::Probe(ProbeKind::Updates) => collected.updates = Some(result),
        Job::Probe(ProbeKind::Kernel) => collected.kernel = Some(result),
        Job::Probe(ProbeKind::Network) => collected.network = Some(result),
        Job::Probe(ProbeKind::Certs) => collected.certs = Some(result),
        Job::Tls(port) => collected.tls.push((port, result)),
    }
}

fn ids_of(job: Job) -> &'static [&'static str] {
    match job {
        // G1 готов только после проб TLS: до них «нечего проверять» было бы ложью.
        Job::Probe(ProbeKind::Certs) | Job::Tls(_) => &[],
        Job::Probe(kind) => kind.checks(),
    }
}

/// Чем кончился аудит.
pub struct Outcome {
    pub collected: Collected,
    pub stopped: Option<Stopped>,
    pub error: Option<String>,
}

/// Выполнить пачку работ: по `CHANNELS` разом, отказавшие в канале — потом по одной.
/// `report` вызывается по мере готовности каждой пробы.
async fn run_jobs<E, F>(
    exec: &Arc<E>,
    jobs: Vec<Job>,
    deadline: Instant,
    cancel: &mut watch::Receiver<bool>,
    collected: &mut Collected,
    report: &mut F,
) -> Result<(), Stop>
where
    E: Executor,
    F: FnMut(&Collected, Job),
{
    let gate = Arc::new(Semaphore::new(CHANNELS));
    let mut set: JoinSet<(Job, ProbeResult)> = JoinSet::new();
    for job in jobs {
        let exec = Arc::clone(exec);
        let gate = Arc::clone(&gate);
        set.spawn(async move {
            // Семафор не закрывается: ошибки здесь нет.
            let _permit = gate.acquire_owned().await;
            let script = job.script();
            let result = run_probe(&*exec, &script, job.limit()).await;
            (job, result)
        });
    }
    let mut retry: Vec<Job> = Vec::new();
    loop {
        tokio::select! {
            joined = set.join_next() => {
                let Some(joined) = joined else { break };
                let Ok((job, result)) = joined else { continue };
                match result {
                    ProbeResult::Done(result) => {
                        store(collected, job, result);
                        report(collected, job);
                    }
                    ProbeResult::Refused => retry.push(job),
                    ProbeResult::Fatal(code) => {
                        set.abort_all();
                        return Err(Stop::Error(code));
                    }
                }
            }
            _ = cancel.changed() => {
                set.abort_all();
                return Err(Stop::Stopped(Stopped::Cancelled));
            }
            _ = tokio::time::sleep_until(deadline) => {
                set.abort_all();
                return Err(Stop::Stopped(Stopped::Timeout));
            }
        }
    }
    for job in retry {
        // Сценарий живёт до конца select!: временное значение внутри него
        // не переживает создание будущего.
        let script = job.script();
        let result = tokio::select! {
            r = run_probe(&**exec, &script, job.limit()) => r,
            _ = cancel.changed() => return Err(Stop::Stopped(Stopped::Cancelled)),
            _ = tokio::time::sleep_until(deadline) => return Err(Stop::Stopped(Stopped::Timeout)),
        };
        match result {
            ProbeResult::Done(result) => store(collected, job, result),
            // Второй отказ подряд — не «не проверено» по сроку, а неожиданный итог.
            ProbeResult::Refused => store(collected, job, Err(Reason::UnexpectedExit)),
            ProbeResult::Fatal(code) => return Err(Stop::Error(code)),
        }
        report(collected, job);
    }
    Ok(())
}

pub enum Stop {
    Stopped(Stopped),
    Error(String),
}

/// Весь аудит. `progress(rows, done, current)` зовётся по мере готовности.
pub async fn run<E, P>(
    exec: Arc<E>,
    mut cancel: watch::Receiver<bool>,
    limit: Duration,
    mut progress: P,
) -> Outcome
where
    E: Executor,
    P: FnMut(Vec<CheckRow>, usize, Option<&'static str>),
{
    let deadline = Instant::now() + limit;
    let mut collected = Collected::default();
    let mut sent: Vec<&'static str> = Vec::new();

    let mut emit = |collected: &Collected, job: Job, ids: Option<&[&'static str]>| {
        let wanted = ids.unwrap_or_else(|| ids_of(job));
        let rows: Vec<CheckRow> = evaluate(collected)
            .into_iter()
            .filter(|r| wanted.contains(&r.id))
            .collect();
        for row in &rows {
            if !sent.contains(&row.id) {
                sent.push(row.id);
            }
        }
        let current = rows.first().map(|r| r.id);
        progress(rows, sent.len(), current);
    };

    let stage_one: Vec<Job> = probes::STAGE_ONE.iter().map(|k| Job::Probe(*k)).collect();
    let finish = |collected: Collected, stopped: Option<Stopped>, error: Option<String>| Outcome {
        collected,
        stopped,
        error,
    };

    let first = run_jobs(
        &exec,
        stage_one,
        deadline,
        &mut cancel,
        &mut collected,
        &mut |c, job| emit(c, job, None),
    )
    .await;
    if let Err(stop) = first {
        return match stop {
            Stop::Stopped(s) => finish(collected, Some(s), None),
            Stop::Error(code) => finish(collected, None, Some(code)),
        };
    }

    // Вторая стадия: TLS по портам, которые слушают (адрес и порты — закрытый список).
    let ports = network::tls_ports(&collected);
    let tls_jobs: Vec<Job> = ports.into_iter().map(Job::Tls).collect();
    let second = run_jobs(
        &exec,
        tls_jobs,
        deadline,
        &mut cancel,
        &mut collected,
        &mut |_, _| {},
    )
    .await;
    if let Err(stop) = second {
        return match stop {
            Stop::Stopped(s) => finish(collected, Some(s), None),
            Stop::Error(code) => finish(collected, None, Some(code)),
        };
    }
    collected.tls_ran = true;
    emit(&collected, Job::Probe(ProbeKind::Certs), Some(&["G1"]));

    finish(collected, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Status;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        /// Ответ по содержимому скрипта.
        reply: Box<dyn Fn(&str, usize) -> Result<ExecRaw, ExecFailure> + Send + Sync>,
        calls: AtomicUsize,
    }

    impl Executor for Fake {
        fn exec(&self, command: String, _limit: Duration) -> ExecFuture<'_> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let reply = (self.reply)(&command, n);
            Box::pin(async move { reply })
        }
    }

    fn ok(stdout: &str) -> Result<ExecRaw, ExecFailure> {
        Ok(ExecRaw {
            stdout: stdout.to_string(),
            truncated: false,
            exit_code: Some(0),
        })
    }

    fn kernel_only(command: &str) -> Option<&'static str> {
        if command.contains("/proc/sys/kernel") {
            Some("DZAUDIT1\n@@sysctl\n/proc/sys/kernel/randomize_va_space:0\n@@ntp\nNTPSynchronized=yes\n@@end\n")
        } else {
            None
        }
    }

    async fn go(fake: Fake) -> (Outcome, Vec<(usize, Vec<&'static str>)>) {
        let (_tx, rx) = watch::channel(false);
        let mut events = Vec::new();
        let outcome = run(Arc::new(fake), rx, TOTAL_LIMIT, |rows, done, _| {
            events.push((done, rows.iter().map(|r| r.id).collect::<Vec<_>>()));
        })
        .await;
        (outcome, events)
    }

    #[tokio::test]
    async fn a_probe_that_timed_out_marks_its_checks_unchecked_and_others_continue() {
        let fake = Fake {
            reply: Box::new(|command, _| match kernel_only(command) {
                Some(text) => ok(text),
                None => Err(ExecFailure::Timeout),
            }),
            calls: AtomicUsize::new(0),
        };
        let (outcome, events) = go(fake).await;
        let rows = evaluate(&outcome.collected);
        let a1 = rows.iter().find(|r| r.id == "A1").unwrap();
        assert_eq!(a1.status, Status::NotChecked);
        assert_eq!(a1.not_checked_reason, Some(Reason::Timeout));
        let d1 = rows.iter().find(|r| r.id == "D1").unwrap();
        assert_eq!(d1.status, Status::Finding);
        assert!(!events.is_empty());
        assert!(outcome.stopped.is_none() && outcome.error.is_none());
    }

    #[tokio::test]
    async fn a_refused_channel_is_retried_one_at_a_time() {
        let fake = Fake {
            // Первый раз сервер отказывает в канале, потом отвечает.
            reply: Box::new(|command, n| match kernel_only(command) {
                Some(_) if n < 6 => Err(ExecFailure::Refused),
                Some(text) => ok(text),
                None => ok("garbage"),
            }),
            calls: AtomicUsize::new(0),
        };
        let (outcome, _) = go(fake).await;
        let rows = evaluate(&outcome.collected);
        let d1 = rows.iter().find(|r| r.id == "D1").unwrap();
        assert_eq!(d1.status, Status::Finding, "повтор по одному дал ответ");
    }

    #[tokio::test]
    async fn a_lost_session_stops_the_audit_with_its_code() {
        let fake = Fake {
            reply: Box::new(|_, _| Err(ExecFailure::Gone("errors.sshSessionGone".into()))),
            calls: AtomicUsize::new(0),
        };
        let (outcome, _) = go(fake).await;
        assert_eq!(outcome.error.as_deref(), Some("errors.sshSessionGone"));
    }

    #[tokio::test]
    async fn truncated_and_failed_outputs_are_not_passes() {
        let fake = Fake {
            reply: Box::new(|command, _| {
                if command.contains("/proc/sys/kernel") {
                    Ok(ExecRaw {
                        stdout: String::new(),
                        truncated: true,
                        exit_code: None,
                    })
                } else {
                    Ok(ExecRaw {
                        stdout: "DZAUDIT1\n@@end\n".into(),
                        truncated: false,
                        exit_code: Some(1),
                    })
                }
            }),
            calls: AtomicUsize::new(0),
        };
        let (outcome, _) = go(fake).await;
        let rows = evaluate(&outcome.collected);
        let d1 = rows.iter().find(|r| r.id == "D1").unwrap();
        assert_eq!(d1.not_checked_reason, Some(Reason::Truncated));
        let b1 = rows.iter().find(|r| r.id == "B1").unwrap();
        assert_eq!(b1.not_checked_reason, Some(Reason::UnexpectedExit));
    }

    #[tokio::test]
    async fn cancelling_stops_and_keeps_what_is_done() {
        // Каналов три: проба, запущенная четвёртой, до отмены не стартует.
        // Отвечает самая первая, остальные висят.
        struct Slow(AtomicUsize);
        impl Executor for Slow {
            fn exec(&self, _command: String, _limit: Duration) -> ExecFuture<'_> {
                let n = self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        ok("DZAUDIT1\n@@end\n")
                    } else {
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                        Err(ExecFailure::Timeout)
                    }
                })
            }
        }
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move {
            run(
                Arc::new(Slow(AtomicUsize::new(0))),
                rx,
                TOTAL_LIMIT,
                |_, _, _| {},
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tx.send(true).unwrap();
        let outcome = handle.await.unwrap();
        assert_eq!(outcome.stopped, Some(Stopped::Cancelled));
        assert!(outcome.collected.ssh.is_some(), "готовое сохранено");
    }

    #[tokio::test]
    async fn the_total_limit_stops_a_hanging_audit() {
        struct Hang;
        impl Executor for Hang {
            fn exec(&self, _: String, _: Duration) -> ExecFuture<'_> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(100_000)).await;
                    Err(ExecFailure::Timeout)
                })
            }
        }
        let (_tx, rx) = watch::channel(false);
        let outcome = run(Arc::new(Hang), rx, Duration::from_millis(200), |_, _, _| {}).await;
        assert_eq!(outcome.stopped, Some(Stopped::Timeout));
    }
}
