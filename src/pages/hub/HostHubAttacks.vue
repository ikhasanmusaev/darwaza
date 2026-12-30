<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { Loader2, ShieldAlert } from "lucide-vue-next";
import LockedConfirmDialog from "../../components/LockedConfirmDialog.vue";
import ProtectSudoDialog from "../../components/ProtectSudoDialog.vue";
import { protectCatalog } from "../../api/protect";
import { attacksApi, type AttackLogin } from "../../api/traces";
import { useHostsStore } from "../../stores/hosts";
import { errorText } from "../../lib/errors";
import { hostTabPath } from "../../lib/hostHub";
import { NEED_SUDO, attacksResults, errorCode, journalDays, journalShort, splitCode } from "../../lib/tracesView";

/**
 * «Атаки на сервер»: что видно в журнале входов SSH.
 *
 * Правила экрана (ревью безопасности):
 * - проверку запускает человек кнопкой; сама вкладка сервер не читает;
 * - имена и адреса выбирает атакующий — только текстом, слева направо,
 *   моноширинно, без ссылок и подсказок с этим текстом;
 * - «не проверено» и «не разобрано» — отдельными строками; пустой итог при
 *   неполной проверке порядком не выглядит;
 * - агенту эти данные не показываются, кнопок «спросить агента» здесь нет.
 */
const { t, locale } = useI18n();
const route = useRoute();
const router = useRouter();

/**
 * Есть ли в этой версии мера «Блокировать перебор». Каталог — постоянный список
 * ядра, на сервер за ним не ходят. Не узнали — про меру молчим.
 */
const canInstallBlocker = ref(false);
onMounted(async () => {
  try {
    canInstallBlocker.value = (await protectCatalog()).some((protocol) => protocol.id === "bruteforce");
  } catch (e) {
    console.error("[attacks] каталог мер не получен:", e);
  }
});
const hosts = useHostsStore();

const hostId = computed(() => Number(route.params.id));
const host = computed(() => hosts.getHost(hostId.value));
const summary = computed(() => attacksResults[hostId.value] ?? null);

const running = ref<"plain" | "full" | null>(null);
const error = ref<string | null>(null);
const sudoOpen = ref(false);

async function run(full: boolean, sudoPassword?: string) {
  if (running.value) return;
  const id = hostId.value;
  running.value = full ? "full" : "plain";
  error.value = null;
  try {
    attacksResults[id] = full ? await attacksApi.scanFull(id, sudoPassword) : await attacksApi.scan(id);
  } catch (e) {
    // sudo без пароля не пускает — спрашиваем его тем же окном, что у «Защиты».
    if (full && sudoPassword === undefined && errorCode(e) === NEED_SUDO) sudoOpen.value = true;
    else error.value = errorText(e);
  } finally {
    running.value = null;
  }
}

function onSudo(password: string | null) {
  sudoOpen.value = false;
  if (password) void run(true, password);
}

/**
 * «Подтвердить входы»: человек знает эти адреса. Пока не подтверждено, новый
 * адрес показывается новым при каждой проверке. Окно перечисляет адреса:
 * блок появляется сверху и сдвигает страницу, щелчок мог метить в другое.
 */
const confirming = ref(false);
/** Входы, о которых спрашивает окно; `null` — окно закрыто. */
const confirmAsking = ref<AttackLogin[] | null>(null);
const confirmKey = computed(() =>
  confirmAsking.value ? confirmAsking.value.map((login) => `${login.user} ${login.ip} ${login.time}`).join(" ") : undefined,
);
async function confirmLogins() {
  const asked = confirmAsking.value;
  // Сервер запоминаем до ожидания: человек мог уйти на другую страницу.
  const id = hostId.value;
  if (!asked || confirming.value) return;
  confirmAsking.value = null;
  confirming.value = true;
  error.value = null;
  try {
    // Уходят только пары из окна: остальные адреса остаются новыми.
    const pairs = asked.map((login): [string, string] => [login.user, login.ip]);
    await attacksApi.confirmLogins(id, pairs);
    const s = attacksResults[id];
    const confirmed = (login: AttackLogin) => pairs.some(([user, ip]) => user === login.user && ip === login.ip);
    if (s) attacksResults[id] = { ...s, accepted: s.accepted.map((login) => (confirmed(login) ? { ...login, isNew: false } : login)) };
  } catch (e) {
    error.value = errorText(e);
  } finally {
    confirming.value = false;
  }
}

const time = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale.value);

const newLogins = computed(() => summary.value?.accepted.filter((login) => login.isNew) ?? []);
const knownLogins = computed(() => summary.value?.accepted.filter((login) => !login.isNew) ?? []);
const days = computed(() => (summary.value ? journalDays(summary.value) : null));
const short = computed(() => (summary.value ? journalShort(summary.value) : false));

/** Столбики по часам: высота — доля от самого большого часа. */
const hourMax = computed(() => Math.max(1, ...(summary.value?.hourly ?? [])));
function hourTitle(index: number, count: number): string {
  const s = summary.value;
  if (!s) return "";
  const at = s.checkedAt - (s.hourly.length - 1 - index) * 3600;
  return t("attacks.hourBar", { time: time(at), count });
}

const blockerText = computed(() => {
  const blocker = summary.value?.blocker;
  if (!blocker) return "";
  if (blocker.kind === "unknown") return t("attacks.blockerUnknown");
  if (blocker.kind === "none") return t("attacks.blockerNone");
  return t(blocker.active ? "attacks.blockerOn" : "attacks.blockerInstalled", { name: blocker.kind });
});

const SOURCES = ["journal", "auth.log", "secure", "blocker", "lastb"];
const REASONS = ["no_rights", "no_source", "timeout", "truncated", "incomplete", "unexpected", "session_lost"];
/** «Не проверено: журнал systemd — нет прав». Незнакомый код остаётся кодом, но строка есть. */
function notCheckedText(code: string): string {
  const { source, rest } = splitCode(code);
  const reason = REASONS.includes(rest) ? t(`attacks.reason.${rest}`) : rest;
  if (source === null) return reason;
  const where = SOURCES.includes(source) ? t(`attacks.source.${source.replace(".", "")}`) : source;
  return `${where} — ${reason}`;
}
</script>

<template>
  <div v-if="host" class="max-w-3xl p-6" data-testid="attacks-page">
    <h2 class="mb-1 text-lg font-semibold">{{ t("hostHub.tab.attacks") }}</h2>
    <p class="mb-2 text-sm text-on-surface-muted">{{ t("attacks.intro") }}</p>
    <p class="mb-4 rounded-r8 border border-edge bg-surface-alt px-3 py-2 text-xs text-on-surface-muted" data-testid="server-says">
      {{ t("traces.serverSays") }}
    </p>

    <div class="mb-4 flex flex-wrap items-center gap-2">
      <button
        type="button"
        data-testid="attacks-scan"
        class="inline-flex items-center gap-1.5 rounded-r8 bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
        :disabled="running !== null"
        @click="run(false)"
      >
        <Loader2 v-if="running === 'plain'" :size="14" class="animate-spin" />
        {{ t("attacks.scan") }}
      </button>
      <button
        type="button"
        data-testid="attacks-scan-full"
        class="inline-flex items-center gap-1.5 rounded-r8 border border-edge bg-surface-card px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="running !== null"
        @click="run(true)"
      >
        <Loader2 v-if="running === 'full'" :size="14" class="animate-spin" />
        {{ t("traces.checkFull") }}
      </button>
      <span v-if="running" class="text-xs text-on-surface-muted" data-testid="attacks-running">{{ t("attacks.running") }}</span>
      <span v-else-if="summary" class="text-xs text-on-surface-muted" data-testid="attacks-checked-at">
        {{ t("attacks.checkedAt", { time: time(summary.checkedAt) }) }}
      </span>
    </div>

    <p v-if="error" role="alert" class="mb-4 rounded-r8 bg-danger-soft px-3 py-2 text-sm text-danger-text" data-testid="attacks-error">
      {{ error }}
    </p>

    <p v-if="!summary && !running" class="text-sm text-on-surface-muted" data-testid="attacks-idle">{{ t("attacks.idle") }}</p>

    <template v-if="summary">
      <!-- Проверить не удалось — это не «ноль попыток». -->
      <p
        v-if="summary.status !== 'ok'"
        role="alert"
        class="mb-4 rounded-r8 border border-warning/50 bg-warning-soft px-3 py-2 text-sm text-warning-text"
        data-testid="attacks-status"
        :data-status="summary.status"
      >
        {{ t(summary.status === "noRecords" ? "attacks.statusNoRecords" : "attacks.statusNotChecked") }}
      </p>

      <!-- Вход с нового адреса — первым и заметно. -->
      <section
        v-if="newLogins.length > 0"
        class="mb-4 rounded-r8 border border-danger/50 bg-danger-soft p-3"
        data-testid="attacks-new-logins"
      >
        <h3 class="flex items-center gap-2 text-sm font-semibold text-danger-text">
          <ShieldAlert :size="16" class="shrink-0" />
          {{ t("attacks.newLoginsTitle") }}
        </h3>
        <p class="mt-1 text-xs text-on-surface">{{ t("attacks.newLoginsHint") }}</p>
        <ul class="mt-2 space-y-1">
          <li v-for="(login, index) in newLogins" :key="index" class="text-xs text-on-surface" data-testid="attacks-new-login">
            <span class="text-on-surface-muted">{{ time(login.time) }}</span>
            <code dir="ltr" class="ml-2 break-all font-mono [unicode-bidi:bidi-override]">{{ login.user }}</code>
            <span class="mx-1 text-on-surface-muted">←</span>
            <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ login.ip }}</code>
            <code dir="ltr" class="ml-2 break-all font-mono text-on-surface-muted [unicode-bidi:bidi-override]">{{ login.method }}</code>
          </li>
        </ul>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <p class="min-w-0 flex-1 text-xs text-on-surface">{{ t("attacks.confirmLoginsHint") }}</p>
          <button
            type="button"
            data-testid="attacks-confirm-open"
            class="rounded-r6 border border-danger/50 bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="confirming || running !== null"
            @click="confirmAsking = newLogins"
          >
            {{ t("attacks.confirmLogins") }}
          </button>
        </div>
      </section>
      <p v-if="summary.firstCheck" class="mb-4 text-xs text-on-surface-muted" data-testid="attacks-first-check">
        {{ t("attacks.firstCheck") }}
      </p>

      <template v-if="summary.status === 'ok'">
        <!-- Период, который покрыл журнал: цифра «за 7 дней» подписана честно. -->
        <section class="mb-4 rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-coverage">
          <p class="text-xs text-on-surface-muted">
            <template v-if="summary.coverage.from !== null && summary.coverage.to !== null">
              {{ t("attacks.coverage", { from: time(summary.coverage.from), to: time(summary.coverage.to) }) }}
            </template>
            <template v-else>{{ t("attacks.coverageUnknown") }}</template>
          </p>
          <!-- Обрезали мы сами — журнал не «короче 7 дней»: об этом сказано под числами. -->
          <p v-if="short && !summary.coverage.truncated" class="mt-1 text-xs text-warning-text" data-testid="attacks-coverage-short">{{ t("attacks.coverageShort") }}</p>
          <p class="mt-1 text-xs text-on-surface-muted">{{ t("attacks.linesRead", { count: summary.coverage.linesRead }) }}</p>
          <p v-if="summary.coverage.linesUnparsed > 0" class="mt-1 text-xs text-warning-text" data-testid="attacks-unparsed">
            {{ t("attacks.unparsed", { count: summary.coverage.linesUnparsed }) }}
          </p>
        </section>

        <dl class="grid grid-cols-2 gap-3" :class="summary.coverage.truncated ? 'mb-2' : 'mb-4'">
          <div class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-failed-24h">
            <dt class="text-xs text-on-surface-muted">{{ t("attacks.failed24h") }}</dt>
            <dd class="mt-1 font-mono text-2xl text-on-surface">{{ summary.failed24h }}</dd>
          </div>
          <div class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-failed-7d">
            <dt class="text-xs text-on-surface-muted">
              {{ short && days !== null ? t("attacks.failedPeriod", { days }) : t("attacks.failed7d") }}
            </dt>
            <dd class="mt-1 font-mono text-2xl text-on-surface">{{ summary.failed7d }}</dd>
          </div>
        </dl>
        <p
          v-if="summary.coverage.truncated"
          class="mb-4 rounded-r8 border border-warning/50 bg-warning-soft px-3 py-2 text-xs text-warning-text"
          data-testid="attacks-truncated"
        >
          {{ t("attacks.truncated") }}
        </p>
        <p v-if="summary.lastb !== null" class="mb-4 text-xs text-on-surface-muted" data-testid="attacks-lastb">
          {{ t("attacks.lastb", { count: summary.lastb }) }}
        </p>

        <section class="mb-4 rounded-r8 border border-edge bg-surface-card p-3">
          <h3 class="text-sm font-semibold text-on-surface">{{ t("attacks.hourlyTitle") }}</h3>
          <div class="mt-2 flex h-16 items-end gap-px" role="img" :aria-label="t('attacks.hourlyTitle')" data-testid="attacks-hourly">
            <span
              v-for="(count, index) in summary.hourly"
              :key="index"
              class="min-w-0 flex-1 rounded-t-sm bg-accent"
              :class="count === 0 ? 'opacity-20' : ''"
              :style="{ height: `${Math.max(4, Math.round((count / hourMax) * 100))}%` }"
              :title="hourTitle(index, count)"
            />
          </div>
        </section>

        <div class="mb-4 grid gap-3 md:grid-cols-2">
          <section class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-addresses">
            <h3 class="text-sm font-semibold text-on-surface">{{ t("attacks.topAddresses") }}</h3>
            <p v-if="summary.topAddresses.length === 0" class="mt-2 text-xs text-on-surface-muted">{{ t("attacks.listEmpty") }}</p>
            <ul v-else class="mt-2 space-y-1">
              <li v-for="(item, index) in summary.topAddresses" :key="index" class="flex items-baseline gap-2 text-xs">
                <code dir="ltr" class="min-w-0 flex-1 break-all font-mono text-on-surface [unicode-bidi:bidi-override]">{{ item.ip }}</code>
                <span class="shrink-0 font-mono text-on-surface-muted">{{ item.count }}</span>
              </li>
            </ul>
          </section>
          <section class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-names">
            <h3 class="text-sm font-semibold text-on-surface">{{ t("attacks.topNames") }}</h3>
            <p v-if="summary.topNames.length === 0" class="mt-2 text-xs text-on-surface-muted">{{ t("attacks.listEmpty") }}</p>
            <ul v-else class="mt-2 space-y-1">
              <li v-for="(item, index) in summary.topNames" :key="index" class="flex items-baseline gap-2 text-xs">
                <code dir="ltr" class="min-w-0 flex-1 break-all font-mono text-on-surface [unicode-bidi:bidi-override]">{{ item.name }}</code>
                <span class="shrink-0 font-mono text-on-surface-muted">{{ item.count }}</span>
              </li>
            </ul>
          </section>
        </div>

        <section class="mb-4 rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-accepted">
          <h3 class="text-sm font-semibold text-on-surface">{{ t("attacks.acceptedTitle") }}</h3>
          <p v-if="knownLogins.length === 0" class="mt-2 text-xs text-on-surface-muted">{{ t("attacks.acceptedEmpty") }}</p>
          <ul v-else class="mt-2 space-y-1">
            <li v-for="(login, index) in knownLogins" :key="index" class="text-xs text-on-surface">
              <span class="text-on-surface-muted">{{ time(login.time) }}</span>
              <code dir="ltr" class="ml-2 break-all font-mono [unicode-bidi:bidi-override]">{{ login.user }}</code>
              <span class="mx-1 text-on-surface-muted">←</span>
              <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ login.ip }}</code>
              <code dir="ltr" class="ml-2 break-all font-mono text-on-surface-muted [unicode-bidi:bidi-override]">{{ login.method }}</code>
            </li>
          </ul>
        </section>
      </template>

      <!-- Блокировка перебора: есть / нет / не удалось узнать. Установка — мерой «Защиты»; отсюда только переход. -->
      <section class="mb-4 rounded-r8 border border-edge bg-surface-card p-3" data-testid="attacks-blocker" :data-kind="summary.blocker.kind">
        <h3 class="text-sm font-semibold text-on-surface">{{ t("attacks.blockerTitle") }}</h3>
        <p class="mt-1 text-sm" :class="summary.blocker.kind === 'unknown' ? 'text-warning-text' : 'text-on-surface'">{{ blockerText }}</p>
        <p v-if="summary.blocker.banned !== null" class="mt-1 text-xs text-on-surface-muted" data-testid="attacks-banned">
          {{ t("attacks.banned", { count: summary.blocker.banned }) }}
        </p>
        <div v-if="summary.blocker.kind === 'none' && canInstallBlocker" class="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-on-surface-muted">
          <p data-testid="attacks-blocker-measure">
            {{ t("attacks.blockerMeasure", { measure: t("protect.protocol.bruteforce"), tab: t("hostHub.tab.protect") }) }}
          </p>
          <!-- Только переход: ставит и спрашивает подтверждение сама «Защита». -->
          <button
            type="button"
            class="rounded-r6 border border-edge px-2 py-1 font-medium text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
            data-testid="attacks-blocker-open"
            @click="router.push(hostTabPath(hostId, 'protect'))"
          >
            {{ t("attacks.blockerOpen", { tab: t("hostHub.tab.protect") }) }}
          </button>
        </div>
      </section>

      <section
        v-if="summary.notChecked.length > 0"
        class="rounded-r8 border border-warning/50 bg-warning-soft p-3"
        data-testid="attacks-not-checked"
      >
        <h3 class="text-sm font-semibold text-warning-text">{{ t("attacks.notCheckedTitle") }}</h3>
        <ul class="mt-1 list-disc space-y-0.5 pl-5 text-xs text-on-surface">
          <li v-for="code in summary.notChecked" :key="code" data-testid="attacks-not-checked-item">{{ notCheckedText(code) }}</li>
        </ul>
      </section>
    </template>

    <LockedConfirmDialog
      :lock-key="confirmKey"
      testid="attacks-confirm"
      :title="t('attacks.confirmTitle', { count: confirmAsking?.length ?? 0 })"
      :description="t('attacks.confirmLoginsHint')"
      :confirm-label="t('attacks.confirmLogins')"
      :cancel-label="t('form.cancel')"
      @confirm="confirmLogins"
      @cancel="confirmAsking = null"
    >
      <ul class="mt-3 max-h-56 space-y-1 overflow-auto" data-testid="attacks-confirm-list">
        <li v-for="(login, index) in confirmAsking ?? []" :key="index" class="text-xs text-on-surface" data-testid="attacks-confirm-item">
          <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ login.user }}</code>
          <span class="mx-1 text-on-surface-muted">←</span>
          <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ login.ip }}</code>
        </li>
      </ul>
    </LockedConfirmDialog>

    <ProtectSudoDialog
      :open="sudoOpen"
      :title="t('protect.sudo.title')"
      :description="t('traces.sudoBody')"
      :confirm-label="t('protect.sudo.continue')"
      needs-password
      @update:open="(value: boolean) => (sudoOpen = value)"
      @confirm="onSudo"
    />
  </div>
</template>
