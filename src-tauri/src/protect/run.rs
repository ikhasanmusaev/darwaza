//! Прогон (#321, К5, К7): шаги идут по порядку, на ошибке — откат, «мёртвая
//! рука» взведена до записи и снимается только после удачной проверки входа.
//!
//! Движок не знает ни SSH, ни окна: он говорит с `Env`. В тестах `Env` —
//! подделка, и там проверяется весь цикл: ошибка на шаге → откат, дальше не
//! идём; вход не удался → откат и таймер снят; связь пропала → «сервер вернёт
//! сам».

use super::plan::{Expect, Phase, Plan, Source, Want, LOCKED_EXIT};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// Что вернул шаг на сервере.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOut {
    pub stdout: String,
    pub exit_code: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    /// Не уложился в срок шага.
    Timeout,
    /// Связи с сервером нет (сессия закрылась, канал не открылся).
    Lost,
}

/// Проверка входа новым соединением.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginCheck {
    Ok,
    /// Не вошли (отказ, другой ключ сервера, нет по ключу).
    Failed,
    /// Не уложились в срок.
    Timeout,
}

pub type StepFuture<'a> = Pin<Box<dyn Future<Output = Result<StepOut, ExecError>> + Send + 'a>>;
pub type LoginFuture<'a> = Pin<Box<dyn Future<Output = LoginCheck> + Send + 'a>>;

/// Что будет с сервером, если программа исчезнет прямо сейчас: для вопроса о
/// выходе (`exit_guard.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfGone {
    /// Настройки ещё не трогали.
    Untouched,
    /// Таймер взведён: через столько секунд сервер вернёт прежнее сам.
    WillReturn { seconds: u32 },
    /// Таймер снят, и проверено, что наш файл на месте: сделанное останется.
    Stays,
    /// Запись началась, а таймера у прогона нет: само ничего не вернётся.
    NoTimer,
    /// Таймер снимают и ещё не проверили, что вышло, или идёт откат без
    /// таймера: сказать нельзя.
    InDoubt,
}

pub trait Env: Send + Sync {
    /// Выполнить скрипт на сервере (от root: `sudo` добавляет исполнитель).
    fn exec<'a>(&'a self, script: &'a str, limit: Duration) -> StepFuture<'a>;
    /// Новое соединение: ключ сервера тот же, вход принят.
    fn verify_login(&self, limit: Duration) -> LoginFuture<'_>;
    /// Ход прогона: фаза и секунд до срабатывания «мёртвой руки».
    fn progress(&self, phase: Phase, dead_hand_left: Option<u32>);
    /// Изменилось то, чем кончится внезапный выход.
    fn if_gone(&self, state: IfGone);
    /// Человек нажал «Остановить».
    fn cancelled(&self) -> bool;
    /// Текущее время, секунды от начала прогона (подставляется в тестах).
    fn elapsed(&self) -> Duration;
}

/// Чем кончился прогон.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Всё сделано и проверено.
    Done,
    /// Изменений ещё не было: остановились до записи.
    NothingChanged { why: Failure },
    /// Изменили, не вышло, вернули прежнее.
    RolledBack { why: Failure },
    /// Откат не удался: прежнее не вернулось, нужен человек. С причиной `Lost` —
    /// другое: связь пропала на самой записи без таймера, откат не запускался, и
    /// выполнилась ли запись, неизвестно. Окно по этой паре говорит именно так.
    RollbackFailed { why: Failure },
    /// Связь пропала: «мёртвая рука» вернёт прежнее сама.
    ServerWillRollBack { why: Failure },
    /// Таймер уже снят, а связь пропала до проверки: изменения на сервере
    /// применены, но итог не подтверждён. Откатывать нечем и незачем гадать.
    AppliedUnconfirmed { why: Failure },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Метка прогона на сервере занята.
    Locked,
    /// Шаг завершился не нулём (`phase`).
    StepFailed(Phase),
    /// Проверка действующих значений не сошлась.
    ValueMismatch,
    /// Новое соединение не вошло.
    LoginFailed,
    /// Срок вышел (шага или всего прогона).
    Timeout(Phase),
    /// Человек остановил.
    Cancelled,
    /// Связи нет.
    Lost,
    /// После снятия таймера файл не тот или единица таймера ещё есть: сервер
    /// вернул прежнее сам или вернёт.
    TimerInterfered,
}

/// Срок одного шага.
pub const STEP_LIMIT: Duration = Duration::from_secs(40);
/// Установка пакета (П3): apt ставит долго, 40 секунд мало.
pub const INSTALL_LIMIT: Duration = Duration::from_secs(240);

/// Срок шага по его фазе.
fn phase_limit(phase: Phase) -> Duration {
    if phase == Phase::Install {
        INSTALL_LIMIT
    } else {
        STEP_LIMIT
    }
}

/// Срок проверки входа.
pub const LOGIN_LIMIT: Duration = Duration::from_secs(90);

/// Разобрать вывод шага проверки и сверить с ожиданиями.
pub fn check_expectations(expect: &[Expect], outputs: &[String]) -> bool {
    let mut sysctl: HashMap<&str, &str> = HashMap::new();
    let mut sshd: HashMap<&str, &str> = HashMap::new();
    for out in outputs {
        for line in out.lines().take(5000) {
            if let Some(rest) = line.strip_prefix("/proc/sys/net/ipv4/conf/") {
                // `<имя>/<ключ>:<цифра>`: у каждого интерфейса должен быть ноль.
                if rest.rsplit_once(':').map(|(_, v)| v.trim()) != Some("0") {
                    return false;
                }
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                sysctl.entry(k.trim()).or_insert(v.trim());
            }
            if let Some((k, v)) = line.split_once(' ') {
                sshd.entry(k).or_insert(v.trim());
            }
        }
    }
    expect.iter().all(|e| {
        let have = match e.source {
            Source::Sysctl => sysctl.get(e.key.as_str()),
            Source::SshdT => sshd.get(e.key.as_str()),
        };
        let Some(have) = have else {
            return false;
        };
        match &e.want {
            Want::AtLeast(n) => have.parse::<i64>().is_ok_and(|h| h >= *n),
            Want::AtMost(n) => have.parse::<i64>().is_ok_and(|h| h <= *n),
            Want::Number(n) => have.parse::<i64>().is_ok_and(|h| h == *n),
            Want::Word(w) => have == w,
            Want::OneOf(options) => options.iter().any(|o| o == have),
        }
    })
}

fn left(armed_at: Option<Duration>, now: Duration, total: u32) -> Option<u32> {
    armed_at.map(|at| {
        let spent = now.saturating_sub(at).as_secs();
        u32::try_from(u64::from(total).saturating_sub(spent)).unwrap_or(0)
    })
}

/// На сколько секунд взводит таймер этот шаг — по самому тексту, который
/// выполнится: у П5 на время установки срок длиннее обычного.
pub(super) fn armed_seconds(script: &str) -> Option<u32> {
    let (_, rest) = script.split_once("--on-active=")?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

/// Выполнить прогон. `dead_hand_seconds` — срок таймера, если он есть;
/// `limit` — общий срок прогона (после него откат).
pub async fn run(
    env: &dyn Env,
    plan: &Plan,
    dead_hand_seconds: Option<u32>,
    limit: Duration,
) -> Outcome {
    let mut staged = false;
    let outcome = run_steps(env, plan, dead_hand_seconds, limit, &mut staged).await;
    // Метку снимаем, только если взяли её сами и связь не потеряна: чужую не
    // трогаем, а без связи снять нечем. Таймер, который ещё может сработать,
    // держит метку до срока.
    let lock_is_ours = staged && !matches!(outcome, Outcome::ServerWillRollBack { .. });
    // След (`/run/darwaza-protect`) убираем после удачи и удавшегося отката:
    // при неудавшемся он нужен таймеру и человеку (копия прежнего файла).
    let clean = lock_is_ours
        && matches!(
            outcome,
            Outcome::Done | Outcome::RolledBack { .. } | Outcome::NothingChanged { .. }
        );
    if clean {
        if let Some(step) = plan.steps.iter().find(|s| s.phase == Phase::Cleanup) {
            env.progress(Phase::Cleanup, None);
            let _ = env.exec(&step.script, STEP_LIMIT).await;
        }
    }
    if lock_is_ours {
        if let Some(step) = plan.steps.iter().find(|s| s.phase == Phase::Release) {
            env.progress(Phase::Release, None);
            let _ = env.exec(&step.script, STEP_LIMIT).await;
        }
    }
    outcome
}

async fn run_steps(
    env: &dyn Env,
    plan: &Plan,
    dead_hand_seconds: Option<u32>,
    limit: Duration,
    staged: &mut bool,
) -> Outcome {
    let has_timer = plan.steps.iter().any(|s| s.phase == Phase::ArmDeadHand);
    let mut armed_at: Option<Duration> = None;
    let mut armed_for = dead_hand_seconds.unwrap_or(0);
    let mut written = false;
    let mut disarmed = false;
    let mut verify_outputs: Vec<String> = Vec::new();

    // Состояние на сервере уже менялось (или может измениться): откат нужен.
    macro_rules! fail {
        ($why:expr) => {{
            return finish_failed(env, plan, armed_at.is_some(), written, $why).await;
        }};
    }

    for step in plan
        .steps
        .iter()
        .filter(|s| !matches!(s.phase, Phase::Release | Phase::Cleanup))
    {
        if env.cancelled() {
            fail!(Failure::Cancelled);
        }
        if env.elapsed() >= limit {
            fail!(Failure::Timeout(step.phase));
        }
        env.progress(
            step.phase,
            left(armed_at, env.elapsed(), armed_for),
        );
        // До команды, а не после: пока она идёт, могут выйти, а связь или срок —
        // кончиться. Дошла ли она до сервера, тогда неизвестно, и «ничего не
        // изменилось» было бы неправдой: нужен откат.
        if matches!(step.phase, Phase::Install | Phase::Write) {
            written = true;
        }
        match step.phase {
            Phase::Install | Phase::Write if !has_timer => env.if_gone(IfGone::NoTimer),
            Phase::DisarmDeadHand => env.if_gone(IfGone::InDoubt),
            _ => {}
        }

        if step.phase == Phase::VerifyLogin {
            match env.verify_login(LOGIN_LIMIT).await {
                LoginCheck::Ok => continue,
                LoginCheck::Failed => fail!(Failure::LoginFailed),
                LoginCheck::Timeout => fail!(Failure::Timeout(Phase::VerifyLogin)),
            }
        }

        // Срок шага — не больше остатка общего срока: последний шаг не уводит
        // прогон за его предел.
        let remaining = limit.saturating_sub(env.elapsed());
        let step_limit = phase_limit(step.phase).min(remaining.max(Duration::from_secs(1)));
        let result = env.exec(&step.script, step_limit).await;
        let out = match result {
            Ok(out) => out,
            Err(ExecError::Timeout) => fail!(Failure::Timeout(step.phase)),
            // Связи нет: откат через сессию невозможен. Если таймер взведён,
            // сервер вернёт сам; иначе менять нечего или человек должен знать.
            Err(ExecError::Lost) => {
                return if armed_at.is_some() {
                    Outcome::ServerWillRollBack { why: Failure::Lost }
                } else if disarmed {
                    Outcome::AppliedUnconfirmed { why: Failure::Lost }
                } else if written {
                    Outcome::RollbackFailed { why: Failure::Lost }
                } else {
                    Outcome::NothingChanged { why: Failure::Lost }
                };
            }
        };
        if out.exit_code != Some(0) {
            if step.phase == Phase::Stage && out.exit_code == Some(LOCKED_EXIT) {
                return Outcome::NothingChanged {
                    why: Failure::Locked,
                };
            }
            fail!(Failure::StepFailed(step.phase));
        }
        match step.phase {
            // Метка на сервере взята.
            Phase::Stage => *staged = true,
            Phase::ArmDeadHand => {
                armed_at = Some(env.elapsed());
                armed_for = armed_seconds(&step.script).unwrap_or(armed_for);
                env.if_gone(IfGone::WillReturn { seconds: armed_for });
            }
            Phase::VerifyEffective => {
                verify_outputs.push(out.stdout.clone());
            }
            Phase::DisarmDeadHand => {
                armed_at = None;
                disarmed = true;
            }
            // Таймер снят, а файла нет на месте или единица ещё жива: прежнее
            // вернулось или вернётся само, откатывать вторично нельзя.
            Phase::VerifyDisarm if !disarm_is_clean(&out.stdout, plan.file_hash.as_deref()) => {
                return Outcome::ServerWillRollBack {
                    why: Failure::TimerInterfered,
                };
            }
            // Только теперь: до этой проверки сервер мог успеть вернуть прежнее.
            Phase::VerifyDisarm => env.if_gone(IfGone::Stays),
            _ => {}
        }
        // Проверка значений идёт после всех шагов чтения: сверяем сразу после
        // каждого, но только когда выводов достаточно; итоговая — ниже.
        if step.phase == Phase::VerifyEffective && !check_partial(&plan.expect, &verify_outputs) {
            fail!(Failure::ValueMismatch);
        }
    }
    if !check_expectations(&plan.expect, &verify_outputs) {
        fail!(Failure::ValueMismatch);
    }
    Outcome::Done
}

/// Ответ шага `VerifyDisarm`: хеш нашего файла равен ожидаемому (или файла нет,
/// когда `expected` пуст) и в списке единиц нет таймера отката.
pub fn disarm_is_clean(stdout: &str, expected: Option<&str>) -> bool {
    let mut section = "";
    let mut hash: Option<String> = None;
    for line in stdout.lines().take(200) {
        let t = line.trim();
        match t {
            "@@file" => section = "file",
            "@@timer" => section = "timer",
            "" => {}
            _ if section == "file" => {
                let word = t.split_whitespace().next().unwrap_or("");
                if word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit()) {
                    hash = Some(word.to_lowercase());
                }
            }
            _ if section == "timer" => {
                if t.contains("darwaza-rollback") {
                    return false;
                }
            }
            _ => {}
        }
    }
    hash.as_deref() == expected
}

/// После очередного вывода проверки нельзя требовать всех ключей (часть придёт
/// со следующим шагом), поэтому промежуточно проверяем только то, что уже
/// названо: любое названное значение должно подходить.
fn check_partial(expect: &[Expect], outputs: &[String]) -> bool {
    let named: Vec<Expect> = expect
        .iter()
        .filter(|e| {
            outputs.iter().any(|o| match e.source {
                Source::Sysctl => o
                    .lines()
                    .any(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == e.key)),
                Source::SshdT => o
                    .lines()
                    .any(|l| l.split_once(' ').is_some_and(|(k, _)| k == e.key)),
            })
        })
        .cloned()
        .collect();
    check_expectations(&named, outputs)
}

/// Откат после ошибки. Возвращает, чем кончилось.
async fn finish_failed(
    env: &dyn Env,
    plan: &Plan,
    armed: bool,
    written: bool,
    why: Failure,
) -> Outcome {
    // Нечего откатывать: до записи ничего не менялось. Таймер, если взведён,
    // снимаем.
    let mut ok = true;
    if written {
        // Со взведённым таймером прежнее вернётся в любом случае.
        if !armed {
            env.if_gone(IfGone::InDoubt);
        }
        for step in &plan.rollback {
            env.progress(Phase::Rollback, None);
            match env.exec(&step.script, STEP_LIMIT).await {
                Ok(out) if out.exit_code == Some(0) => {}
                Err(ExecError::Lost) => {
                    // Откат не дошёл: таймер вернёт сам, если он взведён.
                    return if armed {
                        Outcome::ServerWillRollBack { why: Failure::Lost }
                    } else {
                        Outcome::RollbackFailed { why }
                    };
                }
                _ => ok = false,
            }
        }
    }
    if armed {
        // Таймер снимаем, только если прежнее на месте: записи не было или
        // каждый шаг отката вернул 0. Иначе таймер — последняя страховка, и он
        // доделает возврат сам.
        if written && !ok {
            return Outcome::ServerWillRollBack { why };
        }
        if let Some(disarm) = plan.steps.iter().find(|s| s.phase == Phase::DisarmDeadHand) {
            env.progress(Phase::DisarmDeadHand, None);
            env.if_gone(IfGone::InDoubt);
            // Не снялся — таймер ещё может сработать, а копия прежнего файла ему
            // нужна: след не убираем, итог — «сервер вернёт сам».
            match env.exec(&disarm.script, STEP_LIMIT).await {
                Ok(out) if out.exit_code == Some(0) => {}
                _ => return Outcome::ServerWillRollBack { why },
            }
        }
    }
    match (written, ok) {
        (false, _) => Outcome::NothingChanged { why },
        (true, true) => Outcome::RolledBack { why },
        (true, false) => Outcome::RollbackFailed { why },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protect::plan::{tests_facts, Step};
    use crate::protect::protocol;
    use std::sync::Mutex;

    /// Подделка сервера: на каждый скрипт отвечает по правилам.
    struct Fake {
        log: Mutex<Vec<(Phase, String)>>,
        /// Подстрока скрипта → ответ. По умолчанию — успех с пустым выводом.
        replies: Mutex<Vec<(String, Result<StepOut, ExecError>)>>,
        login: Mutex<LoginCheck>,
        cancel: Mutex<bool>,
        clock: Mutex<Duration>,
        gone: Mutex<Vec<IfGone>>,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                log: Mutex::new(Vec::new()),
                replies: Mutex::new(Vec::new()),
                login: Mutex::new(LoginCheck::Ok),
                cancel: Mutex::new(false),
                clock: Mutex::new(Duration::ZERO),
                gone: Mutex::new(Vec::new()),
            }
        }
        fn reply(&self, needle: &str, r: Result<StepOut, ExecError>) {
            self.replies.lock().unwrap().push((needle.to_string(), r));
        }
        fn scripts(&self) -> Vec<String> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .map(|(_, s)| s.clone())
                .filter(|s| s != "<progress>")
                .collect()
        }
    }

    impl Env for Fake {
        fn exec<'a>(&'a self, script: &'a str, _limit: Duration) -> StepFuture<'a> {
            Box::pin(async move {
                self.log
                    .lock()
                    .unwrap()
                    .push((Phase::Stage, script.to_string()));
                for (needle, r) in self.replies.lock().unwrap().iter() {
                    // «=текст» — точное совпадение, иначе — вхождение.
                    let hit = match needle.strip_prefix('=') {
                        Some(exact) => script == exact,
                        None => script.contains(needle.as_str()),
                    };
                    if hit {
                        return r.clone();
                    }
                }
                Ok(StepOut {
                    stdout: String::new(),
                    exit_code: Some(0),
                })
            })
        }
        fn verify_login(&self, _limit: Duration) -> LoginFuture<'_> {
            Box::pin(async move { self.login.lock().unwrap().clone() })
        }
        fn progress(&self, phase: Phase, _left: Option<u32>) {
            self.log
                .lock()
                .unwrap()
                .push((phase, String::from("<progress>")));
        }
        fn if_gone(&self, state: IfGone) {
            let mut gone = self.gone.lock().unwrap();
            if gone.last() != Some(&state) {
                gone.push(state);
            }
        }
        fn cancelled(&self) -> bool {
            *self.cancel.lock().unwrap()
        }
        fn elapsed(&self) -> Duration {
            *self.clock.lock().unwrap()
        }
    }

    fn ok(out: &str) -> Result<StepOut, ExecError> {
        Ok(StepOut {
            stdout: out.to_string(),
            exit_code: Some(0),
        })
    }
    fn bad(code: u32) -> Result<StepOut, ExecError> {
        Ok(StepOut {
            stdout: String::new(),
            exit_code: Some(code),
        })
    }

    fn ssh_plan() -> Plan {
        let mut f = tests_facts();
        f.unit = Some("ssh");
        crate::protect::plan::build(protocol("ssh").unwrap(), &f, &["ssh.a3", "ssh.a6"], &[])
            .unwrap()
    }

    fn good_sshd() -> String {
        "port 22\nPermitEmptyPasswords no\npermitemptypasswords no\nmaxauthtries 4\n".to_string()
    }

    async fn go(env: &Fake, plan: &Plan) -> Outcome {
        run(env, plan, Some(300), Duration::from_secs(240)).await
    }

    #[tokio::test]
    async fn a_clean_run_changes_checks_and_releases() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        let plan = ssh_plan();
        env.reply("@@timer", ok(&disarm_answer(&plan, "")));
        assert_eq!(go(&env, &plan).await, Outcome::Done);
        let s = env.scripts();
        // Метка снята последней.
        assert_eq!(
            s.last().unwrap().as_str(),
            "rm -f /run/darwaza-protect.lock"
        );
        // Откат не выполнялся.
        assert!(!s.contains(&plan.rollback[0].script));
        // Таймер снят после проверки входа.
        let disarm = s
            .iter()
            .position(|x| x.contains("systemctl stop darwaza-rollback-ssh.timer"))
            .unwrap();
        let arm = s.iter().position(|x| x.contains("--on-active")).unwrap();
        assert!(arm < disarm);
    }

    #[tokio::test]
    async fn an_error_on_a_step_rolls_back_and_goes_no_further() {
        let env = Fake::new();
        env.reply("=sshd -t", bad(1));
        let plan = ssh_plan();
        let out = go(&env, &plan).await;
        assert_eq!(
            out,
            Outcome::RolledBack {
                why: Failure::StepFailed(Phase::Validate)
            }
        );
        let s = env.scripts();
        assert!(
            !s.iter().any(|x| x == "systemctl reload ssh"),
            "до перечитывания не дошли"
        );
        assert!(s.contains(&plan.rollback[0].script), "откат выполнен");
        // Таймер снят и метка тоже.
        assert!(s
            .iter()
            .any(|x| x.contains("systemctl stop darwaza-rollback-ssh")));
        assert_eq!(
            s.last().unwrap().as_str(),
            "rm -f /run/darwaza-protect.lock"
        );
    }

    #[tokio::test]
    async fn the_run_says_what_a_sudden_exit_would_leave_behind() {
        let armed = IfGone::WillReturn { seconds: 300 };

        // Удача: вернёт сам → снимаем таймер → останется.
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        let plan = ssh_plan();
        env.reply("@@timer", ok(&disarm_answer(&plan, "")));
        assert_eq!(go(&env, &plan).await, Outcome::Done);
        assert_eq!(
            *env.gone.lock().unwrap(),
            vec![armed, IfGone::InDoubt, IfGone::Stays]
        );

        // Не вошли: «останется» не звучит ни разу.
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        *env.login.lock().unwrap() = LoginCheck::Failed;
        go(&env, &plan).await;
        assert_eq!(*env.gone.lock().unwrap(), vec![armed, IfGone::InDoubt]);

        // Таймер сняли, а проверка нечистая или до неё не дошло: сервер мог уже
        // вернуть прежнее, и «останется» тоже не звучит.
        for answer in [
            ok(&disarm_answer(&plan, "darwaza-rollback-ssh.service")),
            Err(ExecError::Lost),
        ] {
            let env = Fake::new();
            env.reply("=sshd -T", ok(&good_sshd()));
            env.reply("@@timer", answer);
            assert_ne!(go(&env, &plan).await, Outcome::Done);
            assert_eq!(*env.gone.lock().unwrap(), vec![armed, IfGone::InDoubt]);
        }

        // Таймер не встал: записи не было, говорить не о чем.
        let env = Fake::new();
        env.reply("--on-active", bad(1));
        go(&env, &plan).await;
        assert!(env.gone.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_run_without_a_timer_never_promises_a_return() {
        let mut plan = ssh_plan();
        plan.steps.retain(|s| {
            !matches!(
                s.phase,
                Phase::ArmDeadHand | Phase::DisarmDeadHand | Phase::VerifyDisarm
            )
        });
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        assert_eq!(go(&env, &plan).await, Outcome::Done);
        assert_eq!(*env.gone.lock().unwrap(), vec![IfGone::NoTimer]);

        let env = Fake::new();
        env.reply("=sshd -t", bad(1));
        go(&env, &plan).await;
        assert_eq!(
            *env.gone.lock().unwrap(),
            vec![IfGone::NoTimer, IfGone::InDoubt]
        );
    }

    #[test]
    fn the_countdown_starts_from_what_the_step_really_arms() {
        assert_eq!(
            armed_seconds("systemctl stop x.timer\nsystemd-run --on-active=600 /bin/sh -ec 'true'"),
            Some(600)
        );
        assert_eq!(armed_seconds("systemctl stop x.timer"), None);
        assert_eq!(armed_seconds("systemd-run --on-active=soon"), None);
    }

    #[tokio::test]
    async fn an_error_before_the_write_changes_nothing() {
        let env = Fake::new();
        env.reply("--on-active", bad(1));
        let out = go(&env, &ssh_plan()).await;
        assert_eq!(
            out,
            Outcome::NothingChanged {
                why: Failure::StepFailed(Phase::ArmDeadHand)
            }
        );
        assert!(
            !env.scripts().iter().any(|x| x.contains("<<'DZEOF'")),
            "файл не писали"
        );
    }

    fn removal_without_a_timer() -> Plan {
        let f = tests_facts();
        crate::protect::plan::build_removal(protocol("bruteforce").unwrap(), &f).unwrap()
    }

    /// Команда могла выполниться, а ответ — не дойти: «ничего не изменилось»
    /// говорить нельзя. Таймера нет, связи нет — вернуть нечем, и это сказано.
    #[tokio::test]
    async fn a_connection_lost_during_the_only_write_is_not_called_nothing_changed() {
        let plan = removal_without_a_timer();
        let write = plan.steps.iter().find(|s| s.phase == Phase::Write).unwrap();
        let env = Fake::new();
        env.reply(&format!("={}", write.script), Err(ExecError::Lost));
        assert_eq!(
            go(&env, &plan).await,
            Outcome::RollbackFailed { why: Failure::Lost }
        );
        // До записи обрыв ничего не менял.
        let backup = plan.steps.iter().find(|s| s.phase == Phase::Backup).unwrap();
        let env = Fake::new();
        env.reply(&format!("={}", backup.script), Err(ExecError::Lost));
        assert_eq!(
            go(&env, &plan).await,
            Outcome::NothingChanged { why: Failure::Lost }
        );
    }

    #[tokio::test]
    async fn a_write_without_an_answer_in_time_is_rolled_back() {
        let plan = removal_without_a_timer();
        let write = plan.steps.iter().find(|s| s.phase == Phase::Write).unwrap();
        for (answer, why) in [
            (Err(ExecError::Timeout), Failure::Timeout(Phase::Write)),
            // Канал закрылся без кода выхода.
            (
                Ok(StepOut {
                    stdout: String::new(),
                    exit_code: None,
                }),
                Failure::StepFailed(Phase::Write),
            ),
        ] {
            let env = Fake::new();
            env.reply(&format!("={}", write.script), answer);
            assert_eq!(go(&env, &plan).await, Outcome::RolledBack { why });
            for step in &plan.rollback {
                assert!(env.scripts().contains(&step.script), "{}", step.script);
            }
        }
    }

    /// Установка пакета тоже меняет сервер: служба могла уже встать.
    #[tokio::test]
    async fn a_failed_package_install_is_rolled_back() {
        let mut plan = ssh_plan();
        let at = plan.steps.iter().position(|s| s.phase == Phase::Write).unwrap();
        plan.steps.insert(
            at,
            Step {
                phase: Phase::Install,
                measure_ids: Vec::new(),
                script: "apt-get install".into(),
            },
        );
        let env = Fake::new();
        env.reply("=apt-get install", bad(100));
        assert_eq!(
            go(&env, &plan).await,
            Outcome::RolledBack {
                why: Failure::StepFailed(Phase::Install)
            }
        );
        assert!(env.scripts().contains(&plan.rollback[0].script));
    }

    #[tokio::test]
    async fn a_failed_new_login_rolls_back_and_disarms_the_timer() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        *env.login.lock().unwrap() = LoginCheck::Failed;
        let plan = ssh_plan();
        let out = go(&env, &plan).await;
        assert_eq!(
            out,
            Outcome::RolledBack {
                why: Failure::LoginFailed
            }
        );
        let s = env.scripts();
        let rollback = s
            .iter()
            .position(|x| *x == plan.rollback[0].script)
            .unwrap();
        let disarm = s
            .iter()
            .position(|x| x.contains("systemctl stop darwaza-rollback-ssh"))
            .unwrap();
        assert!(rollback < disarm, "сначала откат, потом таймер");
    }

    #[tokio::test]
    async fn a_connection_lost_after_the_timer_was_stopped_is_applied_but_unconfirmed() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        env.reply("@@timer", Err(ExecError::Lost));
        let plan = ssh_plan();
        let out = go(&env, &plan).await;
        assert_eq!(
            out,
            Outcome::AppliedUnconfirmed {
                why: Failure::Lost
            }
        );
        // Откат не пробовали: изменения применены и проверены входом.
        assert!(!env.scripts().contains(&plan.rollback[0].script));
    }

    #[tokio::test]
    async fn a_timer_that_would_not_stop_keeps_the_trace_and_the_lock() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        *env.login.lock().unwrap() = LoginCheck::Failed;
        env.reply("=systemctl stop darwaza-rollback-ssh.timer", bad(5));
        let plan = ssh_plan();
        let out = go(&env, &plan).await;
        assert_eq!(
            out,
            Outcome::ServerWillRollBack {
                why: Failure::LoginFailed
            }
        );
        let s = env.scripts();
        assert!(s.contains(&plan.rollback[0].script), "откат прошёл");
        // Таймер без копии пошёл бы в `rm -f` и снёс бы вернувшийся файл.
        assert!(!s.iter().any(|x| x.contains("rm -rf /run/darwaza-protect")));
        assert!(!s.iter().any(|x| x == "rm -f /run/darwaza-protect.lock"));
    }

    #[tokio::test]
    async fn a_failed_rollback_leaves_the_timer_to_finish_the_job() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        *env.login.lock().unwrap() = LoginCheck::Failed;
        let plan = ssh_plan();
        env.reply(&format!("={}", plan.rollback[0].script), bad(1));
        let out = go(&env, &plan).await;
        assert_eq!(
            out,
            Outcome::ServerWillRollBack {
                why: Failure::LoginFailed
            }
        );
        let s = env.scripts();
        assert!(s.contains(&plan.rollback[0].script), "откат пробовали");
        assert!(
            !s.iter()
                .any(|x| x.contains("systemctl stop darwaza-rollback-ssh")),
            "таймер остался: откат не удался"
        );
    }

    #[tokio::test]
    async fn a_rollback_that_ran_out_of_time_leaves_the_timer_too() {
        let env = Fake::new();
        env.reply("=sshd -t", bad(1));
        let plan = ssh_plan();
        env.reply(
            &format!("={}", plan.rollback[0].script),
            Err(ExecError::Timeout),
        );
        let out = go(&env, &plan).await;
        assert!(matches!(out, Outcome::ServerWillRollBack { .. }), "{out:?}");
        assert!(!env
            .scripts()
            .iter()
            .any(|x| x.contains("systemctl stop darwaza-rollback-ssh")));
    }

    fn disarm_answer(plan: &Plan, timer: &str) -> String {
        format!(
            "@@file\n{}  {}\n@@timer\n{timer}",
            plan.file_hash.clone().unwrap(),
            plan.file.0
        )
    }

    #[tokio::test]
    async fn after_a_clean_run_the_trace_is_removed_before_the_lock() {
        let env = Fake::new();
        env.reply("=sshd -T", ok(&good_sshd()));
        let plan = ssh_plan();
        env.reply("@@timer", ok(&disarm_answer(&plan, "")));
        assert_eq!(go(&env, &plan).await, Outcome::Done);
        let s = env.scripts();
        let clean = s
            .iter()
            .position(|x| x.contains("rm -rf /run/darwaza-protect"))
            .unwrap();
        let lock = s
            .iter()
            .position(|x| x == "rm -f /run/darwaza-protect.lock")
            .unwrap();
        assert!(clean < lock);
    }

    #[tokio::test]
    async fn a_failed_rollback_keeps_the_copy_of_the_old_file() {
        let env = Fake::new();
        env.reply("=sshd -t", bad(1));
        let plan = ssh_plan();
        env.reply(&format!("={}", plan.rollback[0].script), bad(1));
        let _ = go(&env, &plan).await;
        assert!(!env
            .scripts()
            .iter()
            .any(|x| x.contains("rm -rf /run/darwaza-protect")));
    }

    #[tokio::test]
    async fn a_timer_that_is_still_listed_or_a_file_that_changed_means_the_server_rolled_back() {
        for answer in [
            // Единица таймера ещё в списке.
            Some("darwaza-rollback-ssh.timer loaded active waiting"),
            // Файл не тот: таймер успел вернуть прежнее.
            None,
        ] {
            let env = Fake::new();
            env.reply("=sshd -T", ok(&good_sshd()));
            let plan = ssh_plan();
            let text = match answer {
                Some(t) => disarm_answer(&plan, t),
                None => "@@file\n@@timer\n".to_string(),
            };
            env.reply("@@timer", ok(&text));
            let out = go(&env, &plan).await;
            assert_eq!(
                out,
                Outcome::ServerWillRollBack {
                    why: Failure::TimerInterfered
                }
            );
            let s = env.scripts();
            // След и метку не трогаем: таймеру может понадобиться копия.
            assert!(!s
                .iter()
                .any(|x| x.contains("rm -rf /run/darwaza-protect")));
        }
    }

    #[test]
    fn the_disarm_check_reads_only_the_hash_and_the_timer_list() {
        let h = "a".repeat(64);
        let ok_text = format!("@@file\n{h}  /etc/x\n@@timer\n");
        assert!(disarm_is_clean(&ok_text, Some(&h)));
        assert!(!disarm_is_clean(&ok_text, Some(&"b".repeat(64))));
        assert!(!disarm_is_clean(&ok_text, None));
        assert!(disarm_is_clean("@@file\n@@timer\n", None));
        assert!(!disarm_is_clean(
            &format!("@@file\n{h}  x\n@@timer\ndarwaza-rollback-ssh.service failed\n"),
            Some(&h)
        ));
    }

    #[tokio::test]
    async fn a_lost_connection_with_the_timer_armed_means_the_server_rolls_back() {
        let env = Fake::new();
        env.reply("=systemctl reload ssh", Err(ExecError::Lost));
        let out = go(&env, &ssh_plan()).await;
        assert_eq!(out, Outcome::ServerWillRollBack { why: Failure::Lost });
        // Метку не трогаем: связи нет.
        assert!(!env
            .scripts()
            .iter()
            .any(|x| x == "rm -f /run/darwaza-protect.lock"));
    }

    #[tokio::test]
    async fn wrong_values_after_the_change_roll_back() {
        let env = Fake::new();
        env.reply(
            "=sshd -T",
            ok("port 22\npermitemptypasswords yes\nmaxauthtries 4\n"),
        );
        let out = go(&env, &ssh_plan()).await;
        assert_eq!(
            out,
            Outcome::RolledBack {
                why: Failure::ValueMismatch
            }
        );
    }

    #[tokio::test]
    async fn a_held_lock_stops_before_anything() {
        let env = Fake::new();
        env.reply("exit 3", bad(3));
        let out = go(&env, &ssh_plan()).await;
        assert_eq!(
            out,
            Outcome::NothingChanged {
                why: Failure::Locked
            }
        );
        // Чужую метку не снимаем.
        assert!(!env
            .scripts()
            .iter()
            .any(|x| x == "rm -f /run/darwaza-protect.lock"));
        assert_eq!(env.scripts().len(), 1);
    }

    #[tokio::test]
    async fn stop_after_the_write_rolls_back() {
        let env = Fake::new();
        // Остановка нажата, когда запись уже прошла.
        let plan = ssh_plan();
        struct Stop<'a>(&'a Fake);
        impl Env for Stop<'_> {
            fn exec<'a>(&'a self, s: &'a str, l: Duration) -> StepFuture<'a> {
                if s == "systemctl reload ssh" {
                    *self.0.cancel.lock().unwrap() = true;
                }
                self.0.exec(s, l)
            }
            fn verify_login(&self, l: Duration) -> LoginFuture<'_> {
                self.0.verify_login(l)
            }
            fn progress(&self, p: Phase, l: Option<u32>) {
                self.0.progress(p, l)
            }
            fn if_gone(&self, state: IfGone) {
                self.0.if_gone(state)
            }
            fn cancelled(&self) -> bool {
                self.0.cancelled()
            }
            fn elapsed(&self) -> Duration {
                self.0.elapsed()
            }
        }
        let out = run(&Stop(&env), &plan, Some(300), Duration::from_secs(240)).await;
        assert_eq!(
            out,
            Outcome::RolledBack {
                why: Failure::Cancelled
            }
        );
    }

    #[tokio::test]
    async fn the_run_limit_rolls_back_too() {
        let env = Fake::new();
        *env.clock.lock().unwrap() = Duration::from_secs(300);
        let out = go(&env, &ssh_plan()).await;
        // До первой записи — ничего не менялось.
        assert!(matches!(
            out,
            Outcome::NothingChanged {
                why: Failure::Timeout(_)
            }
        ));
    }

    #[test]
    fn expectations_read_sysctl_sshd_and_interfaces() {
        let ex = vec![
            Expect {
                measure_id: "a".into(),
                source: Source::Sysctl,
                key: "kernel.kptr_restrict".into(),
                want: Want::AtLeast(1),
            },
            Expect {
                measure_id: "b".into(),
                source: Source::SshdT,
                key: "maxauthtries".into(),
                want: Want::AtMost(4),
            },
            Expect {
                measure_id: "c".into(),
                source: Source::SshdT,
                key: "permitrootlogin".into(),
                want: Want::OneOf(vec!["no".into(), "prohibit-password".into()]),
            },
        ];
        let out = vec![
            "kernel.kptr_restrict=2\n".to_string(),
            "port 22\nmaxauthtries 3\npermitrootlogin prohibit-password\n".to_string(),
        ];
        assert!(check_expectations(&ex, &out));
        let bad_out = vec![
            out[0].clone(),
            "maxauthtries 6\npermitrootlogin no\n".to_string(),
        ];
        assert!(!check_expectations(&ex, &bad_out));
        // Нет ключа — не подтверждено.
        assert!(!check_expectations(&ex, &out[..1]));
        // Интерфейс с единицей — не ноль.
        let iface = vec!["/proc/sys/net/ipv4/conf/eth0/send_redirects:1\n".to_string()];
        assert!(!check_expectations(&[], &iface));
        let iface = vec!["/proc/sys/net/ipv4/conf/eth0/send_redirects:0\n".to_string()];
        assert!(check_expectations(&[], &iface));
    }

    #[test]
    fn the_dead_hand_countdown_does_not_go_below_zero() {
        assert_eq!(left(None, Duration::from_secs(10), 300), None);
        assert_eq!(
            left(Some(Duration::from_secs(10)), Duration::from_secs(40), 300),
            Some(270)
        );
        assert_eq!(
            left(Some(Duration::ZERO), Duration::from_secs(900), 300),
            Some(0)
        );
    }
}
