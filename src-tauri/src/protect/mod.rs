//! «Защита»: каталог мер и протоколов (#321, этап 1, К1).
//!
//! Каталог — **постоянные данные в коде**. По сети он не приходит, агент (MCP)
//! его не меняет и не читает, вывод сервера в него не попадает. Каждая команда
//! и каждый файл — шаблон, в который подставляются только число из заданных
//! пределов и выбор из закрытого списка (`Slot`). Строк от сервера, от агента и
//! из полей хоста в командах нет.
//!
//! Здесь только данные и строгая подстановка. Подготовка, прогон, «мёртвая
//! рука» и журнал — отдельные модули следующих задач; они берут отсюда всё, что
//! выполнят, и ничего не сочиняют сами.
//!
//! Сторожевой тест по всему каталогу (`tests`) — часть этой задачи: каталог без
//! него не принимается. Он держит правила документа `11-protection.md`:
//! первые слова команд из списка, нет загрузки из сети в оболочку, пути из
//! списка каталогов, у каждой меры есть проверка и откат, у мер, которыми можно
//! запереть себя, есть «мёртвая рука».

mod catalog;
pub mod plan;
pub mod prepare;
pub mod probe;
pub mod run;

pub use catalog::{
    measure_for_finding, offered, offered_with, protocol, protocols, BRUTEFORCE_LIVE_CHECKED,
};

use serde::Serialize;

/// Что подставляется в шаблон. Больше ничего.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Param {
    /// Целое в пределах (порт 1–65535, прежнее значение sysctl и т. п.).
    Number { min: i64, max: i64 },
    /// Одно из закрытого списка.
    Choice { options: &'static [&'static str] },
}

/// Значение, пришедшее в шаблон.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Number(i64),
    Word(String),
}

/// Именованное место в шаблоне: `{имя}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Slot {
    pub name: &'static str,
    pub param: Param,
}

/// Что подаётся на вход команды.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stdin {
    /// Ничего.
    None,
    /// Тело файла, собранное из строк мер; через оболочку с подстановками не
    /// проходит — уходит на вход команды как есть.
    FileBody,
}

/// Команда на сервере.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Cmd {
    pub template: &'static str,
    pub slots: &'static [Slot],
    pub stdin: Stdin,
}

impl Cmd {
    pub const fn plain(template: &'static str) -> Self {
        Self {
            template,
            slots: &[],
            stdin: Stdin::None,
        }
    }
}

/// Почему подставить не удалось.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// В шаблоне есть `{имя}`, которого нет среди `slots`.
    UndeclaredSlot(String),
    /// Значение для объявленного места не дано.
    Missing(&'static str),
    /// Значение вне пределов или не из списка.
    OutOfRange(&'static str),
    /// Незакрытая или лишняя скобка.
    Braces,
}

/// Подставить значения в шаблон. Строго: всё объявленное должно быть дано и
/// проверено, лишних фигурных скобок быть не может.
pub fn render(cmd: &Cmd, values: &[(&'static str, Value)]) -> Result<String, RenderError> {
    let mut out = String::with_capacity(cmd.template.len());
    let mut rest = cmd.template;
    while let Some(open) = rest.find(['{', '}']) {
        if rest.as_bytes()[open] == b'}' {
            return Err(RenderError::Braces);
        }
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}').ok_or(RenderError::Braces)?;
        let name = &after[..close];
        if name.contains('{') {
            return Err(RenderError::Braces);
        }
        let slot = cmd
            .slots
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| RenderError::UndeclaredSlot(name.to_string()))?;
        let value = values
            .iter()
            .find(|(n, _)| *n == slot.name)
            .map(|(_, v)| v)
            .ok_or(RenderError::Missing(slot.name))?;
        match (slot.param, value) {
            (Param::Number { min, max }, Value::Number(n)) if (min..=max).contains(n) => {
                out.push_str(&n.to_string());
            }
            (Param::Choice { options }, Value::Word(w)) if options.contains(&w.as_str()) => {
                out.push_str(w);
            }
            _ => return Err(RenderError::OutOfRange(slot.name)),
        }
        rest = &after[close + 1..];
    }
    if rest.contains('}') {
        return Err(RenderError::Braces);
    }
    out.push_str(rest);
    Ok(out)
}

/// Как сравнивается действующее значение с нужным. Мера не ослабляет: значение
/// строже нужного остаётся как есть.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Cmp {
    Eq,
    /// Не меньше (строже — больше).
    AtLeast,
    /// Не больше (строже — меньше).
    AtMost,
}

/// Значение строки файла.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum Val {
    Number(i64),
    Word(&'static str),
    /// Выбор из закрытого списка; первое — по умолчанию.
    Choice(&'static [&'static str]),
}

/// Строка файла меры.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Line {
    /// Ключ: `kernel.randomize_va_space` или `PasswordAuthentication`.
    pub key: &'static str,
    pub value: Val,
    pub cmp: Cmp,
}

/// Условие, без которого мера недоступна. Проверяет подготовка (К4) по закрытым
/// пробам; здесь — только имена.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Condition {
    /// Есть systemd (иначе «мёртвую руку» завести нечем).
    Systemd,
    /// Каталог `sshd_config.d` подключён директивой `Include`.
    SshdIncludeDir,
    /// Нет остатка прошлого отката (таймера и каталога).
    NoRollbackLeftover,
    /// Darwaza вошла на сервер по ключу (знает ядро, не сервер; требование 14).
    LoggedInByKey,
    /// В `AuthenticationMethods` нет `keyboard-interactive`.
    NoKeyboardInteractiveMethod,
    /// Вошли не под root и `sudo` работает: только тогда допустим `no` у root.
    NonRootWithSudo,
    /// Есть `apt-get` и `dpkg`: Debian, Ubuntu и производные (П3, П2).
    DebianFamily,
    /// Таймеры apt не замаскированы: маску поставил хозяин сервера (П3).
    TimersNotMasked,
    /// `ufw` установлен (пакет протокол не ставит) (П2).
    UfwInstalled,
    /// Нет своих правил iptables/nftables и firewalld (П2).
    NoOtherFirewall,
    /// ufw сейчас выключен (П2).
    UfwInactive,
    /// Сервер не пересылает пакеты для чужих нужд: только Docker или ничего (П2).
    NoForwarding,
    /// Вход не по IPv6 при `IPV6=no` в ufw (П2).
    Ipv6Covered,
    /// Порт SSH известен (из `sshd -T` или входа) (П2).
    SshPortKnown,
    /// Нет чужого fail2ban и sshguard: пакет либо отсутствует, либо его ставила
    /// сама мера (метка), и тогда мера доступна снова (П5).
    NoForeignBruteforce,
    /// fail2ban либо отсутствует, либо его ставила мера (метка): снятие выключает
    /// службу целиком, и чужую оно трогать не вправе (П5, снятие).
    BruteforceIsOurs,
    /// Есть `nft` или `iptables`: пакет nftables мера не ставит (П5).
    BanProgramPresent,
}

/// Чем проверяется, что мера действует.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Check {
    /// `sysctl -n <ключ>`: число сравнивается с нужным.
    Sysctl,
    /// `sshd -T`: строка с ключом в нижнем регистре.
    SshdEffective,
    /// `apt-config dump`, пакет и таймеры apt (П3).
    Apt,
    /// `ufw status` и правила Darwaza (П2).
    Ufw,
    /// fail2ban: служба, наш файл и jail sshd (П5).
    Fail2ban,
}

/// Как откатывается мера. Откат — постоянная команда и не зависит от вывода сервера.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Rollback {
    /// Вернуть прежние числа, запомненные при подготовке, и убрать свой файл.
    PriorNumbers { restore: Cmd },
    /// Вернуть прежний файл (копия в `/run/darwaza-protect/`) или убрать новый.
    PriorFile { restore: Cmd },
    /// Значения у интерфейсов: сохранены постоянным циклом, возвращаются им же.
    /// `numbers` — прежние числа ключей `all`/`default` (как у `PriorNumbers`).
    SavedInterfaceValues {
        save: Cmd,
        restore: Cmd,
        numbers: Cmd,
    },
}

/// Мера: одно изменение с проверкой до и после и откатом.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Measure {
    /// Постоянный идентификатор: `kernel.d1`, `ssh.a1-password`.
    pub id: &'static str,
    /// Находки аудита, которые мера закрывает.
    pub findings: &'static [&'static str],
    /// Ключ названия в локалях окна.
    pub title_key: &'static str,
    /// Ключ предупреждения о последствиях («закроется для всех пользователей»).
    pub consequence_key: Option<&'static str>,
    pub lines: &'static [Line],
    /// Нули тем же ключам у каждого нынешнего интерфейса (только П4, D6).
    pub per_interface: Option<&'static [&'static str]>,
    pub conditions: &'static [Condition],
    pub check: Check,
    pub rollback: Rollback,
    /// Значение из выбора, для которого нужно своё условие: `("no", NonRootWithSudo)`.
    pub choice_requires: &'static [(&'static str, Condition)],
    /// Необязательная мера: включается галочкой.
    pub optional: bool,
}

impl Measure {
    /// Значения выбора, для которых нужно своё условие.
    pub fn choices_needing(&self) -> impl Iterator<Item = (&'static str, Condition)> + '_ {
        self.choice_requires.iter().copied()
    }
}

/// Файл, который пишет протокол: один на протокол.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedFile {
    pub path: &'static str,
    /// Постоянный заголовок файла.
    pub header: &'static str,
    /// Разделитель ключа и значения в строке: ` = ` (sysctl) или пробел (sshd).
    pub separator: &'static str,
    /// Запись целиком во временный файл рядом и переименование.
    pub write: Cmd,
    pub commit: Cmd,
    /// Проверка синтаксиса до применения (`sshd -t`).
    pub validate: Option<Cmd>,
    /// Применение: `sysctl -p <файл>` или `systemctl reload`.
    pub apply: Cmd,
    /// Копия прежнего файла перед записью (и создание каталога копий).
    pub stage: Cmd,
    pub backup: Cmd,
    /// Убрать свой файл («Снять меры»).
    pub remove: Cmd,
    /// Файлы, которые система читает позже нашего: если они задают тот же ключ
    /// иначе, мера «после перезагрузки вернётся» и «держится» не получает.
    pub read_later: &'static [&'static str],
}

/// «Мёртвая рука»: таймер на сервере, который сам вернёт прежнее.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadHand {
    /// Постоянное имя таймера протокола.
    pub unit: &'static str,
    pub seconds: u32,
    pub arm: Cmd,
    pub disarm: Cmd,
    /// Постоянная команда отката, которую выполнит таймер.
    pub rollback: Cmd,
}

/// Протокол: меры под одну цель, в нужном порядке.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Protocol {
    /// Постоянный идентификатор: `ssh`, `kernel`.
    pub id: &'static str,
    /// Номер из каталога документа: `П1`, `П4`.
    pub number: &'static str,
    pub title_key: &'static str,
    pub file: ManagedFile,
    pub measures: &'static [Measure],
    /// Можно запереть себя: нужна «мёртвая рука» и условия входа.
    pub can_lock_out: bool,
    pub dead_hand: Option<DeadHand>,
    /// Место в очереди протоколов.
    pub order: u8,
    /// Общие условия всего протокола: что должно быть верно для установки.
    pub conditions: &'static [Condition],
    /// Условия снятия — свой список, а не часть условий установки: те охраняют то,
    /// что мера сделает, а снятие только возвращает прежнее, и появившееся на
    /// сервере после установки запирать его не должно. Здесь лишь то, без чего
    /// команды снятия не выполнятся или повредят.
    pub removal_conditions: &'static [Condition],
}

impl Protocol {
    /// Тело файла для выбранных мер. Строки — в постоянном порядке каталога;
    /// значения выбора — из `choices` (иначе первое из списка). Строка, которую
    /// сервер уже держит строже, в файл не попадает (`prior` — действующие
    /// значения из подготовки: ключ → число).
    pub fn file_body(
        &self,
        chosen: &[&str],
        choices: &[(&str, &str)],
        prior: &[(&str, i64)],
    ) -> String {
        self.file_body_partial(chosen, choices, prior, &[], &[])
    }

    /// То же, но у мер из `partial` (прежние, не выбранные теперь) берутся только
    /// те строки, что уже стоят в нашем файле (`existing`: ключ и значение): из
    /// каталога, построчно. Мера целиком в файл не возвращается — иначе строка,
    /// которую прежний прогон не писал (сервер держал строже), появилась бы вдруг.
    pub fn file_body_partial(
        &self,
        chosen: &[&str],
        choices: &[(&str, &str)],
        prior: &[(&str, i64)],
        partial: &[&str],
        existing: &[(String, String)],
    ) -> String {
        let mut body = String::from(self.file.header);
        for measure in self.measures.iter().filter(|m| chosen.contains(&m.id)) {
            let only_existing = partial.contains(&measure.id);
            for line in measure.lines {
                if only_existing {
                    let stands = existing.iter().any(|(k, v)| {
                        k == line.key
                            && match line.value {
                                Val::Number(n) => v.parse::<i64>().is_ok_and(|h| h == n),
                                Val::Word(w) => v == w,
                                Val::Choice(options) => options.contains(&v.as_str()),
                            }
                    });
                    if !stands {
                        continue;
                    }
                }
                let value = match line.value {
                    Val::Number(n) => {
                        // Строка, которая уже в файле, остаётся без пересчёта.
                        if let Some((_, current)) = prior
                            .iter()
                            .find(|(k, _)| *k == line.key)
                            .filter(|_| !only_existing)
                        {
                            let stricter = match line.cmp {
                                Cmp::Eq => false,
                                Cmp::AtLeast => *current > n,
                                Cmp::AtMost => *current < n,
                            };
                            if stricter {
                                continue;
                            }
                        }
                        n.to_string()
                    }
                    Val::Word(w) => w.to_string(),
                    Val::Choice(options) => choices
                        .iter()
                        .find(|(k, _)| *k == line.key)
                        .map(|(_, v)| *v)
                        .filter(|v| options.contains(v))
                        .unwrap_or(options[0])
                        .to_string(),
                };
                body.push_str(line.key);
                body.push_str(self.file.separator);
                body.push_str(&value);
                body.push('\n');
            }
        }
        body
    }
}

#[cfg(test)]
mod tests;
