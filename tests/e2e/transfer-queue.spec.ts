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
    // Окно шлёт всё через transfer_tree: файл и папку одинаково.
    transfer_tree: (a: any) => {
      n += 1;
      calls.push(`download:${a.sourcePath}`);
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
      for (let i = 1; i <= 5; i++) await store.startTree({ kind: "remote", sessionId: "s1" }, `/srv/f${i}.bin`, false, { kind: "local" }, "/home/tester");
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
      for (let i = 1; i <= 4; i++) ids.push(await store.startTree({ kind: "remote", sessionId: "s1" }, `/srv/f${i}.bin`, false, { kind: "local" }, "/home/tester"));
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
      await store.startTree({ kind: "remote", sessionId: "s1" }, "/srv/big.iso", false, { kind: "local" }, "/home/tester");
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

  test("связь вернулась: оборванный файл запускается снова сам, а «папка/» — нет, ей остаётся ручной повтор", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      // Обе запущены как файл: перетащенную из файлового менеджера папку окно
      // от файла не отличает. Папка идёт первой: повторы запускаются по
      // порядку, и будь она среди них — ушла бы раньше файла.
      await store.startTree({ kind: "local" }, "/home/tester/site", false, { kind: "remote", sessionId: "s1" }, "/srv");
      await store.startTree({ kind: "remote", sessionId: "s1" }, "/srv/big.iso", false, { kind: "local" }, "/home/tester");
    });
    expect(calls).toEqual(["download:/home/tester/site", "download:/srv/big.iso"]);

    // Ядро увидело папку и назвало её с «/» на конце.
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "RUNNING", 10), kind: "upload", name: "site/" });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t2", "RUNNING", 100), name: "big.iso" });
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      useTransfersStore().noteSessionLost("s1");
    });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "FAILED", 10), kind: "upload", name: "site/" });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t2", "FAILED", 100), name: "big.iso" });

    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      await useTransfersStore().resumeAfterReconnect("s1");
    });
    await expect.poll(() => calls.filter((c) => c === "download:/srv/big.iso")).toHaveLength(2);
    expect(calls.filter((c) => c === "download:/home/tester/site")).toHaveLength(1);

    // Папка осталась в списке не удавшейся: повторить её можно только вручную.
    const folder = await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      return { status: store.items.find((t: any) => t.id === "t1")?.status, canRetry: store.canRetry("t1") };
    });
    expect(folder).toEqual({ status: "FAILED", canRetry: true });
  });

  test("второй обрыв: файл, уже повторённый после первого, повторяется снова — на новом соединении", async ({ page }) => {
    // Как в приложении: после каждого переподключения у соединения новый
    // номер, и следующий обрыв приходит уже с ним.
    const sent: string[] = [];
    let n = 0;
    await mockTauriInvoke(page, {
      ...handlers([]),
      transfer_tree: (a: any) => {
        n += 1;
        sent.push(`${a.sourcePath}@${a.source.sessionId}`);
        return `t${n}`;
      },
    });
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      await store.startTree({ kind: "remote", sessionId: "s1" }, "/srv/big.iso", false, { kind: "local" }, "/home/tester");
    });
    expect(sent).toEqual(["/srv/big.iso@s1"]);

    // Обрыв соединения `lost` во время передачи `id`, затем связь вернулась
    // под номером `fresh` — тем же порядком, что в сторе файлов.
    const cutAndReturn = async (id: string, lost: string, fresh: string) => {
      await emitTauriEvent(page, "transfer:progress", { ...progress(id, "RUNNING", 100), name: "big.iso" });
      await page.evaluate(
        async ([lostId, freshId]) => {
          const { useTransfersStore } = await import("/src/stores/transfers.ts");
          const { beginReconnect } = await import("/src/lib/sessionAlias.ts");
          useTransfersStore().noteSessionLost(lostId);
          beginReconnect(lostId, Promise.resolve(freshId));
        },
        [lost, fresh] as const,
      );
      await emitTauriEvent(page, "transfer:progress", { ...progress(id, "FAILED", 100), name: "big.iso" });
      await page.evaluate(async (lostId) => {
        const { useTransfersStore } = await import("/src/stores/transfers.ts");
        await useTransfersStore().resumeAfterReconnect(lostId);
      }, lost);
    };

    await cutAndReturn("t1", "s1", "s2");
    await expect.poll(() => sent).toEqual(["/srv/big.iso@s1", "/srv/big.iso@s2"]);

    await cutAndReturn("t2", "s2", "s3");
    await expect.poll(() => sent).toEqual(["/srv/big.iso@s1", "/srv/big.iso@s2", "/srv/big.iso@s3"]);
  });

  test("повтор после возврата связи не запустился: строка остаётся упавшей, с причиной и «Повторить»", async ({ page }) => {
    const calls: string[] = [];
    let n = 0;
    let down = false;
    await mockTauriInvoke(page, {
      ...handlers([]),
      transfer_tree: (a: any) => {
        calls.push(a.sourcePath);
        if (down) throw new Error("errors.sshUnreachable");
        n += 1;
        return `t${n}`;
      },
    });
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      await store.startTree({ kind: "remote", sessionId: "s1" }, "/srv/big.iso", false, { kind: "local" }, "/home/tester");
    });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "RUNNING", 100), name: "big.iso" });
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      useTransfersStore().noteSessionLost("s1");
    });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "FAILED", 100), name: "big.iso" });

    // Связь вернулась и тут же пропала: ядро отказало в запуске.
    down = true;
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      await useTransfersStore().resumeAfterReconnect("s1");
    });
    expect(calls).toHaveLength(2);
    const row = page.getByTestId("transfer-row");
    await expect(row).toHaveCount(1);
    await expect(row).toContainText("big.iso");
    await expect(row).toContainText("100 B / 1000 B");
    await expect(row.getByTestId("transfer-error")).toContainText("Server mavjud emas");

    // Ручной повтор тоже не вышел: строка по-прежнему одна.
    await row.getByTestId("transfer-retry").click();
    await expect.poll(() => calls.length).toBe(3);
    await expect(row).toHaveCount(1);

    down = false;
    await row.getByTestId("transfer-retry").click();
    await expect.poll(() => calls.length).toBe(4);
    await emitTauriEvent(page, "transfer:progress", { ...progress("t2", "RUNNING", 200), name: "big.iso" });
    await expect(row).toHaveCount(1);
    await expect(row.getByTestId("transfer-error")).toHaveCount(0);
    await expect(page.getByTestId("transfer-retry")).toHaveCount(0);
  });

  test("ожидавшая в очереди не запустилась: она не пропадает, а встаёт упавшей с «Повторить»", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers([]),
      transfer_tree: (a: any) => {
        calls.push(a.sourcePath);
        if (calls.length > 3) throw new Error("errors.sshUnreachable");
        return `t${calls.length}`;
      },
    });
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      for (let i = 1; i <= 4; i++) await store.startTree({ kind: "remote", sessionId: "s1" }, `/srv/f${i}.bin`, false, { kind: "local" }, "/home/tester");
    });
    await emitTauriEvent(page, "transfer:progress", progress("t1", "DONE", 1000));

    const row = page.getByTestId("transfer-row");
    await expect(row).toHaveCount(1);
    await expect(row).toContainText("f4.bin");
    await expect(row.getByTestId("transfer-error")).toContainText("Server mavjud emas");
    await expect(row.getByTestId("transfer-retry")).toBeVisible();
    await expect(page.getByTestId("transfer-queued")).toHaveCount(0);
    expect(calls).toHaveLength(4);
  });

  test("папка, чей ручной повтор не запустился без связи, сама не повторяется и потом", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers([]),
      transfer_tree: (a: any) => {
        calls.push(a.sourcePath);
        if (calls.length > 1) throw new Error("errors.sshUnreachable");
        return "t1";
      },
    });
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      await store.startTree({ kind: "local" }, "/home/tester/site", false, { kind: "remote", sessionId: "s1" }, "/srv");
    });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "RUNNING", 10), kind: "upload", name: "site/" });
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      useTransfersStore().noteSessionLost("s1");
    });
    await emitTauriEvent(page, "transfer:progress", { ...progress("t1", "FAILED", 10), kind: "upload", name: "site/" });

    await page.getByTestId("transfer-retry").click();
    await expect.poll(() => calls.length).toBe(2);
    await expect(page.getByTestId("transfer-error")).toBeVisible();
    // Связь вернулась: повтор создал бы на сервере вторую папку рядом.
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      await useTransfersStore().resumeAfterReconnect("s1");
    });
    expect(calls).toHaveLength(2);
    await expect(page.getByTestId("transfer-retry")).toBeVisible();
  });

  test("полоса: ожидающие видны и убираются, у идущей — скорость и время, у упавшей — «Повторить»", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.init();
      for (let i = 1; i <= 5; i++) await store.startTree({ kind: "remote", sessionId: "s1" }, `/srv/f${i}.bin`, false, { kind: "local" }, "/home/tester");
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
