<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { CheckCircle2, CircleAlert, Info, TriangleAlert, X } from "lucide-vue-next";
import { noteNow, type Note } from "../lib/notifyCenter";
import { relativeTime } from "../lib/relativeTime";

/**
 * Одно уведомление — и всплывашкой, и строкой истории.
 *
 * Свой текст собирается из локалей; чужой (агента, сервера) стоит отдельной
 * цитатой с подписью, чьи это слова, и выводится только текстом. Кнопка одна —
 * переход к месту: решений уведомление не принимает.
 */
const props = defineProps<{ note: Note; toast?: boolean }>();
const emit = defineEmits<{ go: []; close: [] }>();

const { t, locale } = useI18n();

const icon = computed(() => {
  switch (props.note.level) {
    case "success":
      return CheckCircle2;
    case "warning":
      return TriangleAlert;
    case "error":
      return CircleAlert;
    default:
      return Info;
  }
});
const tone = computed(() => {
  switch (props.note.level) {
    case "success":
      return "text-success-text";
    case "warning":
      return "text-warning-text";
    case "error":
      return "text-danger-text";
    default:
      return "text-on-surface-muted";
  }
});
const when = computed(() => relativeTime(t, props.note.at, noteNow.value, locale.value));
const exact = computed(() => new Date(props.note.at).toLocaleString(locale.value));
</script>

<template>
  <article
    :data-testid="toast ? 'notify-toast' : 'notify-entry'"
    :data-kind="note.kind"
    :data-level="note.level"
    :data-source="note.source"
    :data-unread="!note.read"
    class="flex items-start gap-2.5 text-xs text-on-surface"
    :class="toast ? 'rounded-r8 border border-edge bg-surface-card shadow-e2 px-3 py-2.5' : 'px-3 py-2.5'"
  >
    <component :is="icon" :size="16" class="mt-0.5 shrink-0" :class="tone" />
    <div class="min-w-0 flex-1">
      <p class="flex items-baseline gap-1.5 text-[11px] text-on-surface-faint">
        <span
          data-testid="notify-source"
          :class="note.source === 'app' ? '' : 'rounded-r6 border border-edge px-1 text-on-surface-muted'"
        >{{ t(`notify.source.${note.source}`) }}</span>
        <span aria-hidden="true">·</span>
        <time data-testid="notify-time" :title="exact">{{ when }}</time>
        <span
          v-if="!toast && !note.read"
          data-testid="notify-unread"
          class="ml-auto inline-block h-1.5 w-1.5 shrink-0 self-center rounded-full bg-accent"
          :aria-label="t('notify.unread')"
        />
      </p>
      <p class="mt-0.5 break-words font-semibold" data-testid="notify-title">
        {{ t(note.title.key, note.title.params ?? {}) }}
        <span
          v-if="note.count > 1"
          data-testid="notify-count"
          class="ml-1 rounded-r6 bg-surface-alt px-1.5 py-0.5 font-mono text-[10px] font-normal text-on-surface-muted"
        >×{{ note.count }}</span>
      </p>
      <p v-if="note.body" class="mt-0.5 break-words text-on-surface-muted" data-testid="notify-body">
        {{ t(note.body.key, note.body.params ?? {}) }}
      </p>
      <!-- Чужой текст: цитатой, с подписью источника, только текстом. -->
      <figure v-if="note.quote" class="mt-1.5 border-l-2 border-edge pl-2" data-testid="notify-quote" :data-from="note.quote.from">
        <figcaption class="text-[10px] uppercase tracking-wide text-on-surface-faint">
          {{ t(`notify.quote.${note.quote.from}`) }}
        </figcaption>
        <blockquote dir="auto" class="break-words text-on-surface-muted [unicode-bidi:isolate]">{{ note.quote.text }}</blockquote>
      </figure>
      <button
        v-if="note.go"
        type="button"
        data-testid="notify-go"
        class="mt-1.5 rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-[11px] text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
        @click="emit('go')"
      >
        {{ t("discover.show") }}
      </button>
    </div>
    <button
      v-if="toast"
      type="button"
      data-testid="notify-toast-close"
      class="shrink-0 rounded-r6 p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
      :aria-label="t('notify.close')"
      @click="emit('close')"
    >
      <X :size="14" />
    </button>
  </article>
</template>
