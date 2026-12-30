import type { ProtectMeasure, ProtectPort, ProtectPrepared, ProtectWarning } from "../api/protect";
import { portKey, portLabel } from "./protectView";

/**
 * «Защита»: что из подготовки сказано сразу простыми словами, а что ушло в
 * «Показать подробности». Факты — только от ядра; здесь выбирается место и
 * короткая фраза. Правило одно: свернуть можно лишь то, что названо в
 * `FOLDED_*`; незнакомый код предупреждения или последствия остаётся наверху.
 */
export interface PlanLine {
  id: string;
  /** Ключ локали; тексты живут в `protect.plain`. */
  key: string;
  params: Record<string, string | number>;
  /** Потеря доступа: строка заметнее остальных. */
  danger?: boolean;
}

export interface PlanView {
  /** Что изменится, что проверить самому, что будет при сбое. Не больше четырёх строк. */
  summary: PlanLine[];
  /** Короткие предупреждения именно об этом сервере. */
  notices: PlanLine[];
  /** Предупреждения ядра, показанные наверху полным текстом. */
  shown: ProtectWarning[];
  /** Предупреждения, ушедшие в подробности; их число стоит на кнопке. */
  folded: ProtectWarning[];
  /** Свёрнутые последствия выбранных мер (ключи локали). */
  foldedConsequences: string[];
  /** Список мер нужен наверху: в нём есть выбор, помеха или видимое последствие. */
  measuresOnTop: boolean;
}

const FOLDED_WARNINGS = new Set([
  "untrustedServer",
  "matchBlocks",
  "overriddenLater",
  "bruteforceNat",
  "sshPortLimited",
  "kernelNotDocker",
  "removalKeepsRuntime",
  "removalKeepsTimers",
  "removalDisablesTimers",
  "sudoPassword",
]);
const FOLDED_CONSEQUENCES = new Set(["protect.consequence.ssh.x11Off", "protect.consequence.ssh.maxAuthTries"]);
/** Эти последствия и есть первая строка сводки. */
const SUMMED_CONSEQUENCES = new Set([
  "protect.consequence.firewall.enable",
  "protect.consequence.bruteforce.bansAddress",
  "protect.consequence.updates.installsPatches",
]);
/** Меры, закрывающие способ входа: чужой вход проверка не заметит. */
const LOGIN_CONSEQUENCES = new Set([
  "protect.consequence.ssh.passwordOff",
  "protect.consequence.ssh.kbdInteractiveOff",
  "protect.consequence.ssh.rootLogin",
]);

const line = (id: string, key: string, params: PlanLine["params"] = {}, danger = false): PlanLine => ({
  id,
  key: `protect.plain.${key}`,
  params,
  danger,
});

const chosen = (measure: ProtectMeasure) => measure.state === "proposed" && measure.selected;

/** Последствие, которое показывается у самой меры. */
export const consequenceOnTop = (measure: ProtectMeasure): string | null =>
  measure.consequenceKey &&
  !FOLDED_CONSEQUENCES.has(measure.consequenceKey) &&
  !SUMMED_CONSEQUENCES.has(measure.consequenceKey)
    ? measure.consequenceKey
    : null;

/** Правило самого человека оставит порт открытым (`allow`, `limit`) или закроет (остальное). */
export const ruleCloses = (port: ProtectPort) => !!port.rule && port.rule !== "allow" && port.rule !== "limit";

/** Служебный порт без отметки и без правила: открытым для всех он не останется. */
export const isServicePort = (port: ProtectPort) =>
  port.kind === "service" && !port.selected && !port.rule && !port.ssh && !port.viaDocker;

/** Всё, что закроется снаружи: список ядра и порты, которые закроет правило человека. */
export function closingPorts(prepared: ProtectPrepared): string[] {
  const listed = prepared.closesOutside ?? [];
  const keys = new Set(listed.map(portKey));
  const byRule = (prepared.ports ?? []).filter((p) => !p.viaDocker && ruleCloses(p) && !keys.has(portKey(p)));
  return [...listed, ...byRule].map(portLabel);
}

/** Закрываемого нет. При неразобранных правилах этого не обещаем: о них есть своя строка. */
function nothingCloses(prepared: ProtectPrepared): PlanLine[] {
  if (prepared.unparsedRules) return [];
  const service = (prepared.ports ?? []).some(isServicePort);
  return [line("closes", service ? "firewall.closesNoneButService" : "firewall.closesNone")];
}

const minutesOf = (seconds: number) => Math.ceil(seconds / 60);

/** Что будет при сбое. Срок — наибольший из взводов в самом тексте прогона, его называет ядро. */
function failureLine(prepared: ProtectPrepared, removal: boolean): PlanLine {
  const seconds = prepared.serverReturnSeconds;
  if (!seconds) return line("failure", "failure.noTimer");
  const own = prepared.protocolId === "firewall" && !removal ? "failure.firewall" : "failure.timer";
  return line("failure", own, { minutes: minutesOf(seconds) });
}

const param = (prepared: ProtectPrepared, code: string, name: string) =>
  prepared.warnings.find((w) => w.code === code)?.params?.[name];

function firewallSummary(prepared: ProtectPrepared): PlanLine[] {
  const ports = prepared.ports ?? [];
  const ssh = ports.filter((p) => p.ssh).map((p) => p.port).join(", ");
  const others = ports
    .filter((p) => !p.ssh && !p.viaDocker && (p.selected || (!!p.rule && !ruleCloses(p))))
    .map(portLabel)
    .join(", ");
  const closes = closingPorts(prepared);
  return [
    line("opens", others ? "firewall.opens" : "firewall.opensSsh", { ssh, ports: others }),
    ...(closes.length
      ? [line("closes", "firewall.closes", { ports: closes.join(", ") }, true)]
      : nothingCloses(prepared)),
    line("check", "firewall.check"),
  ];
}

/** Строки сводки и коды предупреждений ядра, которые они заменяют. */
function summaryOf(prepared: ProtectPrepared, removal: boolean): { lines: PlanLine[]; covers: string[] } {
  const has = (code: string) => prepared.warnings.some((w) => w.code === code);
  const id = prepared.protocolId as string;
  if (removal) {
    const lines: Record<string, PlanLine[]> = {
      ssh: [line("what", "remove.ssh"), line("opens", "remove.sshOpens", {}, true)],
      firewall: [line("what", "remove.firewall", {}, true), line("rules", "remove.firewallRules")],
      bruteforce: [line("what", "remove.bruteforce", {}, true), line("package", "remove.bruteforcePackage")],
      updates: [line("what", "remove.updates")],
      kernel: [line("what", "remove.kernel")],
    };
    const covers: Record<string, string[]> = {
      ssh: ["removalMainSshd"],
      firewall: ["removalDisables"],
      bruteforce: ["removalKeepsPackage"],
    };
    return { lines: lines[id] ?? [], covers: covers[id] ?? [] };
  }
  if (id === "firewall") return { lines: firewallSummary(prepared), covers: [] };
  if (id === "bruteforce") {
    const addr = param(prepared, "bruteforceIgnore", "addr");
    const unknown = prepared.noClientAddress || has("bruteforceNoAddr");
    const address = unknown
      ? [line("address", "bruteforce.noAddress", {}, true)]
      : addr
        ? [line("address", "bruteforce.address", { addr })]
        : [];
    const adds = has("bruteforcePackages");
    return {
      lines: [
        line("what", "bruteforce.what"),
        ...address,
        ...(adds ? [line("package", "bruteforce.package")] : []),
      ],
      covers: [
        "bruteforceBans",
        "bruteforcePackages",
        ...(unknown ? ["bruteforceNoAddr"] : []),
        ...(addr && !unknown ? ["bruteforceIgnore"] : []),
      ],
    };
  }
  if (id === "updates") {
    const adds = has("packageInstall");
    return {
      lines: [line("what", "updates.what"), ...(adds ? [line("package", "updates.package")] : [])],
      covers: ["packageInstall"],
    };
  }
  if (id === "ssh") return { lines: [line("what", "ssh.what"), line("check", "ssh.check")], covers: [] };
  if (id === "kernel") return { lines: [line("what", "kernel.what")], covers: [] };
  return { lines: [], covers: [] };
}

function tunnelLine(prepared: ProtectPrepared): PlanLine[] {
  const iface = param(prepared, "tunnelLogin", "iface");
  return iface ? [line("tunnel", "firewall.tunnel", { iface }, true)] : [];
}

function firewallNotices(prepared: ProtectPrepared): PlanLine[] {
  const docker = (prepared.ports ?? []).filter((p) => p.viaDocker).map(portLabel);
  const rules = prepared.existingRules?.length ?? 0;
  return [
    ...tunnelLine(prepared),
    ...(docker.length
      ? [line("docker", "firewall.dockerPorts", { ports: docker.join(", ") })]
      : prepared.dockerPresent
        ? [line("docker", "firewall.docker")]
        : []),
    ...(rules ? [line("rules", "firewall.rules", { count: rules })] : []),
    ...(prepared.unparsedRules ? [line("unparsed", "firewall.unparsed", {}, true)] : []),
  ];
}

export function planView(prepared: ProtectPrepared, removal: boolean): PlanView {
  const chosenMeasures = prepared.measures.filter(chosen);
  // Запускать нечего или нельзя: обещать, что изменится, не о чем.
  const active = prepared.blockedBy.length === 0 && chosenMeasures.length > 0;
  const { lines, covers } = summaryOf(prepared, removal);
  const notices = !removal && prepared.protocolId === "firewall" ? firewallNotices(prepared) : [];
  const covered = new Set(covers);
  if (prepared.serverReturnSeconds) covered.add("deadHandNoReboot");
  if (notices.some((n) => n.id === "tunnel")) covered.add("tunnelLogin");
  if (notices.some((n) => n.id === "rules")) covered.add("existingRulesApply");

  // У недоступного запуска сводки нет, поэтому сказанное ею уходит в подробности, а не пропадает.
  const folds = (code: string) => FOLDED_WARNINGS.has(code) || (!active && covered.has(code));
  return {
    summary: active ? [...lines, failureLine(prepared, removal)] : [],
    notices: active ? notices : [],
    shown: prepared.warnings.filter((w) => !folds(w.code) && !covered.has(w.code)),
    folded: prepared.warnings.filter((w) => folds(w.code)),
    foldedConsequences: chosenMeasures.flatMap((m) =>
      m.consequenceKey && FOLDED_CONSEQUENCES.has(m.consequenceKey) ? [m.consequenceKey] : [],
    ),
    measuresOnTop:
      !removal &&
      // Сводка «Входа по SSH» ссылается на список ниже: он там стоит всегда.
      (prepared.protocolId === "ssh" ||
        prepared.measures.some(
          (m) =>
            m.optional ||
            m.choices.length > 0 ||
            (m.state !== "proposed" && m.state !== "holds") ||
            (chosen(m) && consequenceOnTop(m) !== null),
        )),
  };
}

/** Окно подтверждения: одна-две строки о главном, без повторения страницы. */
export function confirmLines(prepared: ProtectPrepared, removal: boolean): PlanLine[] {
  const id = prepared.protocolId as string;
  if (removal) {
    const keys: Record<string, string> = {
      ssh: "remove.sshOpens",
      firewall: "remove.firewall",
      bruteforce: "remove.bruteforce",
      updates: "remove.updates",
      kernel: "remove.kernel",
    };
    return keys[id] ? [line("what", keys[id], {}, true)] : [];
  }
  const timer = !!prepared.serverReturnSeconds;
  if (id === "firewall") {
    const closes = closingPorts(prepared);
    return [
      ...(closes.length
        ? [line("closes", "confirm.closes", { ports: closes.join(", ") }, true)]
        : nothingCloses(prepared)),
      ...(prepared.unparsedRules ? [line("unparsed", "firewall.unparsed", {}, true)] : []),
      ...tunnelLine(prepared),
      ...(closes.length && timer ? [line("failure", "confirm.reopens")] : []),
    ];
  }
  if (id === "bruteforce") {
    const addr = param(prepared, "bruteforceIgnore", "addr");
    return addr && !prepared.noClientAddress ? [line("address", "confirm.address", { addr })] : [];
  }
  if (id === "ssh") {
    const login = prepared.measures.some(
      (m) => chosen(m) && !!m.consequenceKey && LOGIN_CONSEQUENCES.has(m.consequenceKey),
    );
    return [
      ...(login ? [line("others", "confirm.others", {}, true)] : []),
      ...(timer ? [line("failure", "confirm.returns")] : []),
    ];
  }
  if (id === "updates") return [line("what", "updates.what")];
  return [failureLine(prepared, false)];
}
