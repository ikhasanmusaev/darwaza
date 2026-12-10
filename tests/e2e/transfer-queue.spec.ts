import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Очередь передач, скорость и повтор (#136).
 */
function handlers(calls: string[]) {
  let n = 0;
  return {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    transfer_download: (a: any) => {
      n += 1;
      calls.push(`download:${a.remotePath}`);
      return `t${n}`;
    },
    transfer_cancel: () => true,
  };
}

const progress = (id: string, status: string, transferred = 0, total: number | null = 1000) => ({
  id,
  kind: "download",
  name: id,
  transferred,
  total,
  status,
});

test.describe("передачи: очередь, скорость, повтор (#136)", () => {
  test("одновременно идут три, остальные ждут и стартуют, когда место освободилось", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");

    const queuedAfterStart = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      for (let i = 1; i <= 5; i++) await store.startDownload("s1", `/srv/f${i}.bin`);
      return store.queued.length;
    });
    // Без лимита ушли бы все пять.
    expect(calls).toHaveLength(3);
    expect(queuedAfterStart).toBe(2);

    // Первая закончилась — место освободилось, стартует четвёртая.
    await emitTauriEvent(page, "transfer:progress", progress("t1", "DONE", 1000));
    await expect.poll(() => calls.length).toBe(4);
    await emitTauriEvent(page, "transfer:progress", progress("t2", "FAILED"));
    await expect.poll(() => calls.length).toBe(5);
    expect(calls[3]).toBe("download:/srv/f4.bin");
    expect(calls[4]).toBe("download:/srv/f5.bin");
  });

  test("отмена ожидающей убирает её из очереди и не доходит до backend", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    const result = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      const ids: string[] = [];
      for (let i = 1; i <= 4; i++) ids.push(await store.startDownload("s1", `/srv/f${i}.bin`));
      const waiting = ids[3];
      await store.cancel(waiting);
      return { waiting, left: store.queued.length };
    });
    expect(result.waiting.startsWith("q")).toBe(true);
    expect(result.left).toBe(0);
    expect(calls).toHaveLength(3);
  });

  test("упавшую передачу можно повторить: встаёт в очередь с теми же параметрами", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      await store.startDownload("s1", "/srv/big.iso");
    });
    expect(calls).toEqual(["download:/srv/big.iso"]);

    const whileRunning = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      return useTransfersStore().canRetry("t1");
    });
    expect(whileRunning).toBe(false);

    await emitTauriEvent(page, "transfer:progress", progress("t1", "FAILED", 100));
    const afterFailure = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      // Чужая передача (запускали не мы) повтору не подлежит.
      return { own: store.canRetry("t1"), unknown: store.canRetry("нет-такой") };
    });
    expect(afterFailure).toEqual({ own: true, unknown: false });
    const retried = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      const first = await store.retry("t1");
      // Идущую повторять нельзя: она уже идёт.
      return { first };
    });
    expect(retried.first).toBe(true);
    await expect.poll(() => calls).toEqual(["download:/srv/big.iso", "download:/srv/big.iso"]);
  });

  test("полоса: ожидающие видны и убираются, у идущей — скорость и время, у упавшей — «Повторить»", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      for (let i = 1; i <= 5; i++) await store.startDownload("s1", `/srv/f${i}.bin`);
    });
    await expect(page.getByTestId("transfer-queued")).toHaveCount(2);
    await expect(page.getByTestId("transfer-queued").first()).toContainText("f4.bin");

    // Ожидающую убирают — до backend она не доходит.
    await page.getByTestId("transfer-queued-cancel").first().click();
    await expect(page.getByTestId("transfer-queued")).toHaveCount(1);
    expect(calls).toHaveLength(3);

    // Два события с паузой: скорость установилась, время посчитано.
    await emitTauriEvent(page, "transfer:progress", progress("t1", "RUNNING", 0, 10_000_000));
    await expect(page.getByTestId("transfer-speed")).toHaveCount(0);
    await page.waitForTimeout(400);
    await emitTauriEvent(page, "transfer:progress", progress("t1", "RUNNING", 1_000_000, 10_000_000));
    await expect(page.getByTestId("transfer-speed")).toContainText("/s");
    await expect(page.getByTestId("transfer-eta")).toContainText(/\d+:\d\d/);
    await expect(page.getByTestId("transfer-retry")).toHaveCount(0);

    // Упала: скорости больше нет, зато можно повторить.
    await emitTauriEvent(page, "transfer:progress", progress("t1", "FAILED", 1_000_000, 10_000_000));
    await expect(page.getByTestId("transfer-speed")).toHaveCount(0);
    // Место освободилось — последняя ожидающая стартовала сама.
    await expect.poll(() => calls.length).toBe(4);
    // Места заняты — повтор встаёт в очередь и стартует, когда место освободится.
    await page.getByTestId("transfer-retry").click();
    await expect(page.getByTestId("transfer-queued")).toContainText("f1.bin");
    await emitTauriEvent(page, "transfer:progress", progress("t2", "DONE", 1000));
    await expect.poll(() => calls.filter((c) => c === "download:/srv/f1.bin")).toHaveLength(2);
  });

  test("передачу, начатую не из окна, повторить нечем — кнопки «Повторить» у неё нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      await useTransfersStore().init();
    });
    await emitTauriEvent(page, "transfer:progress", progress("чужая", "FAILED", 10));
    await expect(page.getByTestId("transfer-row")).toHaveCount(1);
    await expect(page.getByTestId("transfer-retry")).toHaveCount(0);
  });

  test("скорость сглажена, оставшееся время считается, а частые события не искажают замер", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await page.goto("/hosts");
    const r = await page.evaluate(async () => {
      const { nextStats, firstStats } = await import("/src/lib/transferStats.ts");
      let s: any = firstStats(0, 0);
      // 1 МБ/с ровно: через секунду 1 МБ из 10.
      s = nextStats(s, 1000, 1_000_000, 10_000_000);
      const first = { speed: s.speed, eta: s.eta };
      // Событие через 20 мс — слишком часто, состояние то же.
      const same = nextStats(s, 1020, 1_020_000, 10_000_000) === s;
      // Скорость упала вдвое: среднее сдвигается, но не прыгает сразу.
      const after = nextStats(s, 2000, 1_500_000, 10_000_000);
      // Размер неизвестен — времени нет.
      const unknown = nextStats(s, 2000, 1_500_000, null);
      return { first, same, afterSpeed: after.speed, unknownEta: unknown.eta };
    });
    expect(r.first.speed).toBeCloseTo(1_000_000, -3);
    expect(r.first.eta).toBe(9);
    expect(r.same).toBe(true);
    expect(r.afterSpeed).toBeGreaterThan(500_000);
    expect(r.afterSpeed).toBeLessThan(1_000_000);
    expect(r.unknownEta).toBeNull();
  });
});
