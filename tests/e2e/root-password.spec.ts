import { test, expect } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * «Нужен пароль sudo» — признак панели, а не сравнение переведённых строк (#262).
 */
test("отказ без пароля ставит needsRootPassword, успех с паролем снимает", async ({ page }) => {
  await mockTauriInvoke(page, {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    sftp_home: () => "/root",
    sftp_list: () => [],
    sftp_close: () => {},
    sftp_root_open: ((a: any) => {
      if (!a.password) throw "errors.rootSftpPasswordRequired";
      if (a.password !== "ok") throw "errors.rootSftpFailed";
      return "root-1";
    }) as any,
  });
  await page.goto("/hosts");

  const result = await page.evaluate(async () => {
    const { useFilesStore } = await import("/src/stores/files.ts");
    const files = useFilesStore();
    const pane = files.pane("right");
    pane.source = { kind: "host", hostId: 1 };
    pane.sessionId = "s1";

    const first = await files.openAsRoot("right");
    const afterFirst = pane.needsRootPassword;
    const wrong = await files.openAsRoot("right", "bad");
    const afterWrong = pane.needsRootPassword;
    const second = await files.openAsRoot("right", "ok");
    return {
      first,
      afterFirst,
      wrong,
      afterWrong,
      second,
      after: files.pane("right").needsRootPassword,
      root: files.pane("right").root,
    };
  });

  expect(result).toEqual({
    first: false,
    afterFirst: true,
    wrong: false,
    // Другой отказ — не «спроси пароль».
    afterWrong: false,
    second: true,
    after: false,
    root: true,
  });
});
