import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

const HOST = {
  id: 1,
  groupId: null,
  name: "key-host",
  hostname: "10.0.0.9",
  port: 22,
  username: "root",
  identityId: null,
  authMethod: "password",
  color: null,
  icon: null,
  jumpHostId: null,
  forwardAgent: false,
  keepAliveInterval: 30,
  description: null,
  lastConnectedAt: null,
  createdAt: "2026-08-18T00:00:00Z",
  updatedAt: "2026-08-18T00:00:00Z",
};

const NEW_FP = "SHA256:9Yk3xQvT2mR8pL4nW7sD1cF6hJ0bV5gA3eZ8uK2yX4M";
const OLD_FP = "SHA256:4Bn7mK1qW9zR3tY6uP0sX2vC8dG5hL7jN4aE1fT9wQ6";

interface State {
  accepted: string[];
  rejected: string[];
}

async function start(page: Page): Promise<State> {
  const state: State = { accepted: [], rejected: [] };
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: () => [{ hostId: 1, state: "unknown" }],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: "key-session-1" }),
    ssh_disconnect: () => {},
    ssh_send: () => {},
    ssh_resize: () => {},
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    ssh_accept_host_key: (args: any) => {
      state.accepted.push(args.sessionId);
    },
    ssh_reject_host_key: (args: any) => {
      state.rejected.push(args.sessionId);
    },
  } as never);
  await page.goto("/hosts");
  await page.getByTestId("host-row").getByTestId("host-connect").click();
  return state;
}

function prompt(kind: "new" | "changed", sessionId = "key-session-1") {
  return {
    sessionId,
    hostname: "10.0.0.9:22",
    keyType: "ssh-ed25519",
    fingerprint: NEW_FP,
    kind,
    previousFingerprint: kind === "changed" ? OLD_FP : null,
  };
}

test.describe("#243 — ключ сервера", () => {
  test("сменившийся ключ: оба отпечатка целиком, фокус на «Отключиться», Enter не доверяет", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed"));

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute("data-kind", "changed");
    await expect(dialog).toContainText("Server kaliti o'zgargan!");

    const fp = page.getByTestId("host-key-fingerprint");
    await expect(fp).toHaveText(NEW_FP);
    await expect(fp).toHaveCSS("text-overflow", "clip");
    const prev = page.getByTestId("host-key-previous");
    await expect(prev).toHaveText(OLD_FP);
    await expect(prev).toHaveCSS("text-overflow", "clip");

    await expect(page.getByTestId("host-key-reject")).toBeFocused();
    // Esc окно не закрывает: решение должно быть явным.
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();

    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-1"]);
    expect(state.accepted).toEqual([]);
    await expect(dialog).toHaveCount(0);
  });

  test("новый ключ: фокус тоже на «Отключиться», доверие — только явной кнопкой", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toHaveAttribute("data-kind", "new");
    await expect(page.getByTestId("host-key-fingerprint")).toHaveText(NEW_FP);
    await expect(page.getByTestId("host-key-previous")).toHaveCount(0);
    await expect(page.getByTestId("host-key-reject")).toBeFocused();

    await page.getByTestId("host-key-accept").click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);
    expect(state.rejected).toEqual([]);
  });

  test("следующий запрос из очереди снова ставит фокус на «Отключиться»", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed", "key-session-2"));

    await expect(page.getByTestId("host-key-dialog")).toHaveAttribute("data-kind", "new");
    await page.getByTestId("host-key-accept").click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);

    // Окно осталось открытым для второго запроса; фокус не остался на «Доверять».
    await expect(page.getByTestId("host-key-dialog")).toHaveAttribute("data-kind", "changed");
    await expect(page.getByTestId("host-key-reject")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-2"]);
    expect(state.accepted).toEqual(["key-session-1"]);
  });

  test("двойной щелчок по «Доверять» принимает только первый ключ из очереди", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new", "key-session-2"));

    const accept = page.getByTestId("host-key-accept");
    // Сразу после появления запроса доверять нельзя, отключиться — можно.
    await expect(accept).toBeDisabled();
    await expect(page.getByTestId("host-key-reject")).toBeEnabled();

    await expect(accept).toBeEnabled();
    await accept.dblclick();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);

    // Второй запрос занял то же окно: кнопка доверия снова неактивна, и щелчок
    // по тому же месту ничего не принимает.
    await expect(accept).toBeDisabled();
    await accept.click({ force: true });
    await accept.click({ force: true });
    expect(state.accepted).toEqual(["key-session-1"]);

    // Выждав, второй ключ можно принять осознанно.
    await expect(accept).toBeEnabled();
    await accept.click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1", "key-session-2"]);
    expect(state.rejected).toEqual([]);
  });
});
