//! Сторожевой тест каталога «Защиты» (требование 2 из `11-protection.md`).
//!
//! Он проходит по **всем** командам и файлам каталога. Добавил меру — тест
//! проверит её сам; не проходит — меру не принимают, а не тест правят.

use super::*;

/// Программы, которые каталог вправе вызвать первым словом команды.
const PROGRAMS: &[&str] = &[
    "sysctl",
    "install",
    "mv",
    "cp",
    "rm",
    "test",
    "sshd",
    "systemctl",
    "systemd-run",
    "grep",
    "/bin/sh",
    "apt-get",
    "apt-config",
    "dpkg",
    "ufw",
    "fail2ban-client",
    "true",
];

/// Имена, которым можно стоять перед командой (`env ИМЯ=значение …`, `while IFS=: read`).
const ENV_NAMES: &[&str] = &["IFS", "DEBIAN_FRONTEND"];

/// Слова оболочки, после которых начинается следующая команда.
const SHELL_WORDS: &[&str] = &[
    "if", "then", "else", "fi", "do", "done", "case", "esac", "while", "read", "echo", "!",
];

/// Каталоги, куда каталог вправе писать, читать и откуда удалять.
const PATH_PREFIXES: &[&str] = &[
    "/etc/sysctl.d/",
    "/etc/sysctl.conf",
    "/etc/ssh/sshd_config.d/",
    "/etc/apt/apt.conf.d/",
    "/etc/fail2ban/jail.d/",
    "/var/lib/darwaza-protect",
    "/run/darwaza-protect",
    "/proc/sys/net/ipv4/conf/",
    "/bin/sh",
    "/dev/stdin",
];

fn all_commands(p: &Protocol) -> Vec<Cmd> {
    // У П2 файла нет: заглушка не команда.
    let mut v = if p.file.path.is_empty() {
        Vec::new()
    } else {
        vec![
            p.file.write,
            p.file.commit,
            p.file.apply,
            p.file.stage,
            p.file.backup,
            p.file.remove,
        ]
    };
    v.extend(p.file.validate);
    if let Some(d) = p.dead_hand {
        v.extend([d.arm, d.disarm, d.rollback]);
    }
    for m in p.measures {
        match m.rollback {
            Rollback::PriorNumbers { restore } | Rollback::PriorFile { restore } => v.push(restore),
            Rollback::SavedInterfaceValues {
                save,
                restore,
                numbers,
            } => v.extend([save, restore, numbers]),
        }
    }
    v
}

/// Режет строку на простые команды по `; | & \n )` и `$(`. Принцип: чего сторож
/// не понял, на том он падает, а не молчит.
///
/// - В двойных кавычках разделители — часть текста (`grep -E "a|b (c)"`), кроме
///   `$(…)`: подстановка открывает новую команду, внутри неё кавычки начинаются заново.
/// - В одинарных кавычках разбор прежний: там живёт тело `sh -ec '…'`, это те же
///   команды, `"` — просто буква, стек подстановок не трогается.
/// - Одинарная кавычка внутри двойных — буква; сама кавычка отдаётся пробелом.
/// - Обратная косая и обратная кавычка — паника: что они значат для оболочки,
///   сторож не знает. Каждое `/bin/sh` — только `/bin/sh -ec '`.
/// - Остаток строки в двойных кавычках после подстановки не содержит разделителей,
///   а в конце кавычки закрыты и стек пуст — иначе паника.
fn split_simple_commands(s: &str) -> Vec<String> {
    assert!(
        !s.contains('\\') && !s.contains('`'),
        "сторож не разбирает обратную косую и обратную кавычку: {s}"
    );
    assert_eq!(
        s.matches("/bin/sh").count(),
        s.matches("/bin/sh -ec '").count(),
        "`/bin/sh` допустим только как `/bin/sh -ec '…'`: {s}"
    );
    let s = s.replace("/bin/sh -ec", ";");
    let mut parts = vec![String::new()];
    // Часть, начатая внутри двойных кавычек после `)`, — остаток строки, а не команда.
    let mut tail = vec![false];
    // Для каждой открытой `$(` — были ли мы в двойных кавычках снаружи.
    let mut stack: Vec<bool> = Vec::new();
    let (mut in_dq, mut in_sq) = (false, false);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let cut = |parts: &mut Vec<String>, tail: &mut Vec<bool>, is_tail: bool| {
            parts.push(String::new());
            tail.push(is_tail);
        };
        if c == '$' && chars.get(i + 1) == Some(&'(') {
            if !in_sq {
                stack.push(in_dq);
                in_dq = false;
            }
            cut(&mut parts, &mut tail, false);
            i += 2;
            continue;
        }
        if c == '\'' && !in_dq {
            in_sq = !in_sq;
            parts.last_mut().expect("часть есть всегда").push(' ');
        } else if c == '"' && !in_sq {
            in_dq = !in_dq;
            parts.last_mut().expect("часть есть всегда").push(c);
        } else if !in_dq && matches!(c, ';' | '|' | '&' | '\n') {
            cut(&mut parts, &mut tail, false);
        } else if !in_dq && c == ')' {
            if !in_sq {
                if let Some(outer) = stack.pop() {
                    in_dq = outer;
                }
            }
            cut(&mut parts, &mut tail, in_dq);
        } else {
            parts.last_mut().expect("часть есть всегда").push(c);
        }
        i += 1;
    }
    assert!(
        !in_dq && !in_sq && stack.is_empty(),
        "кавычки или подстановка не закрыты: {s}"
    );
    for (p, t) in parts.iter().zip(&tail) {
        assert!(
            !*t || !p.contains([';', '|', '&', '\n', ')']),
            "после подстановки в кавычках остался разделитель: {s}"
        );
    }
    parts
        .into_iter()
        .zip(tail)
        .filter_map(|(p, t)| (!t).then_some(p))
        .collect()
}

/// Первые слова каждой простой команды внутри шаблона, включая тело `sh -c '…'`.
fn leading_words(template: &str) -> Vec<String> {
    // Тело `sh -c '…'` — те же команды: после `-c` начинается новая простая команда,
    // иначе программа внутри (после `systemd-run … /bin/sh -ec`) осталась бы невидимой.
    // `$(…)` — тоже команда: подстановка открывает новую, `)` её закрывает.
    let mut out = Vec::new();
    for part in split_simple_commands(template) {
        let mut words = part.split_whitespace().peekable();
        let mut after_case = false;
        while let Some(w) = words.peek() {
            // `echo` и `read` — сами команды: их остаётся сверить, а не пропускать,
            // иначе первым словом оказались бы их аргументы (`echo "$v"` → `$v`).
            // `while` — как `if`: после него идёт команда, её и сверяем.
            if SHELL_WORDS.contains(w) && !PROGRAMS.contains(w) && !matches!(*w, "echo" | "read") {
                after_case |= *w == "case";
                words.next();
            } else {
                break;
            }
        }
        // После `case` идёт не команда, а проверяемое значение (`"$f" in`).
        if after_case {
            continue;
        }
        // `env ИМЯ=значение … команда`: само `env` и пары пропускаем, сверяем команду.
        if words.peek() == Some(&"env") {
            words.next();
        }
        // Пары `ИМЯ=значение` перед командой пропускаются только для названных имён:
        // под `PATH=` или `LD_PRELOAD=` запустится чужая программа, и пара должна
        // стать первым словом и уронить тест.
        while words
            .peek()
            .is_some_and(|w| w.split_once('=').is_some_and(|(k, _)| ENV_NAMES.contains(&k)))
        {
            words.next();
        }
        if let Some(w) = words.next() {
            // Кавычки вокруг слова — не часть имени: `"$x"` остаётся `$x` и в список не войдёт.
            let w = w.trim_matches('"');
            if !w.is_empty() {
                out.push(w.to_string());
            }
        }
    }
    out
}

#[test]
fn the_guard_sees_commands_inside_substitutions() {
    let words = leading_words("echo \"x $(reboot)\"");
    assert_eq!(words, ["echo", "reboot"]);
    let words = leading_words("echo \"y $(systemctl is-enabled a || reboot)\"");
    assert!(words.contains(&"reboot".to_string()), "{words:?}");
    assert!(words.contains(&"systemctl".to_string()));
    // Переменная на месте команды и команда после `env ИМЯ=значение` не проходят.
    assert_eq!(leading_words("\"$x\" --flag"), ["$x"]);
    assert_eq!(leading_words("env X=1 reboot"), ["X=1"]);
    assert_eq!(leading_words("PATH=/tmp/x grep a f"), ["PATH=/tmp/x"]);
    assert_eq!(leading_words("LD_PRELOAD=/tmp/x.so systemctl reload ssh"), ["LD_PRELOAD=/tmp/x.so"]);
    assert_eq!(leading_words("env env reboot"), ["env"]);
    assert_eq!(leading_words("env DEBIAN_FRONTEND=noninteractive apt-get install"), ["apt-get"]);
    assert!(leading_words("case \"$f\" in").is_empty());
}

#[test]
fn the_guard_understands_quotes() {
    // Разделители внутри двойных кавычек — часть регулярки, а не новая команда.
    let line = "apt-config dump | grep -E \"^APT::Periodic::(Update-Package-Lists|Unattended-Upgrade) \"";
    assert_eq!(leading_words(line), ["apt-config", "grep"]);
    // Но подстановка внутри кавычек по-прежнему видна, и после неё кавычки продолжаются.
    let words = leading_words("echo \"a|b $(reboot) c d\" | wc");
    assert_eq!(words, ["echo", "reboot", "wc"]);
    // Вне кавычек `|` по-прежнему режет.
    assert_eq!(leading_words("a | b"), ["a", "b"]);
    // Одинарные кавычки не открывают «строку»: команда после них видна.
    assert_eq!(leading_words("grep -c '\"' f | reboot"), ["grep", "reboot"]);
    assert!(leading_words("/bin/sh -ec 'true; reboot'").contains(&"reboot".to_string()));
    // `while` не прячет команду после себя.
    assert_eq!(leading_words("while reboot; do true; done"), ["reboot", "true"]);
    assert_eq!(leading_words("while IFS=: read -r f v"), ["read"]);
}

#[test]
#[should_panic(expected = "обратную косую")]
fn the_guard_refuses_backslashes() {
    leading_words("echo \\\" ; reboot ; echo \\\"");
}

#[test]
fn the_guard_sees_past_a_paren_in_single_quotes() {
    // Скобка в одинарных кавычках не закрывает подстановку.
    let words = leading_words("echo \"x $(grep ')' f; reboot)\"");
    assert!(words.contains(&"reboot".to_string()), "{words:?}");
}

#[test]
#[should_panic(expected = "после подстановки")]
fn the_guard_refuses_case_in_substitution() {
    leading_words("echo \"x $(case $a in b) reboot;; esac)\"");
}

#[test]
#[should_panic(expected = "/bin/sh")]
fn the_guard_refuses_sh_with_double_quotes() {
    leading_words("systemd-run --on-active=5 /bin/sh -ec \"true ; reboot\"");
}

#[test]
fn every_program_comes_from_the_allowed_list() {
    for p in protocols() {
        for cmd in all_commands(p) {
            for first in leading_words(cmd.template) {
                // Куски разбора, которые не программы.
                if first.starts_with("/proc/") {
                    continue;
                }
                if first == "-ec" || first == "<" {
                    continue;
                }
                assert!(
                    PROGRAMS.contains(&first.as_str())
                        || SHELL_WORDS.contains(&first.as_str())
                        || first.starts_with("/proc/sys/net/ipv4/conf/")
                        || first.starts_with('['),
                    "программа «{first}» не из списка: {}",
                    cmd.template
                );
            }
        }
    }
}

#[test]
fn nothing_is_fetched_from_the_network_or_run_through_a_shell_pipe() {
    for p in protocols() {
        for cmd in all_commands(p) {
            let t = cmd.template.to_lowercase();
            for bad in [
                "curl", "wget", " nc ", "ncat", " ssh ", "scp", "eval", "base64", "python", "perl",
                "$(", "`", "<(", "| sh", "| bash", "|sh", "|bash", "sudo",
            ] {
                assert!(!t.contains(bad), "«{bad}» в команде: {}", cmd.template);
            }
        }
    }
}

#[test]
fn never_touches_what_the_document_forbids() {
    for p in protocols() {
        for cmd in all_commands(p) {
            let t = cmd.template;
            // `--system` перечитывает все файлы и сбрасывает то, что выставил Docker;
            // `restart` у sshd рвёт сессии; пересылку пакетов (D8) не трогаем никогда.
            assert!(!t.contains("--system"), "{t}");
            // `restart` у sshd рвёт сессии; перезапуск своего fail2ban при откате — можно.
            assert!(!t.contains("restart") || (p.id == "bruteforce" && !t.contains("restart ssh")), "{t}");
            assert!(!t.contains("ip_forward"), "{t}");
            assert!(!t.contains("reboot"), "{t}");
            // csh и fish читают `!` по-своему даже внутри кавычек.
            assert!(!t.contains('!'), "{t}");
            assert!(!t.contains("sysctl -w") || p.id == "kernel", "{t}");
        }
        for m in p.measures {
            for line in m.lines {
                assert!(!line.key.contains("ip_forward"), "{}", m.id);
            }
        }
    }
}

#[test]
fn every_path_is_under_the_allowed_directories() {
    for p in protocols() {
        assert!(
            p.file.path.is_empty() || PATH_PREFIXES.iter().any(|d| p.file.path.starts_with(d)),
            "{}",
            p.file.path
        );
        for cmd in all_commands(p) {
            for word in cmd
                .template
                .split(|c: char| c.is_whitespace() || c == '\'' || c == '"')
            {
                if word.starts_with('/') && word.len() > 1 && !word.starts_with("/bin/") {
                    assert!(
                        PATH_PREFIXES.iter().any(|d| word.starts_with(d)),
                        "путь «{word}» вне списка каталогов: {}",
                        cmd.template
                    );
                }
            }
        }
    }
}

#[test]
fn every_slot_in_a_template_is_declared_and_nothing_else_has_braces() {
    for p in protocols() {
        for cmd in all_commands(p) {
            // Тело файла уходит на вход, а не в строку команды.
            let mut values = Vec::new();
            for slot in cmd.slots {
                let v = match slot.param {
                    Param::Number { min, .. } => Value::Number(min),
                    Param::Choice { options } => Value::Word(options[0].to_string()),
                };
                values.push((slot.name, v));
            }
            let text = render(&cmd, &values).unwrap_or_else(|e| {
                panic!("не подставляется ({e:?}): {}", cmd.template);
            });
            assert!(!text.contains('{') && !text.contains('}'), "{text}");
            // Каждое объявленное место действительно есть в шаблоне.
            for slot in cmd.slots {
                assert!(
                    cmd.template.contains(&format!("{{{}}}", slot.name)),
                    "лишнее место {} в {}",
                    slot.name,
                    cmd.template
                );
            }
        }
    }
}

#[test]
fn rendering_refuses_what_is_not_in_the_closed_set() {
    let cmd = Cmd {
        template: "systemctl reload {unit} {port}",
        slots: &[
            Slot {
                name: "unit",
                param: Param::Choice {
                    options: &["ssh", "sshd"],
                },
            },
            Slot {
                name: "port",
                param: Param::Number { min: 1, max: 65535 },
            },
        ],
        stdin: Stdin::None,
    };
    let ok = [
        ("unit", Value::Word("ssh".into())),
        ("port", Value::Number(22)),
    ];
    assert_eq!(render(&cmd, &ok).unwrap(), "systemctl reload ssh 22");

    // Всё, что может принести сервер или агент: подстановка команды, пробелы, пустое.
    for bad in [
        "ssh; reboot",
        "ssh && id",
        "$(id)",
        "ssh ",
        "",
        "SSH",
        "sshd\n",
    ] {
        let v = [
            ("unit", Value::Word(bad.into())),
            ("port", Value::Number(22)),
        ];
        assert_eq!(
            render(&cmd, &v),
            Err(RenderError::OutOfRange("unit")),
            "{bad:?}"
        );
    }
    for bad in [0, -1, 65536, i64::MAX] {
        let v = [
            ("unit", Value::Word("ssh".into())),
            ("port", Value::Number(bad)),
        ];
        assert_eq!(
            render(&cmd, &v),
            Err(RenderError::OutOfRange("port")),
            "{bad}"
        );
    }
    // Слово там, где нужно число, и число там, где слово.
    let v = [("unit", Value::Number(1)), ("port", Value::Number(22))];
    assert!(render(&cmd, &v).is_err());
    let v = [
        ("unit", Value::Word("ssh".into())),
        ("port", Value::Word("22".into())),
    ];
    assert!(render(&cmd, &v).is_err());
    // Не дано.
    assert_eq!(
        render(&cmd, &[("unit", Value::Word("ssh".into()))]),
        Err(RenderError::Missing("port"))
    );
    // Шаблон с необъявленным местом или разбитыми скобками не подставляется.
    for (t, want) in [
        ("echo {nope}", RenderError::UndeclaredSlot("nope".into())),
        ("echo {unit", RenderError::Braces),
        ("echo unit}", RenderError::Braces),
        ("echo {un{it}}", RenderError::Braces),
    ] {
        let c = Cmd {
            template: t,
            slots: cmd.slots,
            stdin: Stdin::None,
        };
        assert_eq!(render(&c, &ok), Err(want), "{t}");
    }
}

#[test]
fn every_measure_has_a_check_a_rollback_and_a_known_finding() {
    for p in protocols() {
        assert!(!p.measures.is_empty(), "{}", p.id);
        for m in p.measures {
            assert!(!m.findings.is_empty(), "{}: нет находки", m.id);
            // У П2 строк нет: правила живут в ufw.
            assert!(
                !m.lines.is_empty() || p.id == "firewall",
                "{}: нет строк",
                m.id
            );
            assert!(
                m.id.starts_with(p.id),
                "{}: id не из протокола {}",
                m.id,
                p.id
            );
            assert!(m.title_key.starts_with("protect.measure."), "{}", m.id);
            if let Some(key) = m.consequence_key {
                assert!(key.starts_with("protect.consequence."), "{}", m.id);
            }
            // Проверка соответствует виду файла; откат — постоянная команда.
            match (p.id, m.check) {
                ("kernel", Check::Sysctl)
                | ("ssh", Check::SshdEffective)
                | ("updates", Check::Apt)
                | ("firewall", Check::Ufw)
                | ("bruteforce", Check::Fail2ban) => {}
                other => panic!("{}: проверка {other:?} не к месту", m.id),
            }
            match (p.id, m.rollback) {
                ("kernel", Rollback::PriorNumbers { .. })
                | ("kernel", Rollback::SavedInterfaceValues { .. })
                | ("ssh", Rollback::PriorFile { .. })
                | ("updates", Rollback::PriorFile { .. })
                | ("firewall", Rollback::PriorFile { .. })
                | ("bruteforce", Rollback::PriorFile { .. }) => {}
                other => panic!("{}: откат {other:?} не к месту", m.id),
            }
            // Каждое значение выбора, требующее условия, действительно есть среди значений.
            for (choice, _) in m.choices_needing() {
                assert!(
                    m.lines
                        .iter()
                        .any(|l| matches!(l.value, Val::Choice(o) if o.contains(&choice))),
                    "{}: условие для несуществующего «{choice}»",
                    m.id
                );
            }
        }
        // Идентификаторы мер не повторяются.
        let mut ids: Vec<_> = p.measures.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), p.measures.len(), "{}", p.id);
    }
}

#[test]
fn a_protocol_that_can_lock_you_out_has_a_dead_hand_and_its_conditions() {
    for p in protocols() {
        assert_eq!(p.can_lock_out, p.dead_hand.is_some(), "{}", p.id);
        if p.can_lock_out {
            for need in [Condition::Systemd, Condition::NoRollbackLeftover] {
                assert!(p.conditions.contains(&need), "{}: нет {need:?}", p.id);
            }
            if p.id == "ssh" {
                assert!(p.conditions.contains(&Condition::SshdIncludeDir));
            }
            let d = p.dead_hand.unwrap();
            // Пять минут: меньше — не успеем, больше — долго сидеть без доступа.
            assert_eq!(d.seconds, 300);
            assert!(d.unit.starts_with("darwaza-rollback-"));
            // Таймер выполняет ту же постоянную команду, что и откат через сессию.
            assert!(d.arm.template.contains("--on-active="));
            assert!(d.arm.template.contains(d.unit));
            assert!(d.disarm.template.contains(d.unit));
            if p.id == "ssh" {
                let restore_steps = |t: &str| t.matches("cp -p /run/darwaza-protect").count();
                assert_eq!(
                    restore_steps(d.arm.template),
                    restore_steps(d.rollback.template)
                );
                assert!(d.rollback.template.contains("systemctl reload"));
            }
            if p.id == "firewall" {
                // Таймер выключает файрвол той же командой, что и откат через сессию.
                assert_eq!(d.rollback.template, "ufw disable");
                assert!(d.arm.template.ends_with("/bin/sh -ec 'ufw disable'"));
            }
        }
    }
    // Меры, которыми можно запереть себя, не живут в протоколе без «мёртвой руки».
    let ssh = protocol("ssh").unwrap();
    assert!(ssh.can_lock_out);
    assert!(!protocol("kernel").unwrap().can_lock_out);
}

#[test]
fn the_password_measures_need_what_the_document_says() {
    let ssh = protocol("ssh").unwrap();
    let by = |id: &str| ssh.measures.iter().find(|m| m.id == id).unwrap();
    let a1 = by("ssh.a1-password");
    assert!(a1.conditions.contains(&Condition::LoggedInByKey));
    assert!(by("ssh.a1-kbdinteractive")
        .conditions
        .contains(&Condition::NoKeyboardInteractiveMethod));
    // `PermitRootLogin no` только тому, кто вошёл не под root и у кого есть sudo.
    let a2 = by("ssh.a2");
    assert_eq!(a2.choice_requires, &[("no", Condition::NonRootWithSudo)]);
    let body = ssh.file_body(&["ssh.a2"], &[], &[]);
    assert!(
        body.contains("PermitRootLogin prohibit-password\n"),
        "{body}"
    );
    let body = ssh.file_body(&["ssh.a2"], &[("PermitRootLogin", "no")], &[]);
    assert!(body.contains("PermitRootLogin no\n"), "{body}");
    // Значение вне списка — как будто не выбрано.
    let body = ssh.file_body(&["ssh.a2"], &[("PermitRootLogin", "yes")], &[]);
    assert!(
        body.contains("PermitRootLogin prohibit-password\n"),
        "{body}"
    );
}

#[test]
fn the_ssh_file_is_one_and_ordered_and_the_kernel_file_is_not_the_same() {
    let ssh = protocol("ssh").unwrap();
    let kernel = protocol("kernel").unwrap();
    assert_eq!(
        ssh.file.path,
        "/etc/ssh/sshd_config.d/01-darwaza-harden.conf"
    );
    assert_eq!(kernel.file.path, "/etc/sysctl.d/90-darwaza-harden.conf");
    assert!(ssh.file.validate.is_some());
    assert_eq!(ssh.file.validate.unwrap().template, "sshd -t");
    // Применение sshd — перечитывание, не перезапуск; ядра — только свой файл.
    assert!(ssh.file.apply.template.starts_with("systemctl reload "));
    assert_eq!(
        kernel.file.apply.template,
        "sysctl -p /etc/sysctl.d/90-darwaza-harden.conf"
    );
    // Файл пишется во временный и переименовывается: не дописывается.
    for p in [ssh, kernel] {
        assert!(p.file.write.template.contains(".new"));
        assert!(p.file.commit.template.starts_with("mv -f "));
        assert_eq!(p.file.write.stdin, Stdin::FileBody);
        assert!(!p.file.write.template.contains(">>"));
        assert!(!p.file.write.template.contains("tee"));
    }
    // Тело в постоянном порядке каталога, заголовок первый, а повтор ничего не плодит.
    let ids: Vec<_> = ssh.measures.iter().map(|m| m.id).collect();
    let body = ssh.file_body(&ids, &[], &[]);
    assert!(body.starts_with("# Created by Darwaza"));
    let keys: Vec<_> = body
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "PasswordAuthentication",
            "KbdInteractiveAuthentication",
            "PermitRootLogin",
            "PermitEmptyPasswords",
            "PubkeyAuthentication",
            "MaxAuthTries",
            "X11Forwarding"
        ]
    );
    assert_eq!(body, ssh.file_body(&ids, &[], &[]));
}

#[test]
fn a_measure_never_weakens_what_is_already_stricter() {
    let kernel = protocol("kernel").unwrap();
    // ASLR уже 2 — своё значение 2 пишется (равно), kptr_restrict уже 2 — своя строка с 1 не нужна.
    let body = kernel.file_body(
        &["kernel.d4"],
        &[],
        &[("kernel.kptr_restrict", 2), ("kernel.dmesg_restrict", 0)],
    );
    assert!(!body.contains("kernel.kptr_restrict"), "{body}");
    assert!(body.contains("kernel.dmesg_restrict = 1\n"), "{body}");
    // Без сведений — пишем нужное.
    let body = kernel.file_body(&["kernel.d4"], &[], &[]);
    assert!(body.contains("kernel.kptr_restrict = 1\n"));
    // Для «не больше» строже — меньше: у MaxAuthTries 3 остаётся.
    let ssh = protocol("ssh").unwrap();
    let body = ssh.file_body(&["ssh.a6"], &[], &[("MaxAuthTries", 3)]);
    assert!(!body.contains("MaxAuthTries"), "{body}");
    let body = ssh.file_body(&["ssh.a6"], &[], &[("MaxAuthTries", 10)]);
    assert!(body.contains("MaxAuthTries 4\n"), "{body}");
}

#[test]
fn kernel_redirects_cover_all_default_and_each_interface() {
    let kernel = protocol("kernel").unwrap();
    let d6 = kernel
        .measures
        .iter()
        .find(|m| m.id == "kernel.d6")
        .unwrap();
    let keys: Vec<_> = d6.lines.iter().map(|l| l.key).collect();
    for want in [
        "net.ipv4.conf.all.accept_redirects",
        "net.ipv4.conf.default.accept_redirects",
        "net.ipv4.conf.all.send_redirects",
        "net.ipv4.conf.default.send_redirects",
        "net.ipv4.conf.all.accept_source_route",
    ] {
        assert!(keys.contains(&want), "{want}");
    }
    assert_eq!(
        d6.per_interface,
        Some(&["accept_redirects", "send_redirects"][..])
    );
    assert!(matches!(d6.rollback, Rollback::SavedInterfaceValues { .. }));
    // Пересылка пакетов не входит никуда.
    assert!(kernel
        .measures
        .iter()
        .all(|m| m.lines.iter().all(|l| !l.key.contains("forward"))));
}

#[test]
fn the_kernel_restore_key_set_covers_every_key_of_the_protocol() {
    // Откат берёт ключ из закрытого списка: ключ меры вне списка нельзя было бы вернуть.
    let kernel = protocol("kernel").unwrap();
    let Rollback::PriorNumbers { restore } = kernel
        .measures
        .iter()
        .find(|m| m.id == "kernel.d1")
        .unwrap()
        .rollback
    else {
        panic!("откат d1");
    };
    let Param::Choice { options } = restore.slots[0].param else {
        panic!("ключ откат");
    };
    for m in kernel.measures.iter().filter(|m| m.per_interface.is_none()) {
        for line in m.lines {
            assert!(options.contains(&line.key), "{} не откатить", line.key);
        }
    }
    for m in kernel.measures.iter().filter(|m| m.per_interface.is_some()) {
        // Эти ключи возвращает цикл по интерфейсам, а не `sysctl -w`: список не нужен.
        assert!(matches!(m.rollback, Rollback::SavedInterfaceValues { .. }));
    }
}

#[test]
fn findings_link_to_measures() {
    for (finding, protocol_id) in [
        ("D1", "kernel"),
        ("D2", "kernel"),
        ("D4", "kernel"),
        ("D6", "kernel"),
        ("D7", "kernel"),
        ("A1", "ssh"),
        ("A2", "ssh"),
        ("A3", "ssh"),
        ("A6", "ssh"),
        ("A7", "ssh"),
        ("A9", "ssh"),
        ("C5", "updates"),
        ("E5", "bruteforce"),
    ] {
        let (p, _) = measure_for_finding(finding).unwrap_or_else(|| panic!("{finding}"));
        assert_eq!(p.id, protocol_id, "{finding}");
    }
    // D3 и D5 — по галочке с предупреждением, но в первой версии не входят;
    // D8 не трогаем никогда.
    assert_eq!(measure_for_finding("E3").unwrap().0.id, "firewall");
    for none in ["D8", "", "x"] {
        assert!(measure_for_finding(none).is_none(), "{none}");
    }
    assert_eq!(protocols().len(), 5);
}

#[test]
fn files_have_a_constant_header_and_no_user_text() {
    for p in protocols() {
        // У П2 файла нет.
        if p.file.path.is_empty() {
            continue;
        }
        // Комментарии apt — `//`, остальных — `#`.
        assert!(
            p.file.header.starts_with("# Created by Darwaza")
                || p.file.header.starts_with("// Created by Darwaza")
        );
        assert!(p.file.header.ends_with('\n'));
        // Заголовок латиницей, без даты: кто создал, как убрать.
        assert!(p.file.header.is_ascii(), "{}", p.file.header);
        assert!(p.file.header.contains("Remove Darwaza measures"));
        assert!(!p.file.header.chars().any(|c| c.is_ascii_digit()));
        assert!(!p.file.header.contains('{'));
        for m in p.measures {
            for l in m.lines {
                // Ключ — слово без пробелов и подстановок.
                assert!(!l.key.is_empty());
                assert!(
                    l.key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == ':' || c == '-'),
                    "{}",
                    l.key
                );
                if let Val::Word(w) = l.value {
                    // Слово или значение apt в кавычках: `"1";`.
                    assert!(
                        w.chars()
                            .all(|c| c.is_ascii_lowercase() || matches!(c, '-' | '"' | ';' | '1')),
                        "{w}"
                    );
                }
            }
        }
    }
}

// ───────────────── готовые планы: то, что реально уйдёт на сервер ─────────────────

/// Программы шагов готового плана: каталог плюс то, что нужно метке, проверкам и уборке.
/// Каждое слово названо здесь явно: появилось новое — сначала сюда, потом в план.
const PLAN_PROGRAMS: &[&str] = &[
    "sysctl", "install", "mv", "cp", "rm", "test", "sshd", "systemctl", "systemd-run", "grep",
    "/bin/sh", "date", "stat", "touch", "sha256sum", "for", "echo", "exit", "apt-get",
    "apt-config", "dpkg", "ufw", "fail2ban-client", "command", "sleep", "nft", "iptables", "true",
];

/// Составные строки плана — только дословно из утверждённого текста.
fn approved_lines(p: &Protocol) -> Vec<String> {
    let mut v = vec![
        plan::LOCK_ACQUIRE.to_string(),
        plan::LOCK_RELEASE.to_string(),
        plan::cleanup_script(p),
        plan::verify_disarm_script(p),
    ];
    v.extend(plan::LEFTOVER_CLEANUP.lines().map(str::to_string));
    v
}

/// Строки скрипта без тела heredoc.
fn script_lines(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in script.lines() {
        if inside {
            if line == "DZEOF" {
                inside = false;
            }
            continue;
        }
        if line.contains("<<'DZEOF'") {
            inside = true;
            out.push(line.split("<<").next().unwrap_or("").trim().to_string());
            continue;
        }
        out.push(line.to_string());
    }
    out
}

#[test]
fn every_built_plan_runs_only_approved_programs() {
    use plan::{build, build_removal};
    let mut facts = plan::tests_facts();
    facts.sshd = Some(
        [
            ("port", "22"),
            ("permitrootlogin", "yes"),
            ("challengeresponseauthentication", "yes"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect(),
    );
    for p in protocols() {
        let ids: Vec<&str> = p.measures.iter().map(|m| m.id).collect();
        // Все меры разом, по одной, оба имени службы и все значения выбора.
        let mut selections: Vec<Vec<&str>> = vec![ids.clone()];
        selections.extend(ids.iter().map(|i| vec![*i]));
        let mut plans = Vec::new();
        for unit in [Some("ssh"), Some("sshd")] {
            facts.unit = unit;
            for sel in &selections {
                let choice_sets: Vec<Vec<(&str, &str)>> = std::iter::once(Vec::new())
                    .chain(p.measures.iter().flat_map(|m| {
                        m.lines.iter().filter_map(|l| match l.value {
                            Val::Choice(options) => Some(
                                options
                                    .iter()
                                    .map(|o| vec![(l.key, *o)])
                                    .collect::<Vec<_>>(),
                            ),
                            _ => None,
                        })
                    }).flatten())
                    .collect();
                for choices in &choice_sets {
                    plans.push(build(p, &facts, sel, choices).expect("план собирается"));
                }
            }
            plans.push(build_removal(p, &facts).expect("снятие собирается"));
        }
        assert!(!plans.is_empty());
        let approved = approved_lines(p);
        for plan in &plans {
            for step in plan.steps.iter().chain(plan.rollback.iter()) {
                // Ни `..`, ни путей вне списка.
                assert!(!step.script.contains(".."), "{}", step.script);
                for line in script_lines(&step.script) {
                    if line.is_empty() || approved.contains(&line) {
                        continue;
                    }
                    for first in leading_words(&line) {
                        if first.starts_with("/proc/")
                            || first == "-ec"
                            || first == "<"
                            || first.starts_with('[')
                            || first.bytes().all(|b| b.is_ascii_digit())
                        {
                            continue;
                        }
                        assert!(
                            PLAN_PROGRAMS.contains(&first.as_str())
                                || SHELL_WORDS.contains(&first.as_str()),
                            "программа «{first}» вне списка в шаге: {}",
                            step.script
                        );
                    }
                    // `systemd-run` запускает только `sh -c` с телом, которое видно выше.
                    if line.contains("systemd-run") {
                        assert!(line.contains("/bin/sh -ec"), "{line}");
                    }
                }
            }
        }
    }
}

// ───────────────── ключи каталога есть во всех шести локалях ─────────────────

pub(super) const LOCALES: [(&str, &str); 6] = [
    ("en", include_str!("../../../src/locales/en.ts")),
    ("ru", include_str!("../../../src/locales/ru.ts")),
    ("uz", include_str!("../../../src/locales/uz.ts")),
    ("kk", include_str!("../../../src/locales/kk.ts")),
    ("ky", include_str!("../../../src/locales/ky.ts")),
    ("tr", include_str!("../../../src/locales/tr.ts")),
];

/// Конец блока `{ … }`, начавшегося до `from` (скобки в строках не считаются).
fn block_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let (mut depth, mut i, mut in_str) = (1usize, from, false);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => depth += 1,
            b'}' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    text.len()
}

/// Есть ли в файле локали ключ `a.b.c` как вложенные объекты с конечной строкой.
/// Имя может встретиться раньше другим ключом (строка `hub.tab.protect: "…"`,
/// чужой вложенный блок): перебираются все совпадения, и в каждое можно спуститься.
pub(super) fn has_key(locale: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.split('.').collect();
    key_in(locale, 0, locale.len(), &parts)
}

fn key_in(locale: &str, start: usize, end: usize, parts: &[&str]) -> bool {
    let Some((part, tail)) = parts.split_first() else {
        return false;
    };
    let region = &locale[start..end];
    for name in [format!("{part}:"), format!("\"{part}\":")] {
        let mut at = 0;
        while let Some(i) = region[at..].find(&name) {
            let pos = at + i;
            at = pos + name.len();
            // Ключ начинается с начала строки (после отступа), а не внутри текста.
            let line_start = region[..pos].rfind('\n').map_or(0, |l| l + 1);
            if !region[line_start..pos].trim().is_empty() {
                continue;
            }
            let after = pos + name.len();
            let rest = region[after..].trim_start();
            if tail.is_empty() {
                if rest.starts_with('"') || rest.starts_with('`') {
                    return true;
                }
                continue;
            }
            if !rest.starts_with('{') {
                continue;
            }
            let open = start + after + (region[after..].len() - rest.len()) + 1;
            if key_in(locale, open, block_end(locale, open), tail) {
                return true;
            }
        }
    }
    false
}

#[test]
fn every_title_and_consequence_key_exists_in_all_six_locales() {
    let mut keys: Vec<String> = Vec::new();
    for p in protocols() {
        keys.push(p.title_key.to_string());
        for m in p.measures {
            keys.push(m.title_key.to_string());
            keys.extend(m.consequence_key.map(str::to_string));
        }
    }
    assert!(keys.len() > 10);
    let mut missing = Vec::new();
    for (name, text) in LOCALES {
        for key in &keys {
            if !has_key(text, key) {
                missing.push(format!("{name}: {key}"));
            }
        }
    }
    assert!(missing.is_empty(), "нет в локалях: {missing:#?}");
}

#[test]
fn the_locale_key_finder_does_not_find_what_is_not_there() {
    let text = "export default {\n  protect: {\n    measure: {\n      ssh: {\n        a3: \"x\",\n      },\n    },\n    consequence: {\n      ssh: {\n        x11Off: \"y\",\n      },\n    },\n  },\n};\n";
    assert!(has_key(text, "protect.measure.ssh.a3"));
    assert!(has_key(text, "protect.consequence.ssh.x11Off"));
    // Ключ из соседнего блока не засчитывается.
    assert!(!has_key(text, "protect.measure.ssh.x11Off"));
    assert!(!has_key(text, "protect.consequence.ssh.a3"));
    assert!(!has_key(text, "protect.measure.kernel.d1"));
    // То же имя раньше — как строка и как чужой блок: ищется дальше.
    let early = "export default {\n  hub: {\n    tab: {\n      protect: \"Tab\",\n    },\n    other: {\n      protect: {\n        measure: \"no\",\n      },\n    },\n  },\n  protect: {\n    measure: {\n      ssh: {\n        a3: \"x\",\n      },\n    },\n  },\n};\n";
    assert!(has_key(early, "protect.measure.ssh.a3"));
    assert!(!has_key(early, "protect.measure.ssh.a4"));
    assert!(!has_key(early, "protect.measure.kernel.d1"));
}

#[test]
fn the_bruteforce_protocol_is_hidden_and_refused_until_the_live_checks_pass() {
    // Пока флаг сброшен: нет в каталоге для окна, подготовка его не принимает.
    assert!(!offered_with(false, "bruteforce"));
    assert!(offered_with(true, "bruteforce"));
    for id in ["ssh", "kernel", "updates", "firewall"] {
        assert!(offered_with(false, id) && offered_with(true, id), "{id}");
    }
    let shown = prepare::catalog_view().iter().any(|p| p.id == "bruteforce");
    assert_eq!(shown, BRUTEFORCE_LIVE_CHECKED);
    assert_eq!(offered("bruteforce"), BRUTEFORCE_LIVE_CHECKED);
    // Сам протокол в каталоге ядра есть: его проверяют все остальные тесты как есть.
    assert!(protocol("bruteforce").is_some());
}
