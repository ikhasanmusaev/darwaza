<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { niceMax, segments, type ChartPoint, type MetricFormat } from "../lib/metricsView";

/**
 * Один показатель — один график, одна шкала (#320). Простой SVG без библиотек.
 * Разрывы в данных остаются разрывами линии: экран был закрыт — точек нет, и
 * рисовать там ноль было бы неправдой. Все подписи — обычный текст вне SVG.
 */
const props = defineProps<{
  metric: string;
  label: string;
  points: ChartPoint[];
  /** Границы окна, секунды Unix. */
  from: number;
  to: number;
  /** Жёсткий верх шкалы (100 для процентов); иначе — по данным. */
  max?: number;
  format: MetricFormat;
}>();
const { t, locale } = useI18n();

const W = 1000;
const H = 100;
const top = computed(() => {
  if (props.max) return props.max;
  let peak = 0;
  for (const p of props.points) if (p.v !== null && p.v > peak) peak = p.v;
  return niceMax(peak);
});
const inWindow = computed(() => props.points.filter((p) => p.ts >= props.from && p.ts <= props.to));
const span = computed(() => Math.max(1, props.to - props.from));
const x = (ts: number) => ((ts - props.from) / span.value) * W;
const y = (v: number) => H - (Math.min(v, top.value) / top.value) * H;

const lines = computed(() =>
  segments(inWindow.value).map((piece) => ({
    // Одинокая точка между разрывами линией не станет — рисуем её кружком.
    single: piece.length === 1 ? piece[0] : null,
    d: piece.map((p, i) => `${i ? "L" : "M"}${x(p.ts).toFixed(1)} ${y(p.v).toFixed(1)}`).join(" "),
  })),
);
const hasData = computed(() => lines.value.length > 0);

const longRange = computed(() => span.value > 24 * 3600 + 60);
function timeText(ts: number): string {
  const date = new Date(ts * 1000);
  const time = date.toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit" });
  if (!longRange.value) return time;
  return `${date.toLocaleDateString(locale.value, { day: "numeric", month: "short" })} ${time}`;
}

// --- наведение: ближайшая точка, вертикаль и подпись ---
const hover = ref<{ ts: number; v: number } | null>(null);
function onMove(event: PointerEvent) {
  const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
  if (box.width === 0) return;
  const at = props.from + ((event.clientX - box.left) / box.width) * span.value;
  let best: { ts: number; v: number } | null = null;
  for (const p of inWindow.value) {
    if (p.v === null) continue;
    if (!best || Math.abs(p.ts - at) < Math.abs(best.ts - at)) best = { ts: p.ts, v: p.v };
  }
  hover.value = best;
}
const hoverLeft = computed(() => (hover.value ? (x(hover.value.ts) / W) * 100 : 0));
</script>

<template>
  <section class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="metric-chart" :data-metric="metric">
    <h4 class="mb-2 text-xs font-medium text-on-surface">{{ label }}</h4>
    <div class="flex gap-2">
      <!-- Шкала: верх и ноль. -->
      <div class="flex w-14 shrink-0 flex-col justify-between text-right text-[10px] tabular-nums text-on-surface-faint">
        <span data-testid="metric-chart-max">{{ format(top) }}</span>
        <span>{{ format(0) }}</span>
      </div>
      <div class="min-w-0 flex-1">
        <div
          class="relative h-28 border-b border-l border-edge-subtle"
          @pointermove="onMove"
          @pointerleave="hover = null"
        >
          <svg class="absolute inset-0 h-full w-full" :viewBox="`0 0 ${W} ${H}`" preserveAspectRatio="none" aria-hidden="true">
            <line v-for="g in [25, 50, 75]" :key="g" x1="0" :x2="W" :y1="g" :y2="g" class="stroke-edge-subtle" stroke-width="1" vector-effect="non-scaling-stroke" />
            <template v-for="(line, i) in lines" :key="i">
              <path
                v-if="!line.single"
                :d="line.d"
                fill="none"
                class="stroke-accent"
                stroke-width="2"
                stroke-linejoin="round"
                stroke-linecap="round"
                vector-effect="non-scaling-stroke"
                data-testid="metric-chart-line"
              />
            </template>
          </svg>
          <!-- Одинокие точки и точка под курсором — в HTML, чтобы не растягивались вместе с SVG. -->
          <template v-for="(line, i) in lines" :key="`dot-${i}`">
            <span
              v-if="line.single"
              class="absolute h-1.5 w-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-accent"
              :style="{ left: `${(x(line.single.ts) / W) * 100}%`, top: `${y(line.single.v)}%` }"
              data-testid="metric-chart-dot"
            />
          </template>
          <p v-if="!hasData" class="absolute inset-0 flex items-center justify-center text-xs text-on-surface-faint" data-testid="metric-chart-empty">
            {{ t("metrics.chartEmpty") }}
          </p>
          <template v-if="hover">
            <span class="pointer-events-none absolute inset-y-0 w-px bg-edge" :style="{ left: `${hoverLeft}%` }" />
            <span
              class="pointer-events-none absolute h-2 w-2 -translate-x-1/2 -translate-y-1/2 rounded-full bg-accent ring-2 ring-surface-card"
              :style="{ left: `${hoverLeft}%`, top: `${y(hover.v)}%` }"
            />
            <span
              class="pointer-events-none absolute top-1 z-10 whitespace-nowrap rounded-r6 border border-edge bg-surface-card px-2 py-1 text-[11px] text-on-surface shadow-e2"
              :class="hoverLeft > 60 ? '-translate-x-full' : ''"
              :style="{ left: `calc(${hoverLeft}% + ${hoverLeft > 60 ? -8 : 8}px)` }"
              data-testid="metric-chart-tip"
            >
              <span class="tabular-nums font-medium">{{ format(hover.v) }}</span>
              <span class="ml-1.5 text-on-surface-muted">{{ timeText(hover.ts) }}</span>
            </span>
          </template>
        </div>
        <div class="mt-1 flex justify-between text-[10px] tabular-nums text-on-surface-faint">
          <span>{{ timeText(from) }}</span>
          <span>{{ timeText(to) }}</span>
        </div>
      </div>
    </div>
  </section>
</template>
