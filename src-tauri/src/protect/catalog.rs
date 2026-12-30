//! Данные каталога: П4 «Ядро и сеть» и П1 «Вход по SSH» (приложение к
//! `11-protection.md`). Менять — только вместе с документом и сторожевым тестом.

use super::*;

// ───────────────────────────── П4. Ядро и сеть ─────────────────────────────

const KERNEL_FILE_PATH: &str = "/etc/sysctl.d/90-darwaza-harden.conf";

/// Все ключи П4, которые команды могут назвать: единственный список, из
/// которого берётся `{key}`.
const KERNEL_KEYS: &[&str] = &[
    "kernel.randomize_va_space",
    "fs.protected_symlinks",
    "fs.protected_hardlinks",
    "kernel.kptr_restrict",
    "kernel.dmesg_restrict",
    "net.ipv4.conf.all.accept_redirects",
    "net.ipv4.conf.default.accept_redirects",
    "net.ipv4.conf.all.send_redirects",
    "net.ipv4.conf.default.send_redirects",
    "net.ipv4.conf.all.accept_source_route",
    "net.ipv4.tcp_syncookies",
];

const KERNEL_RESTORE_CMD: Cmd = Cmd {
    template: "sysctl -w {key}={prior}",
    slots: &[
        Slot {
            name: "key",
            param: Param::Choice {
                options: KERNEL_KEYS,
            },
        },
        Slot {
            name: "prior",
            param: Param::Number { min: 0, max: 2 },
        },
    ],
    stdin: Stdin::None,
};

const KERNEL_RESTORE: Rollback = Rollback::PriorNumbers {
    restore: KERNEL_RESTORE_CMD,
};

/// Постоянный цикл по интерфейсам: сохранить нынешние значения.
const IFACE_SAVE: Cmd = Cmd::plain(
    "grep -H . /proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects \
     > /run/darwaza-protect/iface.prev",
);

/// Вернуть: только пути вида `…/conf/<имя>/accept_redirects|send_redirects`,
/// значение — одна цифра. Остальное в сохранённом файле игнорируется.
const IFACE_RESTORE: Cmd = Cmd::plain(
    "while IFS=: read -r f v; do case \"$f\" in \
     /proc/sys/net/ipv4/conf/*/accept_redirects|/proc/sys/net/ipv4/conf/*/send_redirects) \
     case \"$v\" in [0-9]) echo \"$v\" > \"$f\";; esac;; esac; done < /run/darwaza-protect/iface.prev",
);

/// По интерфейсам — только перенаправления: маршрутизация от источника у
/// интерфейса не находка (как в аудите), она задана у `all` и `default`.
const D6_INTERFACE_KEYS: &[&str] = &["accept_redirects", "send_redirects"];

const KERNEL_MEASURES: &[Measure] = &[
    Measure {
        id: "kernel.d1",
        findings: &["D1"],
        title_key: "protect.measure.kernel.d1",
        consequence_key: None,
        lines: &[Line {
            key: "kernel.randomize_va_space",
            value: Val::Number(2),
            cmp: Cmp::AtLeast,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::Sysctl,
        rollback: KERNEL_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "kernel.d2",
        findings: &["D2"],
        title_key: "protect.measure.kernel.d2",
        consequence_key: None,
        lines: &[
            Line {
                key: "fs.protected_symlinks",
                value: Val::Number(1),
                cmp: Cmp::AtLeast,
            },
            Line {
                key: "fs.protected_hardlinks",
                value: Val::Number(1),
                cmp: Cmp::AtLeast,
            },
        ],
        per_interface: None,
        conditions: &[],
        check: Check::Sysctl,
        rollback: KERNEL_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "kernel.d4",
        findings: &["D4"],
        title_key: "protect.measure.kernel.d4",
        consequence_key: None,
        lines: &[
            Line {
                key: "kernel.kptr_restrict",
                value: Val::Number(1),
                cmp: Cmp::AtLeast,
            },
            Line {
                key: "kernel.dmesg_restrict",
                value: Val::Number(1),
                cmp: Cmp::AtLeast,
            },
        ],
        per_interface: None,
        conditions: &[],
        check: Check::Sysctl,
        rollback: KERNEL_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        // Одного `all = 0` мало: ядро учитывает и значение самого интерфейса.
        id: "kernel.d6",
        findings: &["D6"],
        title_key: "protect.measure.kernel.d6",
        consequence_key: None,
        lines: &[
            Line {
                key: "net.ipv4.conf.all.accept_redirects",
                value: Val::Number(0),
                cmp: Cmp::AtMost,
            },
            Line {
                key: "net.ipv4.conf.default.accept_redirects",
                value: Val::Number(0),
                cmp: Cmp::AtMost,
            },
            Line {
                key: "net.ipv4.conf.all.send_redirects",
                value: Val::Number(0),
                cmp: Cmp::AtMost,
            },
            Line {
                key: "net.ipv4.conf.default.send_redirects",
                value: Val::Number(0),
                cmp: Cmp::AtMost,
            },
            Line {
                key: "net.ipv4.conf.all.accept_source_route",
                value: Val::Number(0),
                cmp: Cmp::AtMost,
            },
        ],
        per_interface: Some(D6_INTERFACE_KEYS),
        conditions: &[],
        check: Check::Sysctl,
        rollback: Rollback::SavedInterfaceValues {
            save: IFACE_SAVE,
            restore: IFACE_RESTORE,
            // `all` и `default` возвращаются теми же числами, что у остальных мер.
            numbers: KERNEL_RESTORE_CMD,
        },
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "kernel.d7",
        findings: &["D7"],
        title_key: "protect.measure.kernel.d7",
        consequence_key: None,
        lines: &[Line {
            key: "net.ipv4.tcp_syncookies",
            value: Val::Number(1),
            cmp: Cmp::AtLeast,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::Sysctl,
        rollback: KERNEL_RESTORE,
        choice_requires: &[],
        optional: false,
    },
];

const KERNEL: Protocol = Protocol {
    id: "kernel",
    number: "П4",
    title_key: "protect.protocol.kernel",
    file: ManagedFile {
        path: KERNEL_FILE_PATH,
        header: "# Created by Darwaza (kernel and network protection). Rewritten as a whole by the app.\n\
                 # To remove: Darwaza, \"Remove Darwaza measures\", or delete this file.\n",
        separator: " = ",
        write: Cmd {
            template: "install -m 0644 /dev/stdin /etc/sysctl.d/.90-darwaza-harden.conf.new",
            slots: &[],
            stdin: Stdin::FileBody,
        },
        commit: Cmd::plain(
            "mv -f /etc/sysctl.d/.90-darwaza-harden.conf.new /etc/sysctl.d/90-darwaza-harden.conf",
        ),
        validate: None,
        // Только свой файл: `sysctl --system` перечитал бы все и сбросил то,
        // что Docker выставил на ходу.
        apply: Cmd::plain("sysctl -p /etc/sysctl.d/90-darwaza-harden.conf"),
        stage: Cmd::plain("install -d -m 0700 /run/darwaza-protect"),
        // Прежняя копия убирается первой: иначе при отсутствии файла откат
        // вернул бы чужую, оставшуюся от прошлого прогона.
        backup: Cmd::plain(
            "rm -f /run/darwaza-protect/90-darwaza-harden.conf.prev; \
             if test -e /etc/sysctl.d/90-darwaza-harden.conf; then \
             cp -p /etc/sysctl.d/90-darwaza-harden.conf /run/darwaza-protect/90-darwaza-harden.conf.prev; fi",
        ),
        remove: Cmd::plain("rm -f /etc/sysctl.d/90-darwaza-harden.conf"),
        read_later: &["/etc/sysctl.conf", "/etc/sysctl.d"],
    },
    measures: KERNEL_MEASURES,
    can_lock_out: false,
    dead_hand: None,
    order: 2,
    conditions: &[Condition::NoRollbackLeftover],
    removal_conditions: &[Condition::NoRollbackLeftover],
};

// ───────────────────────────── П1. Вход по SSH ─────────────────────────────

const SSH_FILE_PATH: &str = "/etc/ssh/sshd_config.d/01-darwaza-harden.conf";

/// Служба sshd называется `ssh` (Debian, Ubuntu) или `sshd` (RHEL): выбор из двух.
const SSH_UNIT_SLOT: Slot = Slot {
    name: "unit",
    param: Param::Choice {
        options: &["ssh", "sshd"],
    },
};

/// Вернуть прежний свой файл или убрать новый, затем перечитать настройки.
/// Её же выполняет таймер «мёртвой руки».
const SSH_ROLLBACK: Cmd = Cmd {
    template: "/bin/sh -ec 'if test -e /run/darwaza-protect/01-darwaza-harden.conf.prev; then \
               cp -p /run/darwaza-protect/01-darwaza-harden.conf.prev \
               /etc/ssh/sshd_config.d/01-darwaza-harden.conf; \
               else rm -f /etc/ssh/sshd_config.d/01-darwaza-harden.conf; fi; \
               systemctl reload {unit}'",
    slots: &[SSH_UNIT_SLOT],
    stdin: Stdin::None,
};

const SSH_RESTORE: Rollback = Rollback::PriorFile {
    restore: SSH_ROLLBACK,
};

const SSH_MEASURES: &[Measure] = &[
    Measure {
        id: "ssh.a1-password",
        findings: &["A1"],
        title_key: "protect.measure.ssh.a1-password",
        consequence_key: Some("protect.consequence.ssh.passwordOff"),
        lines: &[Line {
            key: "PasswordAuthentication",
            value: Val::Word("no"),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        conditions: &[Condition::LoggedInByKey],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "ssh.a1-kbdinteractive",
        findings: &["A1"],
        title_key: "protect.measure.ssh.a1-kbdinteractive",
        consequence_key: Some("protect.consequence.ssh.kbdInteractiveOff"),
        lines: &[Line {
            key: "KbdInteractiveAuthentication",
            value: Val::Word("no"),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        // Кто входит ответами на вопросы (PAM, одноразовые коды), без них запрётся.
        conditions: &[
            Condition::LoggedInByKey,
            Condition::NoKeyboardInteractiveMethod,
        ],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "ssh.a2",
        findings: &["A2"],
        title_key: "protect.measure.ssh.a2",
        consequence_key: Some("protect.consequence.ssh.rootLogin"),
        lines: &[Line {
            key: "PermitRootLogin",
            value: Val::Choice(&["prohibit-password", "no"]),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        // `no` — только если вошли не под root и sudo работает.
        choice_requires: &[("no", Condition::NonRootWithSudo)],
        optional: false,
    },
    Measure {
        id: "ssh.a3",
        findings: &["A3"],
        title_key: "protect.measure.ssh.a3",
        consequence_key: None,
        lines: &[Line {
            key: "PermitEmptyPasswords",
            value: Val::Word("no"),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "ssh.a9",
        findings: &["A9"],
        title_key: "protect.measure.ssh.a9",
        consequence_key: None,
        lines: &[Line {
            key: "PubkeyAuthentication",
            value: Val::Word("yes"),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "ssh.a6",
        findings: &["A6"],
        title_key: "protect.measure.ssh.a6",
        // Больше четырёх ключей в агенте — «Too many authentication failures».
        consequence_key: Some("protect.consequence.ssh.maxAuthTries"),
        lines: &[Line {
            key: "MaxAuthTries",
            value: Val::Number(4),
            cmp: Cmp::AtMost,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
    Measure {
        id: "ssh.a7",
        findings: &["A7"],
        title_key: "protect.measure.ssh.a7",
        consequence_key: Some("protect.consequence.ssh.x11Off"),
        lines: &[Line {
            key: "X11Forwarding",
            value: Val::Word("no"),
            cmp: Cmp::Eq,
        }],
        per_interface: None,
        conditions: &[],
        check: Check::SshdEffective,
        rollback: SSH_RESTORE,
        choice_requires: &[],
        optional: false,
    },
];

/// Срок «мёртвой руки», секунды: пять минут.
const DEAD_HAND_SECONDS: u32 = 300;

const SSH: Protocol = Protocol {
    id: "ssh",
    number: "П1",
    title_key: "protect.protocol.ssh",
    file: ManagedFile {
        path: SSH_FILE_PATH,
        header: "# Created by Darwaza (SSH login protection). Rewritten as a whole by the app.\n\
                 # To remove: Darwaza, \"Remove Darwaza measures\", or delete this file and reload sshd.\n",
        separator: " ",
        write: Cmd {
            template: "install -m 0644 /dev/stdin /etc/ssh/sshd_config.d/.01-darwaza-harden.conf.new",
            slots: &[],
            stdin: Stdin::FileBody,
        },
        commit: Cmd::plain(
            "mv -f /etc/ssh/sshd_config.d/.01-darwaza-harden.conf.new /etc/ssh/sshd_config.d/01-darwaza-harden.conf",
        ),
        validate: Some(Cmd::plain("sshd -t")),
        // `reload`, не `restart`: открытые сессии остаются.
        apply: Cmd {
            template: "systemctl reload {unit}",
            slots: &[SSH_UNIT_SLOT],
            stdin: Stdin::None,
        },
        stage: Cmd::plain("install -d -m 0700 /run/darwaza-protect"),
        backup: Cmd::plain(
            "rm -f /run/darwaza-protect/01-darwaza-harden.conf.prev; \
             if test -e /etc/ssh/sshd_config.d/01-darwaza-harden.conf; then \
             cp -p /etc/ssh/sshd_config.d/01-darwaza-harden.conf /run/darwaza-protect/01-darwaza-harden.conf.prev; fi",
        ),
        remove: Cmd::plain("rm -f /etc/ssh/sshd_config.d/01-darwaza-harden.conf"),
        read_later: &[],
    },
    measures: SSH_MEASURES,
    can_lock_out: true,
    dead_hand: Some(DeadHand {
        unit: "darwaza-rollback-ssh",
        seconds: DEAD_HAND_SECONDS,
        arm: Cmd {
            template: "systemd-run --collect --unit=darwaza-rollback-ssh --on-active={seconds} \
                       --timer-property=AccuracySec=1s /bin/sh -ec 'if test -e /run/darwaza-protect/01-darwaza-harden.conf.prev; then \
                       cp -p /run/darwaza-protect/01-darwaza-harden.conf.prev \
                       /etc/ssh/sshd_config.d/01-darwaza-harden.conf; \
                       else rm -f /etc/ssh/sshd_config.d/01-darwaza-harden.conf; fi; \
                       systemctl reload {unit}'",
            slots: &[
                Slot {
                    name: "seconds",
                    param: Param::Number { min: 60, max: 900 },
                },
                SSH_UNIT_SLOT,
            ],
            stdin: Stdin::None,
        },
        // Только таймер: если он уже сработал, идущую службу откатa не обрываем.
        disarm: Cmd::plain("systemctl stop darwaza-rollback-ssh.timer"),
        rollback: SSH_ROLLBACK,
    }),
    order: 1,
    conditions: &[
        Condition::Systemd,
        Condition::SshdIncludeDir,
        Condition::NoRollbackLeftover,
    ],
    removal_conditions: &[Condition::Systemd, Condition::NoRollbackLeftover],
};

// ───────────────────────── П3. Автообновления безопасности ─────────────────────────

const APT_FILE_PATH: &str = "/etc/apt/apt.conf.d/52-darwaza-auto-upgrades";

/// Вернуть прежний свой файл или убрать новый. Таймеров это не касается.
const APT_RESTORE: Cmd = Cmd::plain(
    "/bin/sh -ec 'if test -e /run/darwaza-protect/52-darwaza-auto-upgrades.prev; then \
     cp -p /run/darwaza-protect/52-darwaza-auto-upgrades.prev /etc/apt/apt.conf.d/52-darwaza-auto-upgrades; \
     else rm -f /etc/apt/apt.conf.d/52-darwaza-auto-upgrades; fi'",
);

const UPDATES_MEASURES: &[Measure] = &[Measure {
    id: "updates.c5",
    findings: &["C5"],
    title_key: "protect.measure.updates.c5",
    consequence_key: Some("protect.consequence.updates.installsPatches"),
    lines: &[
        Line {
            key: "APT::Periodic::Update-Package-Lists",
            value: Val::Word("\"1\";"),
            cmp: Cmp::Eq,
        },
        Line {
            key: "APT::Periodic::Unattended-Upgrade",
            value: Val::Word("\"1\";"),
            cmp: Cmp::Eq,
        },
    ],
    per_interface: None,
    conditions: &[Condition::TimersNotMasked],
    check: Check::Apt,
    rollback: Rollback::PriorFile {
        restore: APT_RESTORE,
    },
    choice_requires: &[],
    optional: false,
}];

const UPDATES: Protocol = Protocol {
    id: "updates",
    number: "П3",
    title_key: "protect.protocol.updates",
    file: ManagedFile {
        path: APT_FILE_PATH,
        // Комментарии apt — `//`.
        header: "// Created by Darwaza (automatic security updates). Rewritten as a whole by the app.\n\
                 // To remove: Darwaza, \"Remove Darwaza measures\", or delete this file.\n",
        separator: " ",
        write: Cmd {
            template: "install -m 0644 /dev/stdin /etc/apt/apt.conf.d/.52-darwaza-auto-upgrades.new",
            slots: &[],
            stdin: Stdin::FileBody,
        },
        commit: Cmd::plain(
            "mv -f /etc/apt/apt.conf.d/.52-darwaza-auto-upgrades.new /etc/apt/apt.conf.d/52-darwaza-auto-upgrades",
        ),
        validate: None,
        // Таймеры включаются, только если выключены (решает план по фактам).
        apply: Cmd::plain("systemctl enable --now apt-daily.timer apt-daily-upgrade.timer"),
        stage: Cmd::plain("install -d -m 0700 /run/darwaza-protect"),
        backup: Cmd::plain(
            "rm -f /run/darwaza-protect/52-darwaza-auto-upgrades.prev; \
             if test -e /etc/apt/apt.conf.d/52-darwaza-auto-upgrades; then \
             cp -p /etc/apt/apt.conf.d/52-darwaza-auto-upgrades /run/darwaza-protect/52-darwaza-auto-upgrades.prev; fi",
        ),
        remove: Cmd::plain("rm -f /etc/apt/apt.conf.d/52-darwaza-auto-upgrades"),
        read_later: &[],
    },
    measures: UPDATES_MEASURES,
    can_lock_out: false,
    dead_hand: None,
    order: 3,
    conditions: &[
        Condition::DebianFamily,
        Condition::Systemd,
        Condition::NoRollbackLeftover,
    ],
    removal_conditions: &[Condition::Systemd, Condition::NoRollbackLeftover],
};

// ───────────────────────────── П2. Файрвол (ufw) ─────────────────────────────

/// У П2 нет своего файла: правила живут в ufw. Заглушка нужна структуре;
/// пустой путь — признак «файла нет», ни одна команда с ней не выполняется.
const NO_FILE: ManagedFile = ManagedFile {
    path: "",
    header: "",
    separator: " ",
    write: Cmd::plain(""),
    commit: Cmd::plain(""),
    validate: None,
    apply: Cmd::plain(""),
    stage: Cmd::plain(""),
    backup: Cmd::plain(""),
    remove: Cmd::plain(""),
    read_later: &[],
};

/// «Мёртвая рука» П2 и откат через сессию начинаются одной и той же командой.
const UFW_DISABLE: Cmd = Cmd::plain("ufw disable");

const FIREWALL_MEASURES: &[Measure] = &[Measure {
    id: "firewall.e3-ufw",
    findings: &["E3"],
    title_key: "protect.measure.firewall.e3-ufw",
    consequence_key: Some("protect.consequence.firewall.enable"),
    lines: &[],
    per_interface: None,
    conditions: &[Condition::UfwInactive],
    check: Check::Ufw,
    rollback: Rollback::PriorFile {
        restore: UFW_DISABLE,
    },
    choice_requires: &[],
    optional: false,
}];

const FIREWALL: Protocol = Protocol {
    id: "firewall",
    number: "П2",
    title_key: "protect.protocol.firewall",
    file: NO_FILE,
    measures: FIREWALL_MEASURES,
    can_lock_out: true,
    dead_hand: Some(DeadHand {
        unit: "darwaza-rollback-fw",
        seconds: DEAD_HAND_SECONDS,
        arm: Cmd {
            template: "systemd-run --collect --unit=darwaza-rollback-fw --on-active={seconds} \
                       --timer-property=AccuracySec=1s /bin/sh -ec 'ufw disable'",
            slots: &[Slot {
                name: "seconds",
                param: Param::Number { min: 60, max: 900 },
            }],
            stdin: Stdin::None,
        },
        disarm: Cmd::plain("systemctl stop darwaza-rollback-fw.timer"),
        rollback: UFW_DISABLE,
    }),
    order: 4,
    conditions: &[
        Condition::Systemd,
        Condition::NoRollbackLeftover,
        Condition::DebianFamily,
        Condition::UfwInstalled,
        Condition::NoOtherFirewall,
        Condition::NoForwarding,
        Condition::Ipv6Covered,
        Condition::SshPortKnown,
    ],
    // Снятие только открывает: запереть оно не может.
    removal_conditions: &[Condition::UfwInstalled, Condition::NoRollbackLeftover],
};

// ───────────────────── П5. Блокировка перебора (fail2ban) ─────────────────────

const F2B_FILE_PATH: &str = "/etc/fail2ban/jail.d/darwaza-sshd.local";

/// Текст отката П5 — один для таймера и для сессии. Копия прежнего своего файла
/// есть (мера уже стояла, применяется снова) — вернуть её и перезапустить службу
/// без условий: до прогона блокировка работала, а упавший шаг мог её остановить;
/// копии нет — убрать файл и выключить службу, но только если юнит вообще есть
/// (пакет мог не встать). Пакет остаётся, nftables не трогаем.
macro_rules! f2b_rollback_text {
    () => {
        "/bin/sh -ec 'if test -e /run/darwaza-protect/darwaza-sshd.local.prev; then \
         cp -p /run/darwaza-protect/darwaza-sshd.local.prev /etc/fail2ban/jail.d/darwaza-sshd.local; \
         systemctl restart fail2ban; \
         else rm -f /etc/fail2ban/jail.d/darwaza-sshd.local; \
         if systemctl list-unit-files fail2ban.service --no-legend | grep -q . ; then systemctl disable --now fail2ban; fi; fi'"
    };
}

const F2B_ROLLBACK: Cmd = Cmd::plain(f2b_rollback_text!());

const F2B_MEASURES: &[Measure] = &[Measure {
    id: "bruteforce.f2b",
    findings: &["E5"],
    title_key: "protect.measure.bruteforce.f2b",
    consequence_key: Some("protect.consequence.bruteforce.bansAddress"),
    // Порт не подставляем: действие «все порты» (banaction дописывает план по
    // найденной программе), тогда бан не зависит от порта SSH. `ignoreip` и
    // `banaction` тоже дописывает план: их значение зависит от сервера.
    lines: &[
        Line {
            key: "enabled",
            value: Val::Word("true"),
            cmp: Cmp::Eq,
        },
        Line {
            key: "backend",
            value: Val::Word("systemd"),
            cmp: Cmp::Eq,
        },
        Line {
            key: "maxretry",
            value: Val::Number(5),
            cmp: Cmp::Eq,
        },
        Line {
            key: "findtime",
            value: Val::Number(600),
            cmp: Cmp::Eq,
        },
        Line {
            key: "bantime",
            value: Val::Number(3600),
            cmp: Cmp::Eq,
        },
    ],
    per_interface: None,
    conditions: &[],
    check: Check::Fail2ban,
    rollback: Rollback::PriorFile {
        restore: Cmd::plain(
            "/bin/sh -ec 'if test -e /run/darwaza-protect/darwaza-sshd.local.prev; then \
             cp -p /run/darwaza-protect/darwaza-sshd.local.prev /etc/fail2ban/jail.d/darwaza-sshd.local; \
             else rm -f /etc/fail2ban/jail.d/darwaza-sshd.local; fi'",
        ),
    },
    choice_requires: &[],
    optional: false,
}];

const BRUTEFORCE: Protocol = Protocol {
    id: "bruteforce",
    number: "П5",
    title_key: "protect.protocol.bruteforce",
    file: ManagedFile {
        path: F2B_FILE_PATH,
        // Секция jail — часть постоянного заголовка: ключей в ней нет, а
        // строки мер идут под ней.
        header: "# Created by Darwaza (brute-force protection). Rewritten as a whole by the app.\n\
                 # To remove: Darwaza, \"Remove Darwaza measures\", or delete this file.\n\
                 [sshd]\n",
        separator: " = ",
        write: Cmd {
            template: "install -m 0644 /dev/stdin /etc/fail2ban/jail.d/.darwaza-sshd.local.new",
            slots: &[],
            stdin: Stdin::FileBody,
        },
        commit: Cmd::plain(
            "mv -f /etc/fail2ban/jail.d/.darwaza-sshd.local.new /etc/fail2ban/jail.d/darwaza-sshd.local",
        ),
        validate: Some(Cmd::plain("fail2ban-client -t")),
        // Только включение в автозапуск: запуск и ожидание сокета — отдельные шаги плана.
        apply: Cmd::plain("systemctl enable fail2ban"),
        stage: Cmd::plain("install -d -m 0700 /run/darwaza-protect"),
        backup: Cmd::plain(
            "rm -f /run/darwaza-protect/darwaza-sshd.local.prev; \
             if test -e /etc/fail2ban/jail.d/darwaza-sshd.local; then \
             cp -p /etc/fail2ban/jail.d/darwaza-sshd.local /run/darwaza-protect/darwaza-sshd.local.prev; fi",
        ),
        remove: Cmd::plain("rm -f /etc/fail2ban/jail.d/darwaza-sshd.local"),
        read_later: &[],
    },
    measures: F2B_MEASURES,
    // Свой адрес исключён из блокировки, но проверить вход новым соединением
    // и держать «мёртвую руку» всё равно нужно: бан мог бы закрыть доступ.
    can_lock_out: true,
    dead_hand: Some(DeadHand {
        unit: "darwaza-rollback-bf",
        seconds: DEAD_HAND_SECONDS,
        arm: Cmd {
            template: concat!(
                "systemd-run --collect --unit=darwaza-rollback-bf --on-active={seconds} ",
                "--timer-property=AccuracySec=1s ",
                f2b_rollback_text!()
            ),
            slots: &[Slot {
                name: "seconds",
                param: Param::Number { min: 60, max: 900 },
            }],
            stdin: Stdin::None,
        },
        disarm: Cmd::plain("systemctl stop darwaza-rollback-bf.timer"),
        rollback: F2B_ROLLBACK,
    }),
    order: 5,
    conditions: &[
        Condition::Systemd,
        Condition::NoRollbackLeftover,
        Condition::DebianFamily,
        Condition::NoForeignBruteforce,
        Condition::BanProgramPresent,
    ],
    removal_conditions: &[
        Condition::Systemd,
        Condition::BruteforceIsOurs,
        Condition::NoRollbackLeftover,
    ],
};

/// П5 (fail2ban) показывается человеку и применяется, только когда прошли живые
/// проверки на тестовом сервере (см. запись в `CHANGELOG`/задачах): nftables.service
/// выключена после установки, правила ufw и iptables на месте, jail видит
/// неудачные входы на Debian 13 и Ubuntu 24.04, бан попадает в nft или iptables,
/// restart сразу после установки не падает. Прошли на Debian 12/13 и Ubuntu 24.04/26.04 — флаг `true`.
pub const BRUTEFORCE_LIVE_CHECKED: bool = true;

/// Отдаётся ли протокол окну и принимается ли для подготовки. Пока флаг П5 сброшен,
/// каталог для окна его не содержит, а подготовка отвечает «неизвестный протокол».
pub fn offered_with(bruteforce_checked: bool, id: &str) -> bool {
    id != "bruteforce" || bruteforce_checked
}

pub fn offered(id: &str) -> bool {
    offered_with(BRUTEFORCE_LIVE_CHECKED, id)
}

const PROTOCOLS: &[Protocol] = &[SSH, KERNEL, UPDATES, FIREWALL, BRUTEFORCE];

/// Весь каталог первого этапа.
pub fn protocols() -> &'static [Protocol] {
    PROTOCOLS
}

pub fn protocol(id: &str) -> Option<&'static Protocol> {
    PROTOCOLS.iter().find(|p| p.id == id)
}

/// Мера, которая закрывает находку аудита (`D6`, `A1`…): ссылка из строки аудита.
/// Находка с двумя мерами (`A1`) даёт первую; окно покажет протокол целиком.
pub fn measure_for_finding(finding: &str) -> Option<(&'static Protocol, &'static Measure)> {
    PROTOCOLS.iter().find_map(|p| {
        p.measures
            .iter()
            .find(|m| m.findings.contains(&finding))
            .map(|m| (p, m))
    })
}
