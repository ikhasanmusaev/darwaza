<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { TriangleAlert } from "lucide-vue-next";
import { logsApi } from "../api/logs";
import { errorText } from "../lib/errors";
import { useSyncStore, type OldVersionEdit, type RefusedRecord } from "../stores/sync";
import ConfirmDialog from "./ConfirmDialog.vue";

/**
 * Что синхронизация не приняла или не отправила — в настройках, под итогом
 * прохода. Три случая:
 *
 * 1. Правки со старой версии Darwaza (`status.oldVersionEdits`).
 * 2. Прочие непринятые и неотправленные записи (`status.refusedRecords`):
 *    подмена, возврат прошлого состояния, слишком большая запись, остальное.
 *
 *    Оба списка хранит ядро: сообщение переживает фоновые проходы и уходит
 *    само, когда запись пришла или ушла исправной, либо по «Закрыть».
 *
 * 3. Записи вида, которого эта версия не знает (`status.unknownKindRecords`).
 *    Назвать их нечем — показываем одно число, в том же блоке и под той же
 *    кнопкой «Закрыть»: команда ядра у них со списком общая.
 *
 * Подмену, откат, чужой отпечаток ключа и ключ, удалённый здесь, но
 * сохранённый на другом устройстве, снимает только «Закрыть»; слишком
 * большая запись и прочие сбои уходят сами, когда запись прошла. Отчёт
 * прохода (`lastReport.failed`) окно не разбирает: там строки для журнала.
 *
 * Идентификаторы и технические причины человеку не показываются нигде.
 */
const { t, te } = useI18n();
const store = useSyncStore();

/** Сколько строк видно сразу: список в настройках не должен занимать экран. */
const VISIBLE = 10;

// `?? []`: поля появились позже остальных, прежнее ядро их не присылает.
const edits = computed<OldVersionEdit[]>(() => store.status?.oldVersionEdits ?? []);
const records = computed<RefusedRecord[]>(() => store.status?.refusedRecords ?? []);
/**
 * Записи, пришедшие раньше той, от которой зависят (правило проброса раньше
 * своего сервера), — не отказ, а ожидание: применятся сами. В счёт «не принято
 * или не отправлено» они не идут и стоят отдельной строкой.
 */
const WAITING = "errors.syncRecordWaiting";
const isWaiting = (record: RefusedRecord) => String(record.code) === WAITING;
const waiting = computed(() => records.value.filter(isWaiting));
const refused = computed(() => records.value.filter((record) => !isWaiting(record)));
/** Ядро отбросило самые старые строки: список упёрся в предел. */
const truncated = computed(() => store.status?.refusedTruncated ?? false);

function subject(kind: string, name: string): string {
  const label = t(`sync.kinds.${kind}`);
  return name ? t("sync.refusedNamed", { kind: label, name }) : t("sync.refusedUnnamed", { kind: label });
}

/** Перезапись — это отправка: без входа её нечем выполнить, кнопки нет. */
const signedIn = computed(() => store.status?.signedIn === true);
const canOverwrite = (edit: OldVersionEdit) => edit.canOverwrite === true && signedIn.value;

function editText(edit: OldVersionEdit): string {
  const text = edit.name
    ? t("errors.syncOldVersionEdit", { name: edit.name })
    : t("errors.syncOldVersionEditUnnamed", { kind: t(`sync.kinds.${edit.kind}`) });
  // Совет перезаписать — только рядом с кнопкой, которой это делается.
  return canOverwrite(edit) ? `${text} ${t("sync.overwriteAdvice")}` : text;
}

/**
 * Перезаписать серверную версию своей — только после подтверждения: то, что
 * лежит на сервере (правка со старой версии либо подмена или откат, а за ними
 * может стоять и настоящая правка с другого устройства), пропадёт у всех без
 * копии. Ошибку стор кладёт в `error`, она показана в разделе выше; строка
 * уходит с новым состоянием.
 */
type Overwrite = { edit: OldVersionEdit } | { record: RefusedRecord };
const overwriting = ref<Overwrite | null>(null);

const overwriteBody = computed(() => {
  const target = overwriting.value;
  if (!target) return "";
  return "edit" in target
    ? t("sync.overwriteBody", { subject: subject(target.edit.kind, target.edit.name) })
    : t("sync.overwriteRefusedBody", { subject: subject(target.record.kind, target.record.name) });
});

async function onOverwrite() {
  const target = overwriting.value;
  if (!target) return;
  if ("edit" in target) await store.overwriteOldVersionEdit(target.edit);
  else await store.overwriteRefusedRecord(target.record);
}

const canOverwriteRecord = (record: RefusedRecord) => record.canOverwrite === true && signedIn.value;
/** Есть хотя бы одна кнопка перезаписи: рядом нужна развилка — когда жать, а когда нет. */
const adviseOverwrite = computed(() => refused.value.some(canOverwriteRecord));

/**
 * «Завести заново»: запись, которую сервер синхронизации не знает, получает
 * новый идентификатор и уходит как новая. Ничего не теряется, поэтому без
 * подтверждения. Это отправка — без входа кнопки нет. У отката с тем же
 * `remedy` кнопки нет: там остаётся совет.
 */
const canRecreate = (record: RefusedRecord) =>
  record.code === "errors.syncRecordUnknownToServer" && record.remedy === "recreate" && signedIn.value;

/** Что человеку делать с записью, если ядро это знает (`remedy`). */
function remedyText(record: RefusedRecord): string {
  // У записи, которую сервер не знает, совет «удалите или заведите заново» уже
  // стоит в самой причине: второй раз его не повторяем.
  if (record.code === "errors.syncRecordUnknownToServer") return "";
  if (record.remedy === "recreate") return ` ${t("sync.refusedRemedyRecreate")}`;
  return "";
}

function refusedText(record: RefusedRecord): string {
  return reasonText(record) + remedyText(record);
}

/**
 * Коды со своей фразой целиком, без «не принято с сервера синхронизации»: у
 * каждого есть вариант `…Unnamed` для записи без названия.
 * - чужой отпечаток ключа — вопрос к самому серверу из списка;
 * - ключ, удалённый здесь, но сохранённый на другом устройстве, — сомневаться в
 *   сервере синхронизации не в чем;
 * - правило, пришедшее раньше своего сервера, — не отказ, а ожидание: уйдёт
 *   само, делать ничего не нужно.
 */
const OWN_PHRASE = new Set<string>([
  "errors.syncHostKeyMismatch",
  "errors.syncHostKeyForgotten",
  "errors.syncRecordWaiting",
]);

function reasonText(record: RefusedRecord): string {
  const own = OWN_PHRASE.has(record.code);
  if (own) return record.name ? t(record.code, { name: record.name }) : t(`${record.code}Unnamed`);
  // Код, которого эта версия окна не знает, — «остальное», а не сырой ключ.
  const code = te(record.code) ? record.code : "errors.syncRecordFailed";
  const incoming = record.direction !== "out";
  const text = t(incoming ? "sync.refusedIn" : "sync.refusedOut", {
    subject: subject(record.kind, record.name),
    reason: t(code),
  });
  // Редкий сбой уже после того, как своя неотправленная правка ушла в копию:
  // правка цела, но лежит отдельной записью — без этой фразы её сочли бы потерянной.
  return incoming && code === "errors.syncRecordFailed" ? `${text} ${t("sync.refusedEditKept")}` : text;
}

const expanded = ref(false);
const shown = computed(() => (expanded.value ? refused.value : refused.value.slice(0, VISIBLE)));
const hidden = computed(() => refused.value.length - shown.value.length);

const hasCode = (...codes: RefusedRecord["code"][]) => refused.value.some((r) => codes.includes(r.code));
/** Совет про сервер — только когда есть за что его подозревать. */
const adviseServer = computed(() => hasCode("errors.syncRecordTampered", "errors.syncRecordRollback"));
const adviseLarge = computed(() => hasCode("errors.syncRecordTooLarge"));
const adviseHostKey = computed(() => hasCode("errors.syncHostKeyMismatch"));

/** Записей вида, которого эта версия не знает; число хранит ядро. */
const unknownKind = computed(() => store.status?.unknownKindRecords ?? 0);
/**
 * «Закрыть» убирает прочитанное — отказы и счёт незнакомых записей. Строки с
 * `dismissible: false` после него остаются: ожидающие уйдут сами, а запись,
 * которую сервер синхронизации не знает, — действием над ней. Что закрывается,
 * решает ядро; из кодов окно этого не выводит. Когда закрывать нечего, кнопки
 * нет: иначе она выглядит несработавшей.
 */
const stays = (record: RefusedRecord) => record.dismissible === false;
const canDismiss = computed(() => records.value.some((record) => !stays(record)) || unknownKind.value > 0);
/** Отказы (не ожидающие), которые «Закрыть» оставит: рядом с кнопкой об этом сказано. */
const refusedStay = computed(() => canDismiss.value && refused.value.some(stays));

/** Причины и идентификаторы лежат в журнале: открываем его папку, как в «Журналах». */
const logError = ref<string | null>(null);

async function openLog() {
  logError.value = null;
  try {
    await logsApi.openDir();
  } catch (e) {
    logError.value = errorText(e);
  }
}

const BOX = "mb-3 rounded-r6 border border-warning/40 bg-warning-soft px-3 py-2 text-xs text-on-surface";
const BUTTON = "px-2.5 py-1 rounded-r6 border border-edge bg-surface-card hover:bg-surface-alt text-on-surface";
const LINK = "text-accent-text underline underline-offset-2 hover:no-underline";
</script>

<template>
  <div v-if="edits.length > 0" role="status" data-testid="sync-old-version-edits" :class="BOX">
    <div class="flex items-start gap-2">
      <TriangleAlert :size="14" class="mt-0.5 shrink-0 text-warning-text" />
      <ul class="flex-1 min-w-0 space-y-1.5">
        <li
          v-for="edit in edits"
          :key="`${edit.kind}:${edit.syncId}`"
          data-testid="sync-old-version-edit"
          class="break-words"
        >
          {{ editText(edit) }}
          <button
            v-if="canOverwrite(edit)"
            type="button"
            data-testid="sync-old-version-overwrite"
            class="mt-1 block px-2.5 py-1 rounded-r6 border border-danger/40 text-danger-text hover:bg-danger-soft disabled:opacity-40"
            :disabled="store.busy"
            @click="overwriting = { edit }"
          >
            {{ t("sync.overwriteMine") }}
          </button>
        </li>
      </ul>
    </div>
    <div class="mt-2 flex justify-end">
      <button
        type="button"
        data-testid="sync-old-version-dismiss"
        :class="BUTTON"
        @click="store.dismissOldVersionEdits()"
      >
        {{ t("sync.refusedClose") }}
      </button>
    </div>
  </div>

  <div
    v-if="refused.length > 0 || unknownKind > 0 || waiting.length > 0"
    role="status"
    data-testid="sync-refused"
    :class="BOX"
  >
    <div class="flex items-start gap-2">
      <TriangleAlert :size="14" class="mt-0.5 shrink-0 text-warning-text" />
      <div class="flex-1 min-w-0">
        <p v-if="refused.length > 0" class="font-medium" data-testid="sync-refused-title">
          {{ t("sync.refusedTitle", { count: refused.length }) }}
        </p>
        <ul v-if="refused.length > 0" class="mt-1.5 space-y-1">
          <li
            v-for="record in shown"
            :key="`${record.kind}:${record.syncId}:${record.direction}`"
            data-testid="sync-refused-record"
            :data-direction="record.direction"
            :data-code="record.code"
            class="break-words"
          >
            <span data-testid="sync-refused-text">{{ refusedText(record) }}</span>
            <button
              v-if="canOverwriteRecord(record)"
              type="button"
              data-testid="sync-refused-overwrite"
              class="mt-1 block px-2.5 py-1 rounded-r6 border border-danger/40 text-danger-text hover:bg-danger-soft disabled:opacity-40"
              :disabled="store.busy"
              @click="overwriting = { record }"
            >
              {{ t("sync.overwriteMine") }}
            </button>
            <button
              v-if="canRecreate(record)"
              type="button"
              data-testid="sync-refused-recreate"
              :class="['mt-1 block disabled:opacity-40', BUTTON]"
              :disabled="store.busy"
              @click="store.recreateRefusedRecord(record)"
            >
              {{ t("sync.recreate") }}
            </button>
          </li>
        </ul>
        <button
          v-if="hidden > 0"
          type="button"
          data-testid="sync-refused-more"
          :class="['mt-1.5', LINK]"
          @click="expanded = true"
        >
          {{ t("sync.refusedMore", { count: hidden }) }}
        </button>
        <p v-if="truncated" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-limit">
          {{ t("sync.refusedLimit", { count: records.length }) }}
        </p>
        <p v-if="adviseOverwrite" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-advice-overwrite">
          {{ t("sync.refusedAdviceOverwrite") }}
        </p>
        <p v-if="adviseServer" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-advice-server">
          {{ t("sync.refusedAdviceServer") }}
        </p>
        <p v-if="adviseLarge" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-advice-large">
          {{ t("sync.refusedAdviceLarge") }}
        </p>
        <p v-if="adviseHostKey" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-advice-host-key">
          {{ t("sync.refusedAdviceHostKey") }}
        </p>
        <p v-if="refusedStay" class="mt-1.5 text-on-surface-muted" data-testid="sync-refused-stay-note">
          {{ t("sync.stayNoteClose") }}
        </p>
        <!-- Ожидающие: отдельно от отказов и после них — делать с ними ничего не нужно. -->
        <template v-if="waiting.length > 0">
          <p :class="refused.length > 0 ? 'mt-2' : ''" class="font-medium" data-testid="sync-waiting-title">
            {{ t("sync.waitingTitle", { count: waiting.length }) }}
          </p>
          <ul class="mt-1 space-y-1 text-on-surface-muted">
            <li
              v-for="record in waiting"
              :key="`${record.kind}:${record.syncId}`"
              data-testid="sync-waiting-record"
              class="break-words"
            >
              {{ refusedText(record) }}
            </li>
          </ul>
          <!-- «Закрыть» ожидающих не убирает: без этой фразы кнопка выглядит несработавшей. -->
          <p class="mt-1 text-on-surface-muted" data-testid="sync-waiting-note">
            {{ canDismiss ? t("sync.waitingNoteClose") : t("sync.waitingNote") }}
          </p>
        </template>
        <p v-if="unknownKind > 0" :class="refused.length > 0 || waiting.length > 0 ? 'mt-1.5' : ''" data-testid="sync-failed">
          {{ t("sync.failedOther", { count: unknownKind }) }}
        </p>
        <p v-if="logError" class="mt-1 text-danger-text" data-testid="sync-refused-log-error">{{ logError }}</p>
      </div>
    </div>
    <div class="mt-2 flex items-center justify-end gap-3">
      <button type="button" data-testid="sync-refused-open-log" :class="LINK" @click="openLog">
        {{ t("sync.openLog") }}
      </button>
      <button
        v-if="canDismiss"
        type="button"
        data-testid="sync-refused-dismiss"
        :class="BUTTON"
        @click="store.dismissRefusedRecords()"
      >
        {{ t("sync.refusedClose") }}
      </button>
    </div>
  </div>

  <ConfirmDialog
    :open="overwriting !== null"
    :title="t('sync.overwriteTitle')"
    :description="overwriteBody"
    :confirm-label="t('sync.overwriteMine')"
    :cancel-label="t('form.cancel')"
    variant="danger"
    @update:open="(value: boolean) => { if (!value) overwriting = null; }"
    @confirm="onOverwrite"
  />
</template>
